use crate::{Error, PendingPermission, Permission, PermissionOption, Result, State, Transition};
use rsi_acp::{Incoming, Peer};
use rsi_acp_journal::{RecordBatch, RecordKind, Status};
use rsi_acp_protocol::Message;
use serde_json::json;
use std::sync::Arc;

pub(super) async fn run(mut peer: Peer, state: Arc<State>) -> Result<()> {
    let result: Result<()> = async {
        let mut pending = None;
        let mut held = Vec::new();
        loop {
            let (incoming, first) = if let Some(next) = pending.take() {
                next
            } else {
                tokio::select! { biased;
                    () = state.stop.cancelled() => return Ok(()),
                    incoming = peer.next() => (incoming.ok_or(Error::Unknown)?, None),
                }
            };
            if let Some(params) = update_params(&incoming) {
                let mut batch = match first {
                    Some(batch) => batch,
                    None => RecordBatch::new(RecordKind::Update, &params["update"])
                        .map_err(|_| Error::Journal)?,
                };
                admit_update(&state, params)?;
                let mut through = incoming.ordinal;
                held.push(incoming);
                while !batch.is_full()
                    && let Some(next) = peer.try_next()
                {
                    let Some(params) = update_params(&next) else {
                        pending = Some((next, None));
                        break;
                    };
                    if let Some(spill) = batch
                        .push_or_split(RecordKind::Update, &params["update"])
                        .map_err(|_| Error::Journal)?
                    {
                        pending = Some((next, Some(spill)));
                        break;
                    }
                    admit_update(&state, params)?;
                    through = next.ordinal;
                    held.push(next);
                }
                state
                    .journal
                    .append_batch(&state.id, state.generation, batch)
                    .await
                    .map_err(|_| Error::Journal)?;
                state.processed.send_replace(through);
                held.clear();
            } else {
                let ordinal = incoming.ordinal;
                accept(&state, incoming).await?;
                state.processed.send_replace(ordinal);
            }
            state.changed();
        }
    }
    .await;
    if result.is_err() {
        state.stop.cancel();
    }
    state.permissions.lock().expect("ACP permissions").clear();
    let closed = peer.close().await.map_err(|_| Error::Unknown);
    let _recorded = state.transition(Transition::Status(Status::Unknown)).await;
    state.changed();
    closed
}

fn update_params(incoming: &Incoming) -> Option<&serde_json::Value> {
    match &incoming.message {
        Message::Notification { method, params } if method == "session/update" => Some(params),
        _ => None,
    }
}

fn admit_update(state: &State, params: &serde_json::Value) -> Result<()> {
    rsi_acp_protocol::validate_session_update(params).map_err(|_| Error::Input)?;
    state.bind_target(params["sessionId"].as_str().ok_or(Error::Input)?)
}

