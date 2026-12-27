use super::*;
use rsi_agent_session_protocol::{
    CommandArguments, CommandRevision, ContributionId, DomainRequestId, SessionCommandDescriptor,
    SessionCommandInvocation, SessionCommandReceipt, SessionCommandsView,
};
use rsi_client::{command_invocation, execute_command_once, query_command_result, slash_command};
use rsi_session_protocol::Result;
use std::sync::atomic::AtomicBool;

#[derive(Debug)]
pub struct Scenario {
    sent: Mutex<Vec<SessionCommandInvocation>>,
    queries: Mutex<Vec<DomainRequestId>>,
    reply: Mutex<Option<SessionCommandReceipt>>,
    missing: AtomicBool,
    fail_query: AtomicBool,
    blocked: AtomicBool,
    active: AtomicUsize,
    release: Semaphore,
}
impl Default for Scenario {
    fn default() -> Self {
        Self {
            sent: Mutex::default(),
            queries: Mutex::default(),
            reply: Mutex::default(),
            missing: AtomicBool::new(false),
            fail_query: AtomicBool::new(false),
            blocked: AtomicBool::new(false),
            active: AtomicUsize::new(0),
            release: Semaphore::new(0),
        }
    }
}
struct Active<'a>(&'a AtomicUsize);
impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}
impl Scenario {
    pub fn discover() -> SessionCommandsView {
        SessionCommandsView::new(
            CommandRevision::Draft { revision: 7 },
            vec![
                SessionCommandDescriptor::new(
                    ContributionId::new("fixture.plan").unwrap(),
                    "plan",
                    "Plan arguments",
                    true,
                    Some(rsi_agent_session_protocol::ComposerCommandInput::Text {
                        attachments: false,
                        hint: "Arguments".into(),
                    }),
                )
                .unwrap(),
                SessionCommandDescriptor::new(
                    ContributionId::new("fixture.structured").unwrap(),
                    "structured",
                    "Dedicated structured controls",
                    true,
                    None,
                )
                .unwrap(),
                SessionCommandDescriptor::new(
                    ContributionId::new("fixture.help").unwrap(),
                    "help",
                    "No arguments",
                    true,
                    Some(rsi_agent_session_protocol::ComposerCommandInput::None),
                )
                .unwrap(),
            ],
        )
        .unwrap()
    }
    pub async fn execute(
        &self,
        invocation: SessionCommandInvocation,
    ) -> Result<SessionCommandReceipt> {
        self.sent.lock().unwrap().push(invocation.clone());
        self.active.fetch_add(1, Ordering::SeqCst);
        let _active = Active(&self.active);
        if self.blocked.load(Ordering::SeqCst) {
            self.release.acquire().await.unwrap().forget();
        }
        if !self.missing.load(Ordering::SeqCst) {
            *self.reply.lock().unwrap() =
                Some(SessionCommandReceipt::draft_changed(&invocation, "a".repeat(64)).unwrap());
        }
        Err(SessionError::CommandOutcomeUnknown {
            request_id: invocation.request_id,
        })
    }
    pub fn status(&self, id: &DomainRequestId) -> Result<Option<SessionCommandReceipt>> {
        self.queries.lock().unwrap().push(id.clone());
        if self.fail_query.load(Ordering::SeqCst) {
            return Err(SessionError::Capacity);
        }
        Ok(self.reply.lock().unwrap().clone())
    }
}
fn invocation(_handle: &Handle, id: &str) -> SessionCommandInvocation {
    command_invocation(
        &Scenario::discover(),
        "plan",
        CommandArguments::new("on".into()).unwrap(),
        DomainRequestId::new(id).unwrap(),
    )
    .unwrap()
}

