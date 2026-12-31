//! Historical output interpretation from a saved composition baseline.

use crate::{AgentCompositionError, DomainError, Result};
use rsi_agent_session_protocol::{DomainIdentity, DomainSnapshot};
use rsi_tools_protocol::{
    MAXIMUM_REGISTERED_TOOLS, MAXIMUM_TOOL_OUTPUT_CATALOG_BYTES, ToolOutputDeclaration,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Exact-name output declarations frozen when the generation was composed.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(transparent)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ToolOutputCatalog(BTreeMap<String, ToolOutputDeclaration>);

impl<'de> Deserialize<'de> for ToolOutputCatalog {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        Self::new(BTreeMap::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

impl ToolOutputCatalog {
    /// Reserved even for generations with no typed Tools.
    pub const DOMAIN: &'static str = "rsi.tools.outputs";

    /// Durable output catalog identity; distinct from the individual tool versions.
    ///
    /// # Panics
    /// Panics only if the fixed built-in domain identity becomes invalid.
    pub fn identity() -> DomainIdentity {
        DomainIdentity::new(Self::DOMAIN, 1).expect("fixed domain identity")
    }

    /// Validates a complete snapshot from the sealed Tool runtime.
    ///
    /// # Errors
    /// Rejects invalid names and aggregate count or encoded-byte overflow.
    pub fn new(declarations: BTreeMap<String, ToolOutputDeclaration>) -> Result<Self> {
        let result = Self(declarations);
        result
            .validate()
            .map_err(AgentCompositionError::InvalidInput)?;
        Ok(result)
    }

    /// Reads only the supplied baseline. Absence denotes legacy untyped history.
    ///
    /// # Errors
    /// Rejects unsupported domain codecs and invalid saved output declarations.
    pub fn from_baseline(baseline: &[DomainSnapshot]) -> Result<Option<Self>> {
        baseline
            .iter()
            .find(|state| state.identity().id() == Self::DOMAIN)
            .map(Self::decode_saved)
            .transpose()
    }

    pub(super) fn decode_saved(snapshot: &DomainSnapshot) -> Result<Self> {
        let value = Self::saved_value(snapshot)?;
        if rsi_counters::observe!(
            Verification,
            snapshot.references() != &rsi_agent_session_protocol::ReferenceCollector::default()
        ) {
            return Err(Self::invalid_saved());
        }
        Self::deserialize(value).map_err(|_| Self::invalid_saved())
    }

    /// Decodes only one declaration for read-only presentation of a saved result.
    ///
    /// # Errors
    /// Rejects an unknown Domain codec, a non-object catalog or an invalid selected declaration.
    pub fn recorded_declaration(
        snapshot: &DomainSnapshot,
        name: &str,
    ) -> Result<Option<ToolOutputDeclaration>> {
        Self::saved_value(snapshot)?
            .as_object()
            .ok_or_else(Self::invalid_saved)?
            .get(name)
            .map(ToolOutputDeclaration::deserialize)
            .transpose()
            .map_err(|_| Self::invalid_saved())
    }

    fn saved_value(snapshot: &DomainSnapshot) -> Result<&serde_json::Value> {
        let identity = Self::identity();
        if rsi_counters::observe!(Verification, snapshot.identity() != &identity) {
            return Err(AgentCompositionError::UnsupportedSeedCodec {
                stored: snapshot.identity().clone(),
                expected: identity,
            });
        }
        Ok(snapshot.state().value())
    }

    fn invalid_saved() -> AgentCompositionError {
        DomainError::InvalidState {
            domain: Self::DOMAIN.into(),
            reason: "invalid saved tool output declarations".into(),
        }
        .into()
    }

    /// Looks up the exact `ToolIntent` name; no provider or current registry is consulted.
    pub fn get(&self, name: &str) -> Option<&ToolOutputDeclaration> {
        self.0.get(name)
    }

    /// Whether this generation has any typed outputs.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Bounded, name-ordered declarations for read-only consumers.
    pub fn declarations(&self) -> &BTreeMap<String, ToolOutputDeclaration> {
        &self.0
    }

    fn validate(&self) -> std::result::Result<(), String> {
        rsi_counters::observe!(Verification);
        rsi_counters::observe!(Budgets);
        if self.0.len() > MAXIMUM_REGISTERED_TOOLS {
            return Err("too many tool output declarations".into());
        }
        let mut bytes = 2 + self.0.len().saturating_sub(1);
        for (name, output) in &self.0 {
            rsi_tools_protocol::validate_identifier("tool name", name)
                .map_err(|_| "invalid declared tool name".to_owned())?;
            bytes += name.len() + 3 + output.encoded_len();
        }
        if bytes > MAXIMUM_TOOL_OUTPUT_CATALOG_BYTES {
            return Err(format!(
                "tool output catalog exceeds {MAXIMUM_TOOL_OUTPUT_CATALOG_BYTES} bytes"
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
rsi_persistence_testkit::payload_contract!(
    persistence_tool_outputs,
    ToolOutputCatalog,
    ToolOutputCatalog::identity().version(),
    format!(
        "tests/fixtures/persistence/tool_outputs-v{}.json",
        ToolOutputCatalog::identity().version()
    ),
    {
        let samples: Vec<ToolOutputCatalog> = vec![ToolOutputCatalog::new(BTreeMap::new()).unwrap(),ToolOutputCatalog::new([("fixture".into(),rsi_tools_protocol::ToolOutputDeclaration::new("fixture",1,serde_json::json!({"type":"object","properties":{"z":{"type":"integer"},"a":{"type":"string"}},"required":["z"]})).unwrap())].into()).unwrap()];

        samples
    }
);

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_agent_session_protocol::DomainStateValue;
    use serde_json::json;

    #[test]
    fn matching_output_state_never_authorizes_a_different_codec_or_references() {
        use rsi_agent_session_protocol::{ReferenceCollector, SessionId};

        let catalog = |kind| {
            let output =
                ToolOutputDeclaration::new("fixture.echo", 1, json!({"type":kind})).unwrap();
            let outputs = ToolOutputCatalog::new([("echo".into(), output)].into()).unwrap();
            crate::DomainCatalog::new([outputs.registration().unwrap()]).unwrap()
        };
        let current = catalog("string");
        let state = &current.baseline()[0];
        let saved = serde_json::from_slice(&serde_json::to_vec(state).unwrap()).unwrap();
        current.validate_snapshot(&saved).unwrap();
        let older = catalog("number");
        current.validate_snapshot(&older.baseline()[0]).unwrap();

        let mut changed = state.state().value().clone();
        changed["echo"]["schema"]["type"] = json!("number");
        let altered = DomainSnapshot::new(
            state.identity().clone(),
            DomainStateValue::new(changed).unwrap(),
        );
        assert!(matches!(
            current.validate_snapshot(&altered),
            Err(DomainError::InvalidState { .. })
        ));

        let mut references = ReferenceCollector::default();
        references
            .session(&SessionId::new("extra").unwrap())
            .unwrap();
        let with_edge = saved.with_references(references);
        let seed = crate::AgentGenerationSeed::new(vec![with_edge.clone()]).unwrap();
        assert!(matches!(
            ToolOutputCatalog::seal(BTreeMap::new(), &seed),
            Err(AgentCompositionError::Domain(
                DomainError::InvalidState { .. }
            ))
        ));
        assert!(matches!(
            current.validate_snapshot(&with_edge),
            Err(DomainError::InvalidState { .. })
        ));
        let future = DomainSnapshot::new(
            DomainIdentity::new(ToolOutputCatalog::DOMAIN, 2).unwrap(),
            state.state().clone(),
        );
        assert!(matches!(
            current.validate_snapshot(&future),
            Err(DomainError::Unsupported(_))
        ));
    }

    #[test]
    fn registration_checks_the_schema_as_it_will_be_stored() {
        // With arbitrary-precision JSON this object becomes a number on reload.
        let mut schema = json!({"const": {}});
        schema["const"]["$serde_json::private::Number"] = json!("42");
        let declaration = ToolOutputDeclaration::new("fixture.number", 1, schema).unwrap();
        let catalog = ToolOutputCatalog::new([("echo".into(), declaration)].into()).unwrap();
        assert!(matches!(
            catalog.registration(),
            Err(DomainError::InvalidState { .. })
        ));
    }

    #[test]
    fn registration_preserves_the_admitted_wire_catalog() {
        let output = |schema| ToolOutputDeclaration::new("fixture.output", 1, schema).unwrap();
        let declarations = [
            ("empty".into(), output(json!(false))),
            (
                "echo".into(),
                output(json!({"const":{"z":[1.125, true], "a":"text"}})),
            ),
        ];
        let catalog = ToolOutputCatalog::new(declarations.into()).unwrap();
        let frozen = crate::DomainCatalog::new([catalog.registration().unwrap()]).unwrap();
        let [state] = frozen.baseline() else {
            panic!("one output catalog")
        };
        assert_eq!(
            serde_json::to_vec(state.state()).unwrap(),
            serde_json::to_vec(&catalog).unwrap()
        );
        assert_eq!(
            ToolOutputCatalog::from_baseline(frozen.baseline()).unwrap(),
            Some(catalog)
        );
    }

    #[test]
    fn catalog_admission_and_session_storage_have_distinct_limits() {
        let output = ToolOutputDeclaration::new(
            "fixture.large",
            1,
            json!({"type":"object","description":"a".repeat(16384)}),
        )
        .unwrap();
        let declarations = |count| {
            (0..count)
                .map(|n| (format!("probe-{n}"), output.clone()))
                .collect()
        };
        let catalog = ToolOutputCatalog::new(declarations(16)).unwrap();
        assert!(matches!(
            catalog.registration(),
            Err(DomainError::InvalidState { .. })
        ));
        assert!(matches!(
            ToolOutputCatalog::new(declarations(128)),
            Err(AgentCompositionError::InvalidInput(message)) if message.contains(&MAXIMUM_TOOL_OUTPUT_CATALOG_BYTES.to_string())
        ));
    }

    #[test]
    fn inspection_checks_only_the_named_declaration_but_recovery_checks_the_catalog() {
        let output =
            ToolOutputDeclaration::new("fixture.echo", 1, json!({"type":"number"})).unwrap();
        let state =
            DomainStateValue::new(json!({"echo":output,"broken":{"schema_digest":"invalid"}}))
                .unwrap();
        let saved = DomainSnapshot::new(ToolOutputCatalog::identity(), state.clone());
        assert_eq!(
            ToolOutputCatalog::recorded_declaration(&saved, "echo").unwrap(),
            Some(output)
        );
        assert!(
            ToolOutputCatalog::recorded_declaration(&saved, "other")
                .unwrap()
                .is_none()
        );
        assert!(ToolOutputCatalog::recorded_declaration(&saved, "broken").is_err());
        assert!(ToolOutputCatalog::from_baseline(&[saved]).is_err());
        let future =
            DomainSnapshot::new(DomainIdentity::new("rsi.tools.outputs", 2).unwrap(), state);
        assert!(ToolOutputCatalog::recorded_declaration(&future, "echo").is_err());
    }
}
