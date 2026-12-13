//! Surface-bound standard presentation of authenticated service contributions.
#![forbid(unsafe_code)]
#![warn(missing_docs)]
use async_trait::async_trait;
use futures_util::{FutureExt as _, future::BoxFuture};
use rsi_meta::{
    ActivationPlan, ConfigValue, Context, LocalContract, MetaError, PluginFactory,
    PreparedActivation,
};
use rsi_ui::{
    ActionContribution, ActionInput, ActionTarget, Contributions, Result, SurfaceContribution,
    SurfaceRenderer, TargetKind, UiAction, UiContract, UiElement, UiError, UiModel, UiView,
};
use rsi_ui_api::{
    CatalogCursor, CatalogPage, CatalogRequest, ExportScope, Invoke, Item, Observe, Selection,
    UiClient, UiObservation,
};
use serde::{Deserialize, Serialize};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;
struct Remote {
    source: RemoteSource,
    observation: UiObservation,
    ticket: Option<String>,
    buttons: Vec<(String, serde_json::Value)>,
}
#[derive(Default)]
enum State {
    #[default]
    Initial,
    Catalog(CatalogPage),
    Remote(Remote),
}
#[derive(Clone)]
struct RemoteSource {
    application: String,
    presentation: rsi_ui::PresentationIdentity,
    revision: u64,
}
struct Published {
    model: UiModel,
    remote: Option<RemoteSource>,
}
/// Captured reader for one actual Session target and API connection.
pub struct Reader {
    revision: String,
    scope: ExportScope,
    client: UiClient,
    state: tokio::sync::Mutex<State>,
    published: std::sync::Mutex<Option<Published>>,
    stop: CancellationToken,
}
impl std::fmt::Debug for Reader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServiceUiReader")
            .field("revision", &self.revision)
            .finish_non_exhaustive()
    }
}
/// Surface-local service UI reader.
#[derive(Debug)]
pub struct ReaderContract;
impl LocalContract for ReaderContract {
    const KEY: &'static str = "rsi.service.ui.reader";
    type Service = Reader;
}
/// Captures only dependencies of the actual local Session surface.
#[derive(Debug, Clone, Default)]
pub struct TargetFactory;
#[async_trait]
impl PluginFactory for TargetFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(no_config(config)?
            .requiring_local::<rsi_client::SessionControllerContract>()
            .requiring_local::<rsi_api_protocol::ApiClientContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let reader = Arc::new(Reader {
            revision: rsi_ui::fresh_identity("service-ui").map_err(meta)?,
            scope: ExportScope {
                kind: "session".into(),
                key: plan
                    .local::<rsi_client::SessionControllerContract>()?
                    .session_id()
                    .to_string(),
            },
            client: UiClient::new(plan.local::<rsi_api_protocol::ApiClientContract>()?),
            state: tokio::sync::Mutex::new(State::default()),
            published: std::sync::Mutex::new(None),
            stop: CancellationToken::new(),
        });
        let supply = plan
            .context()
            .provide_local::<ReaderContract>(reader.clone())?;
        plan.defer(
            "release service UI observation",
            Box::new(move || {
                Box::pin(async move {
                    reader.stop.cancel();
                    drop(supply);
                    *reader.state.lock().await = State::Initial;
                    reader
                        .published
                        .lock()
                        .expect("service UI publication")
                        .take();
                    Ok(())
                })
            }),
        )
    }
}
/// Local contribution for service catalogs and their standard views.
#[derive(Debug, Clone, Default)]
pub struct Factory;
#[async_trait]
impl PluginFactory for Factory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(no_config(config)?.requiring_local::<UiContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let lease = plan
            .local::<UiContract>()?
            .register(
                &plan,
                Contributions {
                    name: "rsi.service.ui.client".into(),
                    surfaces: vec![SurfaceContribution {
                        name: "catalog".into(),
                        title: "Service extensions".into(),
                        target: TargetKind::Surface,
                        renderer: Arc::new(Surface),
                    }],
                    actions: vec![ActionContribution {
                        name: "read".into(),
                        target: TargetKind::Surface,
                        handler: Arc::new(Read),
                    }],
                    renderers: vec![],
                },
            )
            .map_err(meta)?;
        plan.defer(
            "release service UI client",
            Box::new(move || {
                Box::pin(async move {
                    if lease.dispose().await.is_clean() {
                        Ok(())
                    } else {
                        Err("Service UI cleanup failed".into())
                    }
                })
            }),
        )
    }
}
fn no_config(config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
    if !config.is_null() {
        return Err(MetaError::InvalidInput(
            "Service UI config must be null".into(),
        ));
    }
    Ok(PreparedActivation::new(config.clone()))
}
fn meta(e: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(e.to_string())
}
fn error(e: impl std::fmt::Display) -> UiError {
    let text = e.to_string();
    UiError::Action(text[..text.floor_char_boundary(text.len().min(4096))].into())
}
fn reader(context: &Context) -> Result<Arc<Reader>> {
    context
        .lookup_local::<ReaderContract>()
        .filter(|reader| !reader.stop.is_cancelled())
        .ok_or(UiError::Retired)
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    revision: String,
    operation: Operation,
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Operation {
    List {
        after: Option<CatalogCursor>,
    },
    Open {
        bundle: String,
        surface: String,
    },
    Invoke {
        application: String,
        snapshot: String,
        button: usize,
    },
    Close,
}
fn button(reader: &Reader, label: impl Into<String>, operation: Operation) -> UiElement {
    UiElement::Button {
        action: "read".into(),
        label: label.into(),
        value: serde_json::to_value(Request {
            revision: reader.revision.clone(),
            operation,
        })
        .expect("closed service UI action"),
    }
}
fn initial(reader: &Reader) -> UiView {
    UiView {
        title: "Service extensions".into(),
        elements: vec![
            UiElement::Text {
                text: "Inspect standard service views for this Session.".into(),
            },
            button(
                reader,
                "List service extensions",
                Operation::List { after: None },
            ),
        ],
    }
}
#[derive(Debug)]
struct Surface;
impl SurfaceRenderer for Surface {
    fn observes_target(&self) -> bool {
        false
    }
    fn model(&self, target: Context) -> BoxFuture<'_, Result<UiModel>> {
        Box::pin(async move {
            let reader = reader(&target)?;
            Ok(local_model(&reader))
        })
    }
    fn source(
        &self,
        target: ActionTarget,
        name: String,
        offset: u64,
        maximum: usize,
    ) -> BoxFuture<'static, Result<Vec<u8>>> {
        Box::pin(async move {
            let reader = reader(target.context())?;
            tokio::select! {biased;()=target.cancelled()=>Err(UiError::Retired),()=target.view_closed()=>Err(UiError::Retired),()=reader.stop.cancelled()=>Err(UiError::Retired),result=tokio::time::timeout(Duration::from_secs(15),source(&reader,name,offset,maximum))=>result.map_err(|_|error("Service UI source deadline"))?}
        })
    }
}
fn local_model(reader: &Reader) -> UiModel {
    let model = reader
        .published
        .lock()
        .expect("service UI publication")
        .as_ref()
        .map(|published| published.model.clone());
    model.unwrap_or_else(|| UiModel::standard(initial(reader)))
}
async fn source(reader: &Reader, name: String, offset: u64, maximum: usize) -> Result<Vec<u8>> {
    if maximum == 0 || maximum > 65536 {
        return Err(UiError::Capacity);
    }
    let request = {
        let published = reader.published.lock().expect("service UI publication");
        let published = published.as_ref().ok_or(UiError::Retired)?;
        let remote = published.remote.as_ref().ok_or(UiError::Retired)?;
        if !published.model.sources.iter().any(|s| s.name == name) {
            return Err(UiError::Retired);
        }
        rsi_ui_api::Source {
            application: remote.application.clone(),
            presentation: remote.presentation.clone(),
            revision: remote.revision,
            name,
            offset,
            maximum,
        }
    };
    let bytes = reader.client.source(&request).await.map_err(error)?;
    if reader.stop.is_cancelled()
        || reader
            .published
            .lock()
            .expect("service UI publication")
            .as_ref()
            .and_then(|published| published.remote.as_ref())
            .is_none_or(|current| {
                current.application != request.application
                    || current.presentation != request.presentation
                    || current.revision != request.revision
            })
    {
        return Err(UiError::Retired);
    }
    Ok(bytes.as_ref().to_vec())
}
#[derive(Debug)]
struct Read;
impl UiAction for Read {
    fn invoke_model(
        &self,
        target: ActionTarget,
        input: ActionInput,
    ) -> BoxFuture<'static, Result<UiModel>> {
        Box::pin(async move {
            let reader = reader(target.context())?;
            let request: Request = serde_json::from_value(input.value)
                .map_err(|_| error("Invalid service UI action"))?;
            if request.revision != reader.revision {
                return Err(UiError::Retired);
            }
            let mut state = reader.state.try_lock().map_err(|_| UiError::Capacity)?;
            let result = {
                let future = read(&reader, &mut state, request.operation, input.fields);
                tokio::select! {biased;()=target.cancelled()=>Err(UiError::Retired),()=target.view_closed()=>Err(UiError::Retired),()=reader.stop.cancelled()=>Err(UiError::Retired),result=tokio::time::timeout(Duration::from_mins(2),future)=>result.unwrap_or_else(|_|Err(error("Service UI read deadline")))}
            };
            if result.is_err() && (matches!(*state, State::Initial) || reader.stop.is_cancelled()) {
                reader
                    .published
                    .lock()
                    .expect("service UI publication")
                    .take();
            }
            result
        })
    }
    fn invoke(
        &self,
        target: ActionTarget,
        input: ActionInput,
    ) -> BoxFuture<'static, Result<UiView>> {
        Box::pin(async move {
            self::Read
                .invoke_model(target, input)
                .await?
                .standard_view
                .ok_or(UiError::Retired)
        })
    }
}