pub async fn exact_command_reconciliation(execution: Execution) {
    assert_eq!(slash_command("  /plan on  "), Some(("plan", "on")));
    assert_eq!(slash_command("//plan on"), None);
    let handle = Handle::new("session", false);
    let request = invocation(&handle, "request");
    let receipt = execute_command_once(handle.as_ref(), request.clone())
        .await
        .unwrap();
    assert_eq!(receipt.revision(), CommandRevision::Draft { revision: 8 });
    assert_eq!(
        handle.commands.sent.lock().unwrap().as_slice(),
        std::slice::from_ref(&request)
    );
    assert_eq!(
        handle.commands.queries.lock().unwrap().as_slice(),
        std::slice::from_ref(&request.request_id)
    );
    *handle.commands.reply.lock().unwrap() = None;
    assert!(matches!(
        query_command_result(handle.as_ref(), &request).await,
        Err(SessionError::CommandOutcomeUnknown { .. })
    ));
    handle.commands.fail_query.store(true, Ordering::SeqCst);
    assert!(
        query_command_result(handle.as_ref(), &request)
            .await
            .is_err()
    );
    handle.commands.fail_query.store(false, Ordering::SeqCst);
    let mut forged = request.clone();
    forged.arguments = CommandArguments::new("off".into()).unwrap();
    *handle.commands.reply.lock().unwrap() =
        Some(SessionCommandReceipt::draft_changed(&forged, "a".repeat(64)).unwrap());
    assert!(matches!(
        query_command_result(handle.as_ref(), &request).await,
        Err(SessionError::CommandOutcomeUnknown { .. })
    ));
    assert_eq!(
        handle.commands.sent.lock().unwrap().len(),
        1,
        "absence, failed query and mismatched receipt never replay"
    );
    owned_commands(execution.clone()).await;
    saved_submission(execution).await;
}

pub async fn goal_receipt(execution: Execution) {
    let runtime = Runtime::with_execution(rsi_meta::RuntimeLimits::default(), execution).unwrap();
    let handle = Handle::new("goal-receipt", false);
    install_service(&runtime, vec![handle.clone()]).await;
    let context = runtime
        .root()
        .isolate_local_fresh::<SessionControllerContract>()
        .unwrap()
        .0;
    let fiber = controller(&context, &handle, Sink::new(false), None).await;
    let controller = context.lookup_local::<SessionControllerContract>().unwrap();
    let id = DomainRequestId::new("check-this").unwrap();
    let request = rsi_goal::GoalControl {
        request_id: id.clone(),
        expected_revision: CommandRevision::Draft { revision: 7 },
        action: serde_json::from_value(serde_json::json!({"action":"pause","id":"goal"})).unwrap(),
        published_at_ms: None,
    };
    assert!(matches!(
        controller
            .goal_operation(rsi_client::GoalOperation::Submit(request.clone()))
            .await,
        Err(SessionError::CommandOutcomeUnknown { .. })
    ));
    assert!(
        controller
            .goal_operation(rsi_client::GoalOperation::Submit(request))
            .await
            .is_err()
    );
    let check =
        |request_id| controller.goal_operation(rsi_client::GoalOperation::Check(request_id));
    assert!(check(DomainRequestId::new("stale").unwrap()).await.is_err());
    assert!(handle.commands.queries.lock().unwrap().is_empty());
    handle.commands.fail_query.store(true, Ordering::SeqCst);
    assert!(matches!(
        check(id.clone()).await,
        Err(SessionError::CommandOutcomeUnknown { .. })
    ));
    handle.commands.fail_query.store(false, Ordering::SeqCst);
    let receipt = check(id.clone()).await.unwrap();
    assert_eq!(receipt.request_id(), &id);
    assert!(check(id.clone()).await.is_err());
    assert!(matches!(
        &*controller.goal_control_state(),
        rsi_client::GoalControlState::Idle
    ));
    assert_eq!(handle.commands.sent.lock().unwrap().len(), 1);
    assert_eq!(*handle.commands.queries.lock().unwrap(), [id.clone(), id]);
    assert!(fiber.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_complete());
}

