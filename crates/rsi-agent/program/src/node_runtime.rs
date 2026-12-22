//! Re-export shared Node runtime types and define `ProgramRuntimeSource` for `rsi.agent.program.runtime`.

pub use rsi_node_runtime::{
    MINIMUM_NODE_VERSION, NODE_RUNTIME_PLUGIN_ID, NodeRuntime, NodeRuntimeConfiguration,
    NodeRuntimeContract, NodeRuntimeFactory, expected_node_arch,
};
use serde::Deserialize;

/// Configuration accepted by `rsi.agent.program.runtime` (either direct or shared `rsi.node.runtime`).
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum ProgramRuntimeSource {
    /// Explicit standalone `ProgramConfiguration`.
    Direct(NodeRuntimeConfiguration),
    /// Consumes the active shared `NodeRuntimeContract` (`{"shared_node_runtime": true}`).
    Shared {
        /// Must be `true` to opt into `NodeRuntimeContract`.
        shared_node_runtime: bool,
    },
}

impl ProgramRuntimeSource {
    /// Validates static configuration without probing Node.
    ///
    /// # Errors
    /// Rejects invalid direct configuration or `shared_node_runtime: false`.
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Direct(configuration) => configuration.validate(),
            Self::Shared {
                shared_node_runtime: true,
            } => Ok(()),
            Self::Shared {
                shared_node_runtime: false,
            } => Err("shared_node_runtime must be true when specified".into()),
        }
    }
}
