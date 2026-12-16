//! Shared application control logic over domain capabilities and explicit execution.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

mod entered;
pub use entered::{LiveInputClaims, visit_prepared_inputs};

mod command_submission;
mod export;
pub use export::{ExportCommand, parse_export_arguments, parse_export_tokens};
mod external;
pub use external::{ExternalBlock, ExternalCommand, ExternalController, ExternalView};
mod controller;
mod workflow;
pub use command_submission::{CommandSubmission, CommandSubmissionView};
pub use workflow::WorkflowSelection;
mod lifetime;
mod message;
mod observation;
mod queue;
mod read;
mod submission;
pub use controller::commands::{
    command_invocation, execute_command_once, query_command_result, slash_command,
};
pub use controller::resources::{
    CompletionGroup, InputCompletion, completion_rank, rank_completions,
};
pub use controller::source::SourceReadError;
pub use controller::{
    GoalControlState, GoalOperation, SessionController, SessionControllerContract,
    SessionControllerFactory,
};
pub use lifetime::{ConnectionLifetime, ConnectionLifetimeContract};
pub use message::{MessageEvent, MessageRunError, MessageSink, drive_message};
pub use observation::ObservationSinkContract;
pub use observation::{
    ObservationFailure, ObservationKind, ObservationSink, observe_interactions, observe_models,
    observe_projections, observe_session,
};
pub use queue::{QueueItem, QueueProjection, reconcile_queue, validate_queue_receipt};
pub use read::read_with_capacity_retry;
pub use submission::submit_with_reconciliation;