async fn saved_submission(execution: Execution) {
    let runtime = Runtime::with_execution(rsi_meta::RuntimeLimits::default(), execution).unwrap();
    let handle = Handle::new("saved-command", false);
    handle.commands.missing.store(true, Ordering::SeqCst);
    install_service(&runtime, vec![handle.clone()]).await;
    let context = runtime.root();
    let fiber = controller(&context, &handle, Sink::new(false), None).await;
    let client = context.lookup_local::<SessionControllerContract>().unwrap();
    let saved = rsi_client::CommandSubmission::default();
    assert!(saved.is_empty());
    assert!(saved.pending_request_id().is_none());
    assert!(
        saved
            .try_slash(
                &client,
                "/skill argument",
                DomainRequestId::new("skill").unwrap()
            )
            .await
            .unwrap()
            .is_none()
    );
    assert!(handle.commands.sent.lock().unwrap().is_empty());
    assert!(
        saved
            .try_slash(&client, "/plan on", DomainRequestId::new("saved").unwrap())
            .await
            .is_err()
    );
    let frozen = saved.view().pending.unwrap();
    assert!(!saved.is_empty());
    assert_eq!(
        saved.pending_request_id().as_ref(),
        Some(&frozen.request_id)
    );
    assert!(
        saved
            .try_slash(
                &client,
                "/plan off",
                DomainRequestId::new("replacement").unwrap()
            )
            .await
            .is_err()
    );
    assert_eq!(saved.view().pending.as_ref(), Some(&frozen));
    assert!(fiber.dispose().await.is_clean());
    assert!(saved.refresh(&client).await.is_err());
    assert_eq!(saved.view().pending.as_ref(), Some(&frozen));
    let replacement = controller(&context, &handle, Sink::new(false), None).await;
    let client = context.lookup_local::<SessionControllerContract>().unwrap();
    *handle.commands.reply.lock().unwrap() =
        Some(SessionCommandReceipt::draft_changed(&frozen, "a".repeat(64)).unwrap());
    saved.refresh(&client).await.unwrap();
    assert!(saved.pending_request_id().is_none());
    assert!(
        !saved.is_empty(),
        "the compact receipt still belongs to the Session"
    );
    assert!(saved.view().pending.is_none());
    assert_eq!(
        saved.view().receipt.unwrap().request_id(),
        &frozen.request_id
    );
    assert_eq!(handle.commands.sent.lock().unwrap().as_slice(), &[frozen]);
    assert!(replacement.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

async fn owned_commands(execution: Execution) {
    let runtime =
        Runtime::with_execution(rsi_meta::RuntimeLimits::default(), execution.clone()).unwrap();
    let handle = Handle::new("commands", false);
    handle.commands.blocked.store(true, Ordering::SeqCst);
    install_service(&runtime, vec![handle.clone()]).await;
    let context = runtime
        .root()
        .isolate_local_fresh::<SessionControllerContract>()
        .unwrap()
        .0;
    let fiber = controller(&context, &handle, Sink::new(false), None).await;
    let controller = context.lookup_local::<SessionControllerContract>().unwrap();
    let view = controller.commands().await.unwrap();
    assert_eq!(view.revision(), CommandRevision::Draft { revision: 7 });
    let (catalog, _) = controller.completion_catalog(&["plan"]).await.unwrap();
    let commands: Vec<_> = catalog
        .iter()
        .filter(|entry| entry.group == rsi_client::CompletionGroup::Command)
        .collect();
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].name, "help");
    assert_eq!(
        commands[0].composer_input,
        Some(rsi_agent_session_protocol::ComposerCommandInput::None)
    );
    for index in 0..4 {
        drop(controller.execute_command(invocation(&handle, &format!("request{index}"))));
    }
    until(&execution, || {
        handle.commands.active.load(Ordering::SeqCst) == 4
    })
    .await;
    assert!(matches!(
        controller
            .execute_command(invocation(&handle, "overflow"))
            .await,
        Err(SessionError::Capacity)
    ));
    assert!(matches!(
        controller.commands().await,
        Err(SessionError::Capacity)
    ));
    assert_eq!(handle.commands.sent.lock().unwrap().len(), 4);
    assert!(fiber.dispose().await.is_clean());
    assert_eq!(handle.commands.active.load(Ordering::SeqCst), 0);
    assert!(matches!(
        controller
            .execute_command(invocation(&handle, "retired"))
            .await,
        Err(SessionError::ShuttingDown)
    ));
    assert_eq!(handle.commands.sent.lock().unwrap().len(), 4);
    assert!(runtime.shutdown().await.is_clean());
}
