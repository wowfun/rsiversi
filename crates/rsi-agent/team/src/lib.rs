//! Shared task ownership for one tree of Agents.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod board;

mod plugin;
mod tools;

pub use plugin::{TeamFactory, enable_draft, task_descriptions};

/// Root Session command for selecting the Team mode.
pub const MODE: &str = "rsi.team.mode";
/// Root Session projection of mode and current work.
pub const VIEW: &str = "rsi.team.view";

/// Durable root task board.
pub const DOMAIN: &str = "rsi.team";
const DESCRIPTION_LIMIT: usize = 16_384;
const MUTATE: &str = "rsi.team.mutate";
const CODEC_VERSION: u32 = 2;

#[cfg(test)]
rsi_persistence_testkit::payload_contract!(
    persistence_team,
    board::Board,
    CODEC_VERSION,
    format!("tests/fixtures/persistence/team-v{}.json", CODEC_VERSION),
    {
        vec![board::Board::default(), serde_json::from_value(serde_json::json!({
            "enabled":true,"last_id":5,"tasks":[
                {"id":1,"revision":3,"subject":"Plan","description":"Agree on the API","status":"completed","owner":"lead"},
                {"id":3,"revision":2,"subject":"实现","description":"Update the \"core\" API","status":"in_progress","owner":"child","blocked_by":[1],"write_scopes":["src/core"]},
                {"id":4,"revision":1,"subject":"Test","description":"Check the release","status":"pending","blocked_by":[3]}
            ],"deleted":[{"id":2,"revision":2}]
        })).unwrap()]
    },
    |path: &std::path::Path, version: u32| {
        use rsi_agent_composition_protocol::{DomainCatalog, DomainError};
        use rsi_agent_session_protocol::{DomainIdentity, DomainSnapshot, DomainStateValue};
        let bytes = std::fs::read(path).unwrap();
        let old: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let catalog = DomainCatalog::new([plugin::DEFINITION.registration()]).unwrap();
        for sample in old["payload"]["samples"].as_array().unwrap() {
            let snapshot = DomainSnapshot::new(
                DomainIdentity::new(DOMAIN, version).unwrap(),
                DomainStateValue::new(serde_json::from_str(sample.as_str().unwrap()).unwrap())
                    .unwrap(),
            );
            assert!(matches!(
                catalog.validate_snapshot(&snapshot),
                Err(DomainError::Unsupported(_))
            ));
        }
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }
);