async fn read(
    reader: &Reader,
    state: &mut State,
    operation: Operation,
    fields: std::collections::BTreeMap<String, String>,
) -> Result<UiModel> {
    let mut model = read_operation(reader, state, operation, fields).await?;
    if let Err(problem) = model.validate() {
        *state = State::Initial;
        let mut view = initial(reader);
        view.elements.insert(
            0,
            UiElement::Text {
                text: format!("Service view unavailable: {}", error(problem)),
            },
        );
        model = UiModel::standard(view);
        model.validate()?;
    }
    let published = Published {
        model: model.clone(),
        remote: match state {
            State::Remote(remote) => Some(remote.source.clone()),
            _ => None,
        },
    };
    *reader.published.lock().expect("service UI publication") = Some(published);
    Ok(model)
}
async fn read_operation(
    reader: &Reader,
    state: &mut State,
    operation: Operation,
    fields: std::collections::BTreeMap<String, String>,
) -> Result<UiModel> {
    if !matches!(operation, Operation::Invoke { .. } | Operation::Close) && !fields.is_empty() {
        return Err(error("Unexpected service UI fields"));
    }
    match operation {
        Operation::Close => {
            *state = State::Initial;
            Ok(UiModel::standard(initial(reader)))
        }
        Operation::List { after } => {
            *state = State::Initial;
            reader
                .published
                .lock()
                .expect("service UI publication")
                .take();
            let page = reader
                .client
                .catalog(&CatalogRequest {
                    scope: reader.scope.clone(),
                    after,
                    maximum: 64,
                })
                .await
                .map_err(error)?;
            let view = catalog_view(reader, &page);
            *state = State::Catalog(page);
            Ok(UiModel::standard(view))
        }
        Operation::Open { bundle, surface } => {
            if !matches!(state, State::Catalog(page) if page.entries
                    .iter().any(|e| e.bundle == bundle && e.surface == surface))
            {
                return Err(error("Service view is outside the displayed catalog"));
            }
            *state = State::Initial;
            reader
                .published
                .lock()
                .expect("service UI publication")
                .take();
            let application = rsi_ui::fresh_identity("terminal-service-ui").map_err(error)?;
            let mut observation = reader
                .client
                .observe(&Observe {
                    application: application.clone(),
                    selections: vec![Selection {
                        scope: reader.scope.clone(),
                        bundle,
                        surface,
                    }],
                })
                .await
                .map_err(error)?;
            let item = observation
                .next()
                .await
                .map_err(error)?
                .ok_or(UiError::Retired)?;
            present(reader, state, application, observation, item, false)
        }
        Operation::Invoke {
            application,
            snapshot,
            button,
        } => invoke(reader, state, application, snapshot, button, fields).await,
    }
}
fn catalog_view(reader: &Reader, page: &CatalogPage) -> UiView {
    let mut elements = vec![];
    for entry in &page.entries {
        elements.push(button(
            reader,
            &entry.title,
            Operation::Open {
                bundle: entry.bundle.clone(),
                surface: entry.surface.clone(),
            },
        ));
    }
    if let Some(after) = &page.next {
        elements.push(button(
            reader,
            "More service extensions",
            Operation::List {
                after: Some(after.clone()),
            },
        ));
    }
    if elements.is_empty() {
        elements.push(UiElement::Text {
            text: "No standard service views available.".into(),
        });
    }
    UiView {
        title: "Service extensions".into(),
        elements,
    }
}
async fn invoke(
    reader: &Reader,
    state: &mut State,
    application: String,
    snapshot: String,
    button: usize,
    fields: std::collections::BTreeMap<String, String>,
) -> Result<UiModel> {
    let current = std::mem::take(state);
    let State::Remote(mut remote) = current else {
        *state = current;
        return Err(UiError::Retired);
    };
    let previous = remote.source.revision;
    if application != remote.source.application || snapshot != previous.to_string() {
        *state = State::Remote(remote);
        return Err(UiError::Retired);
    }
    let mut latest = None;
    for _ in 0..16 {
        let Some(next) = remote.observation.next().now_or_never() else {
            break;
        };
        latest = Some(next.map_err(error)?.ok_or(UiError::Retired)?);
    }
    if let Some(item) = latest {
        if item.snapshot.revision != previous {
            return present(reader, state, application, remote.observation, item, true);
        }
        remote.ticket = item.ticket;
    }
    if button >= remote.buttons.len() {
        *state = State::Remote(remote);
        return Err(error("Action is outside displayed service view"));
    }
    let (action, value) = remote.buttons.swap_remove(button);
    let request = Invoke {
        application: remote.source.application,
        action: rsi_ui::PresentationAction {
            presentation: remote.source.presentation,
            revision: previous,
            action,
        },
        ticket: remote.ticket.ok_or(UiError::Retired)?,
        input: ActionInput { value, fields },
    };
    reader.client.invoke(&request).await.map_err(error)?;
    for _ in 0..16 {
        let item = remote
            .observation
            .next()
            .await
            .map_err(error)?
            .ok_or(UiError::Retired)?;
        if item.snapshot.revision > previous && item.ticket.is_some() {
            return present(reader, state, application, remote.observation, item, false);
        }
    }
    Err(error("Service view did not produce a new bounded snapshot"))
}
fn present(
    reader: &Reader,
    state: &mut State,
    application: String,
    observation: UiObservation,
    item: Item,
    changed: bool,
) -> Result<UiModel> {
    let snapshot = item.snapshot;
    let revision = snapshot.revision.to_string();
    let mut view = snapshot
        .model
        .standard_view
        .ok_or_else(|| error("This extension has no standard terminal presentation"))?;
    let mut buttons = Vec::new();
    for element in &mut view.elements {
        if let UiElement::Button { action, value, .. } = element {
            let button = buttons.len();
            buttons.push((std::mem::replace(action, "read".into()), value.take()));
            *value = serde_json::to_value(Request {
                revision: reader.revision.clone(),
                operation: Operation::Invoke {
                    application: application.clone(),
                    snapshot: revision.clone(),
                    button,
                },
            })
            .expect("bounded service action");
        }
    }
    if changed {
        view.elements.insert(
            0,
            UiElement::Text {
                text: "Service view changed. Review the values and choose the action again.".into(),
            },
        );
    }
    // Closing is local control and must not forward the remote form's editable fields.
    view.elements
        .push(button(reader, "Close service view", Operation::Close));
    let mut model = UiModel::standard(view);
    model.data = snapshot.model.data;
    model.sources = snapshot.model.sources;
    *state = State::Remote(Remote {
        source: RemoteSource {
            application,
            presentation: snapshot.presentation,
            revision: snapshot.revision,
        },
        observation,
        ticket: item.ticket,
        buttons,
    });
    Ok(model)
}

#[cfg(test)]
mod tests;
