//! Bounded reminder intent and generation-owned scheduling interface.
#![deny(unsafe_code)]
#![warn(missing_docs)]
mod cron;
pub use cron::CronSchedule;
mod rrule;
pub use rrule::RRule;
mod state;
pub use state::*;
/// Durable reminder domain identity.
pub const SCHEDULE_DOMAIN: &str = "rsi.schedule";
/// Current durable reminder codec, shared with exact-version authority consumers.
pub const SCHEDULE_CODEC_VERSION: u32 = 6;
/// Internal atomic reservation command.
pub const SCHEDULE_RESERVE: &str = "rsi.schedule.reserve";
/// Internal idle admission for a fresh destination.
pub const SCHEDULE_DISPATCH: &str = "rsi.schedule.dispatch";
/// Internal terminal settlement command.
pub const SCHEDULE_SETTLE: &str = "rsi.schedule.settle";
/// Owner command to create or edit one reminder in a retained root Session.
pub const SCHEDULE_CHANGE: &str = "rsi.schedule.change";
/// Operator command to remove one reminder while preserving admitted work.
pub const SCHEDULE_DELETE: &str = "rsi.schedule.delete";
/// Remove observed completed reminders in one source transaction.
pub const SCHEDULE_DELETE_INACTIVE: &str = "rsi.schedule.delete-inactive";
/// Operator command to queue one execution without changing the rule.
pub const SCHEDULE_RUN: &str = "rsi.schedule.run";
mod service;
pub use service::*;
mod plugin;
pub use plugin::{
    ReserveSchedule, ScheduleFactory, SettleSchedule, initial_human_root, mutation_id,
};
