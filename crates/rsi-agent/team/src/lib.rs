//! Shared task ownership for one tree of Agents.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod board;

mod plugin;
mod tools;

pub use plugin::{TeamFactory, task_description};

/// Root Session command for selecting the Team mode.
pub const MODE: &str = "rsi.team.mode";
/// Root Session projection of mode and current work.
pub const VIEW: &str = "rsi.team.view";

/// Durable root task board.
pub const DOMAIN: &str = "rsi.team";
const DESCRIPTION_LIMIT: usize = 16_384;
const MUTATE: &str = "rsi.team.mutate";
const CODEC_VERSION: u32 = 1;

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
            ]
        })).unwrap()]
    }
);
