//! Closed UI operation DTOs; semantic scope validation belongs to the target owner.
use rsi_api_protocol::{
    ApiError, ByteBudget, OperationAccess, OperationClass, OperationEffect, OperationId,
    OperationSpec, RequestEncoding, Result, RetainedBytes,
};
use rsi_ui::{ActionInput, ModelSnapshot, PresentationAction, PresentationIdentity, SnapshotPin};
use serde::{Deserialize, Serialize};

const ENVELOPE_BYTES: usize = 4096;
/// Full model plus bounded transport envelope.
pub const MAXIMUM_ITEM_BYTES: usize = rsi_ui::MAXIMUM_VIEW_BYTES + ENVELOPE_BYTES;
pub use rsi_ui::{CatalogCursor, CatalogEntry, CatalogPage, ExportScope};
/// A stable selection; the server creates fresh generation-bound references.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    /// Actual domain target requested by the caller.
    pub scope: ExportScope,
    /// Declared contribution name.
    pub bundle: String,
    /// Bundle-local surface name.
    pub surface: String,
}
/// Request for a page of declarations in an authorized scope.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogRequest {
    /// Semantic target scope.
    pub scope: ExportScope,
    /// Exclusive logical continuation; replacement may require a fresh catalog.
    pub after: Option<CatalogCursor>,
    /// Number of entries, in 1..=64.
    pub maximum: usize,
}
/// One multiplexed observer for this exact application lifetime.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observe {
    /// Client-generated lifetime nonce; grants no authority.
    pub application: String,
    /// At most 16 independently bound presentations.
    pub selections: Vec<Selection>,
}
/// Complete presentation item; ticket absence means invocation is busy or closed.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    /// Index in the observer's immutable selections.
    pub selection: usize,
    /// Full model including its exact presentation epoch and revision.
    pub snapshot: ModelSnapshot,
    /// One current replay fence; consumed even when UI admission fails.
    pub ticket: Option<String>,
}
impl Item {
    pub(crate) fn encode(
        budget: &ByteBudget,
        maximum: usize,
        selection: usize,
        snapshot: SnapshotPin,
        ticket: Option<&str>,
    ) -> Result<RetainedBytes> {
        use std::io::Write as _;

        // Only SnapshotPin can supply the complete, already validated JSON value.
        let mut frame = arrayvec::ArrayVec::<u8, ENVELOPE_BYTES>::new();
        rsi_counters::observe!(Serialization);
        write!(frame, r#"{{"selection":{selection},"snapshot":"#).expect("decimal selection fits");
        let split = frame.len();
        frame
            .try_extend_from_slice(br#","ticket":"#)
            .expect("fixed ticket key fits");
        serde_json::to_writer(&mut frame, &ticket).map_err(|_| ApiError::Capacity)?;
        frame.try_push(b'}').map_err(|_| ApiError::Capacity)?;
        let bytes = snapshot.bytes().as_bytes();
        let size = frame.len() + bytes.len();
        if size > maximum {
            return Err(ApiError::Capacity);
        }
        let mut item = budget.reserve(size)?.receive();
        item.append(&frame[..split])?;
        item.append(bytes)?;
        item.append(&frame[split..])?;
        Ok(item.finish().with_retention(snapshot))
    }
}
/// One action from a displayed snapshot, sent once.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invoke {
    /// Exact observer lifetime nonce.
    pub application: String,
    /// Exact displayed action address.
    pub action: PresentationAction,
    /// Current one-time input ticket.
    pub ticket: String,
    /// Validated bounded form data.
    pub input: ActionInput,
}
/// Byte window from one displayed model's declared source.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    /// Exact observer lifetime nonce.
    pub application: String,
    /// Exact current presentation.
    pub presentation: PresentationIdentity,
    /// Exact displayed revision.
    pub revision: u64,
    /// Source declared by that model.
    pub name: String,
    /// Byte offset in that source.
    pub offset: u64,
    /// Requested bytes, in 1..=65536.
    pub maximum: usize,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SourceLength {
    pub bytes: usize,
}
/// Exact public descriptors used by both client and registry.
pub fn operations() -> [OperationSpec; 4] {
    [
        operation("catalog"),
        operation("observe"),
        operation("invoke"),
        operation("source"),
    ]
}
pub(crate) fn operation(name: &str) -> OperationSpec {
    OperationSpec {
        protocol: rsi_api_protocol::wire_contract!(),
        id: OperationId::new("ui", name, 1).expect("constant UI operation"),
        access: OperationAccess::Authenticated,
        class: if name == "observe" {
            OperationClass::Subscription
        } else {
            OperationClass::Data
        },
        effect: if name == "invoke" {
            OperationEffect::Mutation
        } else {
            OperationEffect::Read
        },
        encoding: RequestEncoding::Json,
        maximum_request_bytes: rsi_ui::MAXIMUM_INPUT_BYTES + 4096,
        maximum_response_bytes: MAXIMUM_ITEM_BYTES,
    }
}
