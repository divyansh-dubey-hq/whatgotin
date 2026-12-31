pub mod advice;
pub mod agent_settings;
pub mod auto;
pub mod belongs;
pub mod block;
pub mod changes;
pub mod cli;
pub mod commands;
pub mod control;
pub mod downloads;
pub mod drives;
pub mod elsewhere;
pub mod extensions;
#[cfg(windows)]
mod group;
pub mod held;
pub mod hook;
pub mod installs;
mod json_text;
pub mod listing;
pub mod open;
pub mod owns;
pub mod pending;
pub mod places;
pub mod receipt;
pub mod removal;
pub mod report;
pub mod run;
pub mod scripts;
pub mod secrets;
pub mod setup;
pub mod snapshot;
pub mod ssh;
pub mod system;
pub mod ties;
pub mod trust;
mod typed;

#[cfg(test)]
mod regressions;
#[cfg(test)]
mod test_pc;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod well_known;
