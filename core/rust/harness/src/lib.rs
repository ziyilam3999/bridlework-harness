//! Privacy gate engine (std only).

#[cfg(unix)]
pub mod ac_lock;
#[cfg(unix)]
pub mod both_ends;
#[cfg(unix)]
pub mod body_cites;
pub mod build_check;
#[cfg(unix)]
pub mod caps;
pub mod classes;
pub mod cli;
pub mod config;
pub mod control;
pub mod core_layering;
pub mod death;
pub mod decode;
pub mod detect;
pub mod events;
#[cfg(unix)]
pub mod evidence;
pub mod explain;
#[cfg(unix)]
pub mod finalize;
pub mod fix_tier;
#[cfg(debug_assertions)]
pub mod fixtures;
pub mod friction;
pub mod friction_event;
pub mod friction_loop;
#[cfg(unix)]
pub mod friction_suggest;
#[cfg(unix)]
pub mod friction_suggest_jev;
#[cfg(unix)]
pub mod goal;
#[cfg(unix)]
pub mod goal_status;
pub mod gate_result;
pub mod gates;
pub mod gitio;
#[cfg(unix)]
pub mod handback;
#[cfg(unix)]
pub mod human_origin;
pub mod intake;
pub mod lane;
#[cfg(unix)]
pub mod launcher;
pub mod lesson;
pub mod lesson_brief;
pub mod lesson_replay;
pub mod limit_check;
pub mod manifest;
#[cfg(unix)]
pub mod merge_text;
#[cfg(unix)]
pub mod owed;
#[cfg(unix)]
pub(crate) mod open_flags;
pub mod overlay;
#[cfg(unix)]
pub mod packet;
pub mod permission;
pub mod path_map;
#[cfg(unix)]
pub mod plan_gate;
pub mod plan;
pub mod plan_index;
pub mod plugin;
#[cfg(unix)]
pub mod quarantine;
pub mod question_class;
#[cfg(unix)]
pub mod recover;
pub mod repo_id;
#[cfg(unix)]
pub mod review_cap;
pub mod review_recall;
#[cfg(unix)]
pub mod risk;
pub mod runner;
#[cfg(unix)]
pub mod scratch;
pub mod scan;
#[cfg(all(test, unix))]
mod seeded;
#[cfg(unix)]
pub mod session_close;
pub mod session_name;
#[cfg(unix)]
pub mod session_watch;
#[cfg(unix)]
pub mod session_watch_log;
pub mod session_tokens;
#[cfg(unix)]
pub mod signoff;
#[cfg(unix)]
pub mod spot_check;
pub mod status;
#[cfg(unix)]
pub mod supervisor;
#[cfg(unix)]
pub mod teardown;
pub mod ticket;
#[cfg(unix)]
pub mod ticket_gate;
#[cfg(unix)]
pub mod tree_prep;
#[cfg(unix)]
pub mod workspace;
#[cfg(unix)]
pub mod workspace_check;
#[cfg(unix)]
pub mod words_only;

/// Crate version string printed by `harness --version`.
pub fn version_line() -> String {
    format!("harness {}", env!("CARGO_PKG_VERSION"))
}