async fn accept(state: &Arc<State>, incoming: Incoming) -> Result<()> {
    match &incoming.message {
        Message::Request { method, params, .. } if method == "session/request_permission" => {
            rsi_acp_protocol::validate_permission(params).map_err(|_| Error::Input)?;
            state.bind_target(params["sessionId"].as_str().ok_or(Error::Input)?)?;
            let sequence = state
                .journal
                .append(&state.id, state.generation, RecordKind::Permission, params)
                .await
                .map_err(|_| Error::Journal)?;
            let mut title = params["toolCall"]["title"]
                .as_str()
                .unwrap_or("External tool")
                .to_owned();
            if title.len() > 512 {
                let mut end = 512;
                while !title.is_char_boundary(end) {
                    end -= 1;
                }
                title.truncate(end);
            }
            let options = params["options"]
                .as_array()
                .ok_or(Error::Input)?
                .iter()
                .map(|option| {
                    Ok(PermissionOption {
                        id: option["optionId"].as_str().ok_or(Error::Input)?.into(),
                        name: label(option["name"].as_str().ok_or(Error::Input)?, 128),
                        kind: option["kind"].as_str().ok_or(Error::Input)?.into(),
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            let view = Permission {
                id: format!("permission-{}", incoming.ordinal),
                generation: state.generation.to_string(),
                title,
                options,
                source_sequence: sequence.to_string(),
            };
            let cancelled = {
                let mut permissions = state.permissions.lock().expect("ACP permissions");
                if permissions.len() >= rsi_acp_protocol::MAX_PENDING {
                    return Err(Error::Busy);
                }
                let cancelled = state
                    .active
                    .lock()
                    .expect("ACP active prompt")
                    .as_ref()
                    .is_none_or(tokio_util::sync::CancellationToken::is_cancelled);
                permissions.insert(view.id.clone(), PendingPermission { incoming, view });
                cancelled
            };
            if cancelled {
                cancel_permissions(state).await?;
            }
        }
        Message::Request { id, .. } => {
            tokio::select! { biased;
                () = state.stop.cancelled() => return Ok(()),
                result = unsupported_answer(state, id) => result?,
            }
        }
        Message::Notification { .. } => {}
        Message::Response { .. } => return Err(Error::Input),
    }
    Ok(())
}

pub(super) fn close_permission_admission(state: &State) {
    let _admission = state.permissions.lock().expect("ACP permissions");
    state.active.lock().expect("ACP active prompt").take();
}

pub(super) async fn answer(
    state: &Arc<State>,
    generation: u64,
    permission: &str,
    option: &str,
) -> Result<()> {
    let task = {
        let mut permissions = state.permissions.lock().expect("ACP permissions");
        state.accepting()?;
        if state
            .active
            .lock()
            .expect("ACP active prompt")
            .as_ref()
            .is_none_or(tokio_util::sync::CancellationToken::is_cancelled)
        {
            return Err(Error::Stale);
        }
        if generation != state.generation {
            return Err(Error::Stale);
        }
        let pending = permissions.get(permission).ok_or(Error::Stale)?;
        if !pending
            .view
            .options
            .iter()
            .any(|allowed| allowed.id == option)
        {
            return Err(Error::Input);
        }
        let Message::Request { id, .. } = &pending.incoming.message else {
            unreachable!("validated permission");
        };
        let receipt = state
            .port
            .try_respond(
                id,
                Ok(&json!({"outcome":{"outcome":"selected","optionId":option}})),
            )
            .map_err(|error| {
                if error == rsi_acp::Error::Capacity {
                    Error::Busy
                } else {
                    state.port.abort();
                    state.stop.cancel();
                    Error::Unknown
                }
            })?;
        permissions.remove(permission);
        flush(state, [receipt])
    };
    state.changed();
    task.await.map_err(|_| Error::Unknown)?
}

pub(super) async fn cancel_permissions(state: &Arc<State>) -> Result<()> {
    let task = {
        let mut permissions = state.permissions.lock().expect("ACP permissions");
        let mut receipts = Vec::with_capacity(permissions.len());
        for pending in permissions.values() {
            let Message::Request { id, .. } = &pending.incoming.message else {
                unreachable!("validated permission")
            };
            if let Ok(receipt) = state
                .port
                .try_respond(id, Ok(&json!({"outcome":{"outcome":"cancelled"}})))
            {
                receipts.push(receipt);
            } else {
                state.port.abort();
                state.stop.cancel();
                permissions.clear();
                state.changed();
                return Err(Error::Unknown);
            }
        }
        permissions.clear();
        flush(state, receipts)
    };
    state.changed();
    task.await.map_err(|_| Error::Unknown)?
}

fn flush<I>(state: &Arc<State>, receipts: I) -> tokio::task::JoinHandle<Result<()>>
where
    I: IntoIterator<Item = rsi_acp::ResponseWrite> + Send + 'static,
    I::IntoIter: Send,
{
    let owner = state.clone();
    state.tasks.spawn(async move {
        let result = tokio::time::timeout(crate::CONTROL, async {
            for receipt in receipts {
                receipt.wait().await?;
            }
            Ok::<_, rsi_acp::Error>(())
        })
        .await;
        if matches!(result, Ok(Ok(()))) {
            Ok(())
        } else {
            owner.port.abort();
            owner.stop.cancel();
            Err(Error::Unknown)
        }
    })
}

fn label(value: &str, maximum: usize) -> String {
    let mut end = value.len().min(maximum);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_owned()
}

pub(super) async fn unsupported_answer(
    state: &State,
    id: &rsi_acp_protocol::RequestId,
) -> Result<()> {
    let unsupported = json!({"code":-32601,"message":"Method not supported"});
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            match state.port.try_respond(id, Err(&unsupported)) {
                Ok(receipt) => return receipt.wait().await,
                Err(rsi_acp::Error::Capacity) => state.port.drain().await?,
                Err(error) => return Err(error),
            }
        }
    })
    .await
    .map_err(|_| Error::Unknown)?
    .map_err(|_| Error::Unknown)
}
