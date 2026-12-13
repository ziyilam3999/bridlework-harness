//! Event log core (std only): the append-only JSON Lines file the caps' refusals are recorded in.
//! One event per line, compact, fixed key order, every key present, `v` (schema version) on every line. Since v2 every
//! event also carries its run identity: `run_id` (who issued the run this line belongs to), `role` and `model`; the first
//! line of a self-issued run is a `run_issued` event. An event missing any of these is refused, never guessed or defaulted.
//! Reader: every complete line must be a valid event (else CORRUPTION, the read stops there); a final fragment with no
//! trailing newline is a TORN TAIL, reported and never parsed. Writer: one `write()` of the whole line, then `sync_all`;
//! refuses to append onto a torn tail (it would fuse a new event onto garbage) and refuses an append that would take the
//! log past `LOG_READ_CAP` (the same cap the reader enforces, so a written log is never made unreadable by its own writer).
//! The cut of a torn tail is `cut_log_tail`, the repair step `harness recover --apply` runs (`docs/recover.md`).
//! Kinds: seventeen today — the four base kinds (the PRE-B v2 shape with the run identity) and the thirteen P1b kinds
//! (payload kinds, no identity fields yet). Each kind's exact key set, value shapes and `v` are declared ONCE in the
//! kind table below; the reader, the writer and the schema test all consult that table and nothing else.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Schema version written on every line and the only one this reader accepts. A v1 line (no run identity) is refused
/// with the line and `v` named, never upgraded by guess.
pub const SCHEMA_VERSION: u64 = 2;
/// Largest accepted line in bytes, newline included. Keeps each append one small write.
pub const LINE_CAP: usize = 4096;
/// Largest whole-log read into memory in one go, in bytes — and, since #213, the largest log the writers will
/// produce: an append that would take the log past this cap is refused before a byte is written. The cap is
/// the LARGEST ACCEPTED length (the `config.rs` convention): a log of exactly this many bytes is read (and may
/// be written to exactly), one byte more is refused before a single log byte is buffered. One constant binds
/// both faces; the number is the constant's own value, printed in every refusal. Rotation past this size is a
/// separate concern (deferred).
pub const LOG_READ_CAP: u64 = 64 * 1024 * 1024;
/// Keys of every v2 base kind, in canonical order (the PRE-B envelope, bytes as on master).
const KEYS_V2: [&str; 9] = ["v", "kind", "ts_ms", "run_id", "ticket", "repo", "reason", "role", "model"];

/// The single envelope declaration of the thirteen P1b kinds: the keys each of them carries before its payload. Today it
/// is the trio every line shares; the PRE-B run identity (`run_id`, `role`, `model`) joins these thirteen kinds by editing
/// THIS one list, once a run issuer exists — nowhere else.
const P1B_ENVELOPE: [&str; 3] = ["v", "kind", "ts_ms"];

/// The reason token of the `run_issued` line a self-issuing invocation appends before its first event.
pub const REASON_RUN_ISSUED: &str = "self-issue";

// ---------------------------------------------------------------- the kind table (the one source of every shape)

/// The value shape of one payload key. A value outside its declared shape is refused naming the key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// A plain token (`token_ok`).
    Token,
    /// A full lowercase uuid, `8-4-4-4-12` hex; a short id is refused (every comparison is uuid to uuid).
    Uuid,
    /// 64 lowercase hex digits.
    Hex64,
    /// 40 or 64 lowercase hex digits (a git sha, either length a repository may use).
    Sha,
    /// Token segments joined by `/`: no leading `/`, no empty, `.` or `..` segment, no `~` — so neither an absolute
    /// nor a home path can be written.
    RelPath,
    /// An unsigned integer.
    Num,
    /// Exactly one of the listed tokens.
    OneOf(&'static [&'static str]),
}

impl Shape {
    /// Check a string value against this shape; the error names the key and the shape it broke.
    fn check_str(&self, key: &str, s: &str) -> Result<(), String> {
        match self {
            Shape::Token => {
                if token_ok(s) {
                    Ok(())
                } else {
                    Err(format!("{key} must be a plain token (lowercase letters, digits, '-', '_', '.'; not empty, not '.' or '..')"))
                }
            }
            Shape::Uuid => {
                if uuid_ok(s) {
                    Ok(())
                } else {
                    Err(format!("{key} must be a full lowercase uuid (8-4-4-4-12 hex; a short id is refused)"))
                }
            }
            Shape::Hex64 => {
                if s.len() == 64 && lower_hex(s) {
                    Ok(())
                } else {
                    Err(format!("{key} must be 64 lowercase hex digits"))
                }
            }
            Shape::Sha => {
                if (s.len() == 40 || s.len() == 64) && lower_hex(s) {
                    Ok(())
                } else {
                    Err(format!("{key} must be 40 or 64 lowercase hex digits"))
                }
            }
            Shape::RelPath => {
                if relpath_ok(s) {
                    Ok(())
                } else {
                    Err(format!("{key} must be a relative path: plain token segments joined by '/', no leading '/', no empty, '.' or '..' segment"))
                }
            }
            Shape::OneOf(vals) => {
                if vals.contains(&s) {
                    Ok(())
                } else {
                    Err(format!("{key} must be one of {vals:?}"))
                }
            }
            Shape::Num => Err(format!("{key} must be an unsigned integer")),
        }
    }
}

fn lower_hex(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Full lowercase uuid `8-4-4-4-12` hex.
fn uuid_ok(s: &str) -> bool {
    // ASCII only, checked BEFORE any slicing: the length is in bytes, so a multibyte character could make a group
    // boundary fall inside it and the slice below would panic instead of refusing.
    if s.len() != 36 || !s.is_ascii() {
        return false;
    }
    let mut at = 0usize;
    for (i, len) in [8usize, 4, 4, 4, 12].iter().enumerate() {
        if !lower_hex(&s[at..at + len]) {
            return false;
        }
        at += len;
        if i < 4 {
            if s.as_bytes().get(at) != Some(&b'-') {
                return false;
            }
            at += 1;
        }
    }
    true
}

/// Token segments joined by `/`: refuses a leading or doubled `/`, an empty, `.` or `..` segment, and any character a
/// token forbids (so no `~`, no uppercase, no escapes).
fn relpath_ok(s: &str) -> bool {
    !s.is_empty() && s.split('/').all(token_ok)
}

/// One declared payload field of a kind: its key and its value shape.
#[derive(Debug, Clone, Copy)]
struct FieldDef {
    key: &'static str,
    shape: Shape,
}

/// A declared cross-field honesty rule. `PassMeansManifestEmpty`: on `cleanup_result`, `result=pass` with
/// `manifest_left` above zero is refused — a pass that left entries behind is a lie the loader rejects cheaply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cross {
    None,
    PassMeansManifestEmpty,
}

/// The declared shape of one kind: its exact key set (envelope keys, then payload keys, canonical order), the value
/// shape of every payload key, the only `v` it exists at, and its cross-field rule. THIS TABLE IS THE ONE SOURCE: the
/// reader's accept/refuse logic, the doc's field tables and the schema test all consult it. No kind is described
/// anywhere else, and no literal test value is special-cased in the reader.
struct KindDef {
    /// Keys before the payload. The four base kinds use `KEYS_V2` (the PRE-B envelope, bytes as on master, v 2); the
    /// thirteen P1b kinds share `P1B_ENVELOPE` — the one declaration their envelope lives in.
    envelope: &'static [&'static str],
    /// Payload fields after the envelope, canonical order; empty for the base kinds (their whole shape is the envelope:
    /// the trio plus six plain-token identity keys).
    fields: &'static [FieldDef],
    /// The only schema version this kind exists at; a line naming any other `v` is refused naming `v`.
    v: u64,
    cross: Cross,
}

const BASE_DEF: KindDef = KindDef { envelope: &KEYS_V2, fields: &[], v: SCHEMA_VERSION, cross: Cross::None };

const SESSION_STARTED_DEF: KindDef = KindDef {
    envelope: &P1B_ENVELOPE,
    fields: &[FieldDef { key: "session_id", shape: Shape::Uuid }, FieldDef { key: "source", shape: Shape::OneOf(&["launch", "hook"]) }],
    v: SCHEMA_VERSION,
    cross: Cross::None,
};

const UNMANAGED_SESSION_DEF: KindDef = KindDef {
    envelope: &P1B_ENVELOPE,
    fields: &[
        FieldDef { key: "session_id", shape: Shape::Uuid },
        FieldDef { key: "ticket", shape: Shape::Token },
        FieldDef { key: "reason", shape: Shape::OneOf(&["not_supervisor_launched", "no_launch_record"]) },
    ],
    v: SCHEMA_VERSION,
    cross: Cross::None,
};

const LAUNCH_REFUSED_DEF: KindDef = KindDef {
    envelope: &P1B_ENVELOPE,
    fields: &[
        FieldDef { key: "launch_role", shape: Shape::Token },
        FieldDef { key: "brief_sha256", shape: Shape::Hex64 },
        FieldDef { key: "matched_entry", shape: Shape::Token },
    ],
    v: SCHEMA_VERSION,
    cross: Cross::None,
};

const TIMED_OUT_DEF: KindDef = KindDef {
    envelope: &P1B_ENVELOPE,
    fields: &[
        FieldDef { key: "ticket", shape: Shape::Token },
        FieldDef { key: "repo", shape: Shape::Token },
        FieldDef { key: "cause", shape: Shape::OneOf(&["timeout", "died"]) },
        FieldDef { key: "checkpoint", shape: Shape::Sha },
        FieldDef { key: "recipe", shape: Shape::OneOf(&["commit_push_then_resume"]) },
        FieldDef { key: "handover", shape: Shape::RelPath },
        FieldDef { key: "session_id", shape: Shape::Uuid },
    ],
    v: SCHEMA_VERSION,
    cross: Cross::None,
};

const CHECK_IN_DEF: KindDef = KindDef {
    envelope: &P1B_ENVELOPE,
    fields: &[
        FieldDef { key: "ticket", shape: Shape::Token },
        FieldDef { key: "repo", shape: Shape::Token },
        FieldDef { key: "steps", shape: Shape::Num },
        FieldDef { key: "soft_limit", shape: Shape::Num },
    ],
    v: SCHEMA_VERSION,
    cross: Cross::None,
};

const STEP_LIMIT_STOP_DEF: KindDef = KindDef {
    envelope: &P1B_ENVELOPE,
    fields: &[
        FieldDef { key: "ticket", shape: Shape::Token },
        FieldDef { key: "repo", shape: Shape::Token },
        FieldDef { key: "steps", shape: Shape::Num },
        FieldDef { key: "hard_limit", shape: Shape::Num },
    ],
    v: SCHEMA_VERSION,
    cross: Cross::None,
};

const CLEANUP_RESULT_DEF: KindDef = KindDef {
    envelope: &P1B_ENVELOPE,
    fields: &[
        FieldDef { key: "ticket", shape: Shape::Token },
        FieldDef { key: "repo", shape: Shape::Token },
        FieldDef { key: "result", shape: Shape::OneOf(&["pass", "fail"]) },
        FieldDef { key: "manifest_left", shape: Shape::Num },
    ],
    v: SCHEMA_VERSION,
    cross: Cross::PassMeansManifestEmpty,
};

const QUARANTINED_DEF: KindDef = KindDef {
    envelope: &P1B_ENVELOPE,
    fields: &[
        FieldDef { key: "ticket", shape: Shape::Token },
        FieldDef { key: "repo", shape: Shape::Token },
        FieldDef { key: "from", shape: Shape::RelPath },
        FieldDef { key: "to", shape: Shape::RelPath },
        FieldDef { key: "reason", shape: Shape::OneOf(&["unmanifested", "retention", "orphan"]) },
    ],
    v: SCHEMA_VERSION,
    cross: Cross::None,
};

const HUMAN_ORIGIN_REFUSED_DEF: KindDef = KindDef {
    envelope: &P1B_ENVELOPE,
    fields: &[FieldDef { key: "target", shape: Shape::OneOf(&["config", "permission", "control_registry"]) }, FieldDef { key: "path", shape: Shape::RelPath }],
    v: SCHEMA_VERSION,
    cross: Cross::None,
};

const HUMAN_ORIGIN_ACCEPTED_DEF: KindDef = KindDef {
    envelope: &P1B_ENVELOPE,
    fields: &[FieldDef { key: "target", shape: Shape::OneOf(&["config", "permission", "control_registry"]) }, FieldDef { key: "path", shape: Shape::RelPath }],
    v: SCHEMA_VERSION,
    cross: Cross::None,
};

const QUESTION_CLASS_DEF: KindDef = KindDef {
    envelope: &P1B_ENVELOPE,
    fields: &[
        FieldDef { key: "size", shape: Shape::OneOf(&["S", "M", "L", "unclassified"]) },
        FieldDef { key: "risk", shape: Shape::OneOf(&["low", "high", "unclassified"]) },
        FieldDef { key: "rule_hit", shape: Shape::OneOf(&["status", "advisor", "t2_only", "fail_closed"]) },
    ],
    v: SCHEMA_VERSION,
    cross: Cross::None,
};

const GATE_FAIL_DEF: KindDef = KindDef {
    envelope: &P1B_ENVELOPE,
    fields: &[
        FieldDef { key: "ticket", shape: Shape::Token },
        FieldDef { key: "repo", shape: Shape::Token },
        FieldDef { key: "gate_id", shape: Shape::Token },
        FieldDef { key: "failure_class", shape: Shape::Token },
        FieldDef { key: "head_sha", shape: Shape::Sha },
        FieldDef { key: "result", shape: Shape::OneOf(&["fail"]) },
    ],
    v: SCHEMA_VERSION,
    cross: Cross::None,
};

const SPOT_CHECK_DRAW_DEF: KindDef = KindDef {
    envelope: &P1B_ENVELOPE,
    fields: &[
        FieldDef { key: "ticket", shape: Shape::Token },
        FieldDef { key: "repo", shape: Shape::Token },
        FieldDef { key: "size", shape: Shape::OneOf(&["S", "M"]) },
        FieldDef { key: "risk", shape: Shape::OneOf(&["low"]) },
        FieldDef { key: "seed", shape: Shape::Hex64 },
        FieldDef { key: "draw", shape: Shape::Num },
        FieldDef { key: "sampled", shape: Shape::OneOf(&["yes", "no"]) },
    ],
    v: SCHEMA_VERSION,
    cross: Cross::None,
};

impl KindDef {
    /// The full key set in canonical order: envelope keys, then payload keys.
    fn key_list(&self) -> Vec<&'static str> {
        self.envelope.iter().copied().chain(self.fields.iter().map(|f| f.key)).collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Escalation,
    ReplanRequired,
    BudgetExceeded,
    RunIssued,
    SessionStarted,
    UnmanagedSession,
    LaunchRefused,
    TimedOut,
    CheckIn,
    StepLimitStop,
    CleanupResult,
    Quarantined,
    HumanOriginRefused,
    HumanOriginAccepted,
    QuestionClass,
    GateFail,
    SpotCheckDraw,
}

impl Kind {
    pub const ALL: [Kind; 17] = [
        Kind::Escalation,
        Kind::ReplanRequired,
        Kind::BudgetExceeded,
        Kind::RunIssued,
        Kind::SessionStarted,
        Kind::UnmanagedSession,
        Kind::LaunchRefused,
        Kind::TimedOut,
        Kind::CheckIn,
        Kind::StepLimitStop,
        Kind::CleanupResult,
        Kind::Quarantined,
        Kind::HumanOriginRefused,
        Kind::HumanOriginAccepted,
        Kind::QuestionClass,
        Kind::GateFail,
        Kind::SpotCheckDraw,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            Kind::Escalation => "escalation",
            Kind::ReplanRequired => "replan_required",
            Kind::BudgetExceeded => "budget_exceeded",
            Kind::RunIssued => "run_issued",
            Kind::SessionStarted => "session_started",
            Kind::UnmanagedSession => "unmanaged_session",
            Kind::LaunchRefused => "launch_refused",
            Kind::TimedOut => "timed_out",
            Kind::CheckIn => "check_in",
            Kind::StepLimitStop => "step_limit_stop",
            Kind::CleanupResult => "cleanup_result",
            Kind::Quarantined => "quarantined",
            Kind::HumanOriginRefused => "human_origin_refused",
            Kind::HumanOriginAccepted => "human_origin_accepted",
            Kind::QuestionClass => "question_class",
            Kind::GateFail => "gate_fail",
            Kind::SpotCheckDraw => "spot_check_draw",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        Kind::ALL.iter().copied().find(|k| k.as_str() == s)
    }

    /// The table entry that declares this kind: its key set, value shapes and `v` (exposed as `keys()`/`version()`).
    fn def(&self) -> &'static KindDef {
        match self {
            Kind::Escalation | Kind::ReplanRequired | Kind::BudgetExceeded | Kind::RunIssued => &BASE_DEF,
            Kind::SessionStarted => &SESSION_STARTED_DEF,
            Kind::UnmanagedSession => &UNMANAGED_SESSION_DEF,
            Kind::LaunchRefused => &LAUNCH_REFUSED_DEF,
            Kind::TimedOut => &TIMED_OUT_DEF,
            Kind::CheckIn => &CHECK_IN_DEF,
            Kind::StepLimitStop => &STEP_LIMIT_STOP_DEF,
            Kind::CleanupResult => &CLEANUP_RESULT_DEF,
            Kind::Quarantined => &QUARANTINED_DEF,
            Kind::HumanOriginRefused => &HUMAN_ORIGIN_REFUSED_DEF,
            Kind::HumanOriginAccepted => &HUMAN_ORIGIN_ACCEPTED_DEF,
            Kind::QuestionClass => &QUESTION_CLASS_DEF,
            Kind::GateFail => &GATE_FAIL_DEF,
            Kind::SpotCheckDraw => &SPOT_CHECK_DRAW_DEF,
        }
    }

    /// The exact key set of this kind at its declared version, in canonical order. Built from the table, so an
    /// envelope change is one edit in one declaration, never one per kind.
    pub fn keys(&self) -> Vec<&'static str> {
        self.def().key_list()
    }

    /// The only schema version this kind exists at (the version table's row for this kind).
    pub fn version(&self) -> u64 {
        self.def().v
    }

    /// The four base kinds (the PRE-B v2 shape, bytes as on master): the only kinds writable through the base `Event`
    /// struct. The thirteen P1b kinds carry a payload and are written through `Record`.
    pub fn is_base(&self) -> bool {
        matches!(self, Kind::Escalation | Kind::ReplanRequired | Kind::BudgetExceeded | Kind::RunIssued)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub kind: Kind,
    /// Caller-supplied milliseconds since the epoch.
    pub ts_ms: u64,
    /// The run identity this event belongs to; never guessed, never defaulted.
    pub run_id: String,
    pub ticket: String,
    pub repo: String,
    pub reason: String,
    /// The role and the model of the run that writes the event; never defaulted.
    pub role: String,
    pub model: String,
}

/// An id or reason token: lowercase letters, digits, `-`, `_`, `.`; never empty, never `.` or `..`.
pub fn token_ok(s: &str) -> bool {
    !s.is_empty() && s != "." && s != ".." && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.'))
}

impl Event {
    pub fn validate(&self) -> Result<(), String> {
        // The base `Event` struct expresses only the four base kinds (the PRE-B v2 shape). A P1b kind is refused here,
        // before any value is looked at, so the old CLI shape can never write one (its payload has no flags there).
        if !self.kind.is_base() {
            return Err(format!("kind {} is a P1b kind: the base event shape cannot express its payload (write it through the record writer)", self.kind.as_str()));
        }
        for (name, v) in [
            ("run_id", &self.run_id),
            ("ticket", &self.ticket),
            ("repo", &self.repo),
            ("reason", &self.reason),
            ("role", &self.role),
            ("model", &self.model),
        ] {
            if !token_ok(v) {
                return Err(format!("{name} must be a plain token (lowercase letters, digits, '-', '_', '.'; not empty, not '.' or '..')"));
            }
        }
        Ok(())
    }

    /// Canonical line including the trailing newline. Refuses an invalid event and a line over the cap.
    pub fn encode(&self) -> Result<String, AppendError> {
        self.validate().map_err(AppendError::Invalid)?;
        // Every string field is a validated token, so none needs escaping.
        let line = format!(
            "{{\"v\":{},\"kind\":\"{}\",\"ts_ms\":{},\"run_id\":\"{}\",\"ticket\":\"{}\",\"repo\":\"{}\",\"reason\":\"{}\",\"role\":\"{}\",\"model\":\"{}\"}}\n",
            SCHEMA_VERSION,
            self.kind.as_str(),
            self.ts_ms,
            self.run_id,
            self.ticket,
            self.repo,
            self.reason,
            self.role,
            self.model
        );
        if line.len() > LINE_CAP {
            return Err(AppendError::TooLong(line.len()));
        }
        Ok(line)
    }
}

// ---------------------------------------------------------------- the read record (every kind)

/// One payload value: a shape-validated string, or an unsigned integer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Field {
    Str(String),
    Num(u64),
}

/// One read line of ANY kind. The eight base fields keep today's names and types (the four base kinds fill them from
/// their envelope); a P1b kind leaves them empty and carries its values in `payload`, looked up by key. `identity`
/// holds the envelope keys beyond `v`/`kind`/`ts_ms` (today: the base kinds' run identity), in canonical order; the
/// six base string fields are mirrors of it, filled by the reader for the existing callers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub kind: Kind,
    pub ts_ms: u64,
    pub run_id: String,
    pub ticket: String,
    pub repo: String,
    pub reason: String,
    pub role: String,
    pub model: String,
    pub identity: Vec<(&'static str, Field)>,
    /// The per-kind payload after the envelope, in the kind's canonical key order.
    pub payload: Vec<(&'static str, Field)>,
}

type DeclaredPairs = Vec<(&'static str, Field)>;

impl Record {
    /// The payload (or identity) value of one key.
    pub fn field(&self, key: &str) -> Option<&Field> {
        self.identity.iter().chain(self.payload.iter()).find(|(k, _)| *k == key).map(|(_, v)| v)
    }

    /// Fill the six base string fields from `identity` (they are its mirror for the existing callers).
    fn mirror_identity(&mut self) {
        let set = |name: &'static str, slot: &mut String| {
            if let Some(Field::Str(s)) = self.identity.iter().find(|(k, _)| *k == name).map(|(_, v)| v) {
                *slot = s.clone();
            }
        };
        set("run_id", &mut self.run_id);
        set("ticket", &mut self.ticket);
        set("repo", &mut self.repo);
        set("reason", &mut self.reason);
        set("role", &mut self.role);
        set("model", &mut self.model);
    }

    /// Check the cross-field rules this kind's table entry declares.
    fn check_cross(kind: Kind, get: impl Fn(&str) -> Option<Field>) -> Result<(), String> {
        if kind.def().cross == Cross::PassMeansManifestEmpty {
            let pass = matches!(get("result"), Some(Field::Str(s)) if s == "pass");
            let left = matches!(get("manifest_left"), Some(Field::Num(n)) if n > 0);
            if pass && left {
                return Err("manifest_left must be 0 when result is pass (a pass that left manifest entries behind is refused)".to_string());
            }
        }
        Ok(())
    }

    /// Sort caller-given key/value pairs into `identity` and `payload` against the kind's table entry: the exact key
    /// set (every declared key beyond the trio present, no key the kind does not declare, none twice), the declared
    /// value shape of every field, and the cross rules. Both vectors are stored in the kind's DECLARED key order
    /// regardless of the order the pairs arrived in, so the written bytes never depend on the caller's order. Every
    /// error names the offending key. This is the single accept/refuse path: `build` (the writer's door) and
    /// `validate` (the re-check before encode) both come here.
    fn assemble(kind: Kind, pairs: &[(&str, Field)]) -> Result<(DeclaredPairs, DeclaredPairs), String> {
        let def = kind.def();
        let trio = ["v", "kind", "ts_ms"];
        let mut identity: Vec<(&'static str, Field)> = Vec::new();
        let mut payload: Vec<(&'static str, Field)> = Vec::new();
        for (k, v) in pairs {
            if trio.contains(k) {
                return Err(format!("{k} is written by the kind itself, not a caller value"));
            }
            let declared = def.fields.iter().find(|f| f.key == *k);
            let slot = def.envelope.iter().find(|e| **e == *k);
            if declared.is_none() && slot.is_none() {
                return Err(format!("unexpected key {k:?}"));
            }
            if identity.iter().chain(payload.iter()).any(|(known, _)| known == k) {
                return Err(format!("duplicate key {k:?}"));
            }
            match declared {
                Some(f) => {
                    let value = match (&v, f.shape) {
                        (Field::Str(s), shape) => {
                            shape.check_str(f.key, s)?;
                            v.clone()
                        }
                        (Field::Num(n), Shape::Num) => Field::Num(*n),
                        (Field::Num(_), _) => return Err(format!("{} has the wrong type (an unsigned integer where a string shape is declared)", f.key)),
                    };
                    payload.push((f.key, value));
                }
                None => {
                    // An envelope key beyond the trio (today: the base kinds' run identity): a plain token.
                    match v {
                        Field::Str(t) => {
                            Shape::Token.check_str(k, t)?;
                            identity.push((def.envelope.iter().find(|e| **e == *k).copied().unwrap(), Field::Str(t.clone())));
                        }
                        Field::Num(_) => return Err(format!("{k} has the wrong type (an unsigned integer where a plain token is declared)")),
                    }
                }
            }
        }
        for k in def.key_list() {
            if trio.contains(&k) {
                continue;
            }
            if !identity.iter().chain(payload.iter()).any(|(known, _)| *known == k) {
                return Err(format!("{k} missing"));
            }
        }
        // The kind's DECLARED order, whatever order the caller passed pairs in: the stored (and written) bytes
        // never depend on the caller's order. Keys are unique here (a duplicate was refused above), so each sort
        // key is unique and the order is total. This also makes `validate`'s order check real: it re-assembles a
        // record's own pairs and compares against the declared order this produces.
        identity.sort_by_key(|(k, _)| def.envelope.iter().position(|e| *e == *k).unwrap());
        payload.sort_by_key(|(k, _)| def.fields.iter().position(|f| f.key == *k).unwrap());
        let get = |name: &str| pairs.iter().find(|(k, _)| *k == name).map(|(_, v)| v.clone());
        Self::check_cross(kind, get)?;
        Ok((identity, payload))
    }

    /// Build a record of `kind` at `ts_ms` from key/value pairs (every declared key beyond `v`/`kind`/`ts_ms`, exact
    /// set, declared shapes). The library writer's door for the P1b kinds; later P1b tickets build their records here.
    pub fn build(kind: Kind, ts_ms: u64, pairs: &[(&str, Field)]) -> Result<Record, String> {
        let (identity, payload) = Self::assemble(kind, pairs)?;
        let mut rec = Record {
            kind,
            ts_ms,
            run_id: String::new(),
            ticket: String::new(),
            repo: String::new(),
            reason: String::new(),
            role: String::new(),
            model: String::new(),
            identity,
            payload,
        };
        rec.mirror_identity();
        Ok(rec)
    }

    /// Re-check this record against its kind's table entry (the same path `build` enforces), so a hand-mutated record
    /// is refused at encode, never written. `assemble` returns the kind's DECLARED key order, so a record held out of
    /// that order (hand-mutated after building) fails the comparison below.
    pub fn validate(&self) -> Result<(), String> {
        let pairs: Vec<(&str, Field)> = self.identity.iter().chain(self.payload.iter()).map(|(k, v)| (*k, v.clone())).collect();
        let (identity, payload) = Self::assemble(self.kind, &pairs)?;
        if identity != self.identity || payload != self.payload {
            return Err("the key order does not follow the kind's declared canonical order".to_string());
        }
        Ok(())
    }

    /// Canonical line including the trailing newline: envelope keys then payload keys, in the kind's declared order.
    /// Refuses an invalid record and a line over the cap.
    pub fn encode(&self) -> Result<String, AppendError> {
        self.validate().map_err(AppendError::Invalid)?;
        let mut line = format!("{{\"v\":{},\"kind\":\"{}\",\"ts_ms\":{}", self.kind.version(), self.kind.as_str(), self.ts_ms);
        for (k, v) in self.identity.iter().chain(self.payload.iter()) {
            match v {
                Field::Str(t) => line.push_str(&format!(",\"{k}\":\"{t}\"")),
                Field::Num(n) => line.push_str(&format!(",\"{k}\":{n}")),
            }
        }
        line.push_str("}\n");
        if line.len() > LINE_CAP {
            return Err(AppendError::TooLong(line.len()));
        }
        Ok(line)
    }

    /// Strict decode of one line WITHOUT its newline: `v` first (any other value is refused naming `v`), then a known
    /// kind, then the kind's exact declared key set (an extra key, a missing key or a duplicate is refused naming the
    /// key), the declared value shape of every field, and the cross rules. Never guesses, never repairs.
    pub fn decode(line: &str) -> Result<Record, String> {
        if line.len() + 1 > LINE_CAP {
            return Err(format!("line exceeds the {LINE_CAP}-byte cap"));
        }
        let mut p = P { b: line.as_bytes(), i: 0 };
        let pairs = p.object()?;
        p.ws();
        if p.i != p.b.len() {
            return Err("trailing bytes".to_string());
        }
        let get = |k: &str| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v);
        match get("v") {
            None => return Err("v missing".to_string()),
            Some(Val::Num(n)) if *n == SCHEMA_VERSION => {}
            Some(Val::Num(n)) => return Err(format!("unsupported v {n}")),
            Some(_) => return Err("v has the wrong type".to_string()),
        }
        let kind = match get("kind") {
            None => return Err("kind missing".to_string()),
            Some(Val::Str(s)) => Kind::parse(s).ok_or_else(|| format!("unknown kind {s:?}"))?,
            Some(_) => return Err("kind has the wrong type".to_string()),
        };
        let def = kind.def();
        let keys = def.key_list();
        for (k, _) in &pairs {
            if !keys.contains(&k.as_str()) {
                return Err(format!("unexpected key {k:?}"));
            }
        }
        for k in &keys {
            if get(k).is_none() {
                return Err(format!("{k} missing"));
            }
        }
        let ts_ms = match get("ts_ms") {
            Some(Val::Num(n)) => *n,
            _ => return Err("ts_ms has the wrong type".to_string()),
        };
        let trio = ["v", "kind", "ts_ms"];
        let mut identity: Vec<(&'static str, Field)> = Vec::new();
        let mut payload: Vec<(&'static str, Field)> = Vec::new();
        for k in &keys {
            if trio.contains(k) {
                continue;
            }
            let v = get(k).unwrap();
            match def.fields.iter().find(|f| f.key == *k) {
                Some(f) => {
                    let value = match v {
                        Val::Str(t) => {
                            f.shape.check_str(f.key, t)?;
                            Field::Str(t.clone())
                        }
                        Val::Num(n) if f.shape == Shape::Num => Field::Num(*n),
                        _ => return Err(format!("{} has the wrong type", f.key)),
                    };
                    payload.push((f.key, value));
                }
                None => {
                    // An envelope key beyond the trio (today: the base kinds' run identity): a plain token.
                    let t = match v {
                        Val::Str(t) => t.clone(),
                        _ => return Err(format!("{k} has the wrong type")),
                    };
                    Shape::Token.check_str(k, &t)?;
                    identity.push((*k, Field::Str(t)));
                }
            }
        }
        let getf = |name: &str| {
            identity
                .iter()
                .chain(payload.iter())
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.clone())
        };
        Self::check_cross(kind, getf)?;
        let mut rec = Record {
            kind,
            ts_ms,
            run_id: String::new(),
            ticket: String::new(),
            repo: String::new(),
            reason: String::new(),
            role: String::new(),
            model: String::new(),
            identity,
            payload,
        };
        rec.mirror_identity();
        Ok(rec)
    }
}

enum Val {
    Str(String),
    Num(u64),
}

struct P<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> P<'a> {
    fn ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\r') {
            self.i += 1;
        }
    }

    fn eat(&mut self, c: u8) -> Result<(), String> {
        self.ws();
        if self.b.get(self.i) == Some(&c) {
            self.i += 1;
            Ok(())
        } else {
            Err(format!("expected '{}'", c as char))
        }
    }

    /// A string with no escapes: a validated token never needs one, so a backslash is refused outright.
    fn string(&mut self) -> Result<String, String> {
        self.eat(b'"')?;
        let st = self.i;
        loop {
            let c = *self.b.get(self.i).ok_or("unterminated string")?;
            match c {
                b'"' => break,
                b'\\' => return Err("escape sequences are not allowed".to_string()),
                c if c < 0x20 => return Err("raw control byte in string".to_string()),
                _ => self.i += 1,
            }
        }
        let s = std::str::from_utf8(&self.b[st..self.i]).map_err(|_| "invalid utf-8".to_string())?.to_string();
        self.i += 1;
        Ok(s)
    }

    fn value(&mut self) -> Result<Val, String> {
        self.ws();
        match self.b.get(self.i) {
            Some(b'"') => Ok(Val::Str(self.string()?)),
            Some(c) if c.is_ascii_digit() => {
                let st = self.i;
                while self.i < self.b.len() && self.b[self.i].is_ascii_digit() {
                    self.i += 1;
                }
                let t = std::str::from_utf8(&self.b[st..self.i]).map_err(|_| "bad number".to_string())?;
                if t.len() > 1 && t.starts_with('0') {
                    return Err("leading zero".to_string());
                }
                Ok(Val::Num(t.parse::<u64>().map_err(|_| "number out of range".to_string())?))
            }
            _ => Err("unexpected value".to_string()),
        }
    }

    /// A flat object of string and unsigned-integer values; a duplicate key is refused here.
    fn object(&mut self) -> Result<Vec<(String, Val)>, String> {
        self.eat(b'{')?;
        let mut out: Vec<(String, Val)> = Vec::new();
        loop {
            let k = self.string()?;
            self.eat(b':')?;
            let v = self.value()?;
            if out.iter().any(|(n, _)| *n == k) {
                return Err("duplicate key".to_string());
            }
            out.push((k, v));
            self.ws();
            match self.b.get(self.i) {
                Some(b',') => self.i += 1,
                Some(b'}') => {
                    self.i += 1;
                    return Ok(out);
                }
                _ => return Err("expected ',' or '}'".to_string()),
            }
        }
    }
}

// ---------------------------------------------------------------- reader

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TornTail {
    /// 1-based line number the fragment would have had.
    pub line: usize,
    pub bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineError {
    /// 1-based.
    pub line: usize,
    pub msg: String,
}

/// What a read found. `events` are the intact events before any corruption; a corrupt line stops the read (nothing after it is
/// returned), so a caller can print `events` and still exit non-zero.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogRead {
    pub events: Vec<Record>,
    pub torn_tail: Option<TornTail>,
    pub corrupt: Option<LineError>,
}

impl LogRead {
    pub fn is_clean(&self) -> bool {
        self.torn_tail.is_none() && self.corrupt.is_none()
    }
}

/// Parse log bytes. A final fragment with no newline is torn and never parsed, even when it is valid JSON.
pub fn parse_log(bytes: &[u8]) -> LogRead {
    let mut out = LogRead { events: Vec::new(), torn_tail: None, corrupt: None };
    let mut start = 0usize;
    let mut line_no = 0usize;
    while let Some(off) = bytes[start..].iter().position(|b| *b == b'\n') {
        line_no += 1;
        let raw = &bytes[start..start + off];
        start += off + 1;
        let parsed = match std::str::from_utf8(raw) {
            Ok(s) => Record::decode(s),
            Err(_) => Err("invalid utf-8".to_string()),
        };
        match parsed {
            Ok(ev) => out.events.push(ev),
            Err(msg) => {
                out.corrupt = Some(LineError { line: line_no, msg });
                return out;
            }
        }
    }
    if start < bytes.len() {
        out.torn_tail = Some(TornTail { line: line_no + 1, bytes: bytes.len() - start });
    }
    out
}

/// Read a log file. A missing or unreadable file is an `Err` (fail closed), not an empty log. The read is
/// checked and bounded BEFORE any byte is buffered: a symbolic link and anything but a regular file (a FIFO
/// would block the open forever, a directory or device would misread) are refused on the path's own
/// metadata, the opened handle is proven to be that same regular file, and at most `LOG_READ_CAP` bytes are
/// read — one byte over refuses the whole read, so a giant or endlessly growing log can never eat the
/// process's memory. A log within the cap behaves exactly as before.
pub fn read_log(path: &Path) -> Result<LogRead, String> {
    read_log_with_cap(path, LOG_READ_CAP)
}

/// The checked, bounded read behind `read_log`, with the cap as a parameter so the unit tests prove the
/// boundary with a tiny cap instead of a 64 MiB file. The cap is the largest ACCEPTED length: exactly `cap`
/// bytes is read and parsed, `cap + 1` is refused. The refusal messages are fixed strings — never a path,
/// never a byte of the log; only the cap value itself is printed.
fn read_log_with_cap(path: &Path, cap: u64) -> Result<LogRead, String> {
    let io = |e: std::io::Error| format!("cannot read log: {}", e.kind());
    // Pre-open check on the path's OWN metadata (lstat: the final component is not followed), so a symlink
    // or a non-regular file is refused WITHOUT opening — a FIFO can never block the read.
    let path_md = fs::symlink_metadata(path).map_err(io)?;
    if path_md.file_type().is_symlink() {
        return Err("log refused: the path is a symbolic link".to_string());
    }
    if !path_md.file_type().is_file() {
        return Err("log refused: not a regular file".to_string());
    }
    let mut f = fs::File::open(path).map_err(io)?;
    // Post-open re-bind: the handle must itself be a regular file and the very file the lstat saw (a swap
    // between the check and the open is refused — the same promise as `verify_opened_handle` on the writer).
    let handle_md = f.metadata().map_err(io)?;
    if !handle_md.is_file() {
        return Err("log refused: not a regular file".to_string());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (handle_md.dev(), handle_md.ino()) != (path_md.dev(), path_md.ino()) {
            return Err("log refused: the file changed between check and open".to_string());
        }
    }
    // Bounded read: `take(cap + 1)` then refuse when more than `cap` arrived, so memory stays capped even
    // when the file grows while it is being read.
    let mut bytes = Vec::new();
    (&mut f).take(cap + 1).read_to_end(&mut bytes).map_err(io)?;
    if bytes.len() as u64 > cap {
        return Err(format!("log refused: over the {}-byte read cap; nothing was read as events", cap));
    }
    Ok(parse_log(&bytes))
}

// ---------------------------------------------------------------- writer

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppendError {
    Invalid(String),
    TooLong(usize),
    TornTail,
    /// The append is refused because it would take the log past `LOG_READ_CAP` (the value carried here),
    /// the same cap the reader enforces; nothing was written.
    OverCap(u64),
    Path(String),
    Io(String),
}

impl fmt::Display for AppendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AppendError::Invalid(m) => write!(f, "event refused: {m}"),
            AppendError::TooLong(n) => write!(f, "event refused: line is {n} bytes, over the {LINE_CAP}-byte cap"),
            AppendError::TornTail => write!(f, "log refused: torn tail (the last line has no newline); nothing was appended"),
            AppendError::OverCap(cap) => write!(f, "log refused: the append would take the log over the {cap}-byte read cap; nothing was appended"),
            AppendError::Path(m) => write!(f, "log path refused: {m}"),
            AppendError::Io(m) => write!(f, "log write failed: {m}"),
        }
    }
}

impl std::error::Error for AppendError {}

#[cfg(test)]
thread_local! {
    static SYNC_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn sync(f: &File) -> std::io::Result<()> {
    #[cfg(test)]
    {
        if CUT_SEAM.with(|s| std::mem::take(&mut s.borrow_mut().fail_sync)) {
            return Err(std::io::Error::other("sync failed (test seam)"));
        }
        SYNC_CALLS.with(|c| c.set(c.get() + 1));
    }
    f.sync_all()
}

/// Resolve `log` and refuse a directory or anything that resolves outside `root` (a symlink out). The file may not exist yet:
/// then its parent must resolve inside `root`. A dangling symlink is refused.
pub fn check_log_path(root: &Path, log: &Path) -> Result<PathBuf, AppendError> {
    let bad = |m: &str| AppendError::Path(m.to_string());
    let root = root.canonicalize().map_err(|_| bad("root is not readable"))?;
    let resolved = match fs::symlink_metadata(log) {
        Ok(_) => log.canonicalize().map_err(|_| bad("path does not resolve"))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let name = log.file_name().ok_or_else(|| bad("path has no file name"))?;
            let parent = match log.parent() {
                Some(p) if !p.as_os_str().is_empty() => p,
                _ => Path::new("."),
            };
            parent.canonicalize().map_err(|_| bad("parent folder does not resolve"))?.join(name)
        }
        Err(_) => return Err(bad("path is not readable")),
    };
    if !resolved.starts_with(&root) {
        return Err(bad("path resolves outside the root"));
    }
    if resolved.is_dir() {
        return Err(bad("path is a directory"));
    }
    Ok(resolved)
}

/// Append one event: validate and encode (cap), check the path, open in append mode (create if absent), refuse a torn tail,
/// refuse when the append would take the log past `LOG_READ_CAP` (the whole payload counts, nothing is written on refusal),
/// issue exactly ONE write of the whole line, then `sync_all`. Success means the line is on disk. The torn-tail check looks only
/// at the last byte; it does not validate the rest of the log.
pub fn append(root: &Path, log: &Path, ev: &Event) -> Result<(), AppendError> {
    append_impl(root, log, ev, true, LOG_READ_CAP)
}

/// `append` under a caller-chosen cap: the exact boundary is proven in unit tests with a tiny cap the same way
/// `read_log_with_cap` proves the reader's. Every production entry point passes `LOG_READ_CAP`.
fn append_impl(root: &Path, log: &Path, ev: &Event, do_sync: bool, cap: u64) -> Result<(), AppendError> {
    let line = ev.encode()?;
    let mut f = open_locked(root, log, true)?;
    write_locked(&mut f, line.as_bytes(), do_sync, cap)
}

/// Append one record of ANY kind (the writer the P1b kinds are written through; later tickets call it, this ticket's
/// code does not). Same file protocol as `append`: validate and encode first (a refused record never touches the
/// file), path check, lock, torn-tail check, the `LOG_READ_CAP` write check, ONE write of the whole line, then
/// `sync_all`.
pub fn append_record(root: &Path, log: &Path, rec: &Record) -> Result<(), AppendError> {
    append_record_impl(root, log, rec, LOG_READ_CAP)
}

/// `append_record` under a caller-chosen cap (unit tests only; production always passes `LOG_READ_CAP`).
fn append_record_impl(root: &Path, log: &Path, rec: &Record, cap: u64) -> Result<(), AppendError> {
    let line = rec.encode()?;
    let mut f = open_locked(root, log, true)?;
    write_locked(&mut f, line.as_bytes(), true, cap)
}

/// Append the record `make` builds unless the settled log already holds a record of `kind` whose `key` field is the string
/// `value`: then nothing is written, `make` does not run, and that first record comes back as `Ok(Some(..))`. `Ok(None)`
/// means the line was appended. The open comes first: path check, open for appending (a missing log is created), lock,
/// torn-tail check. After the open, the lock is held through the read of the settled log, the look-up, `make`, the
/// encode and the write, so two callers racing on one key get one line between them. `make` runs under that lock after
/// the look-up found nothing, so a caller reads what its record needs (a seed) only when the look-up found no earlier
/// record. A `make` that fails is the caller's own error, with the writer's refusals converted into it. A corrupt or
/// torn log is refused and nothing is written. A missing log reads as empty, and the open creates it: a `make` that
/// fails on a new log leaves the empty file.
pub fn append_record_once<E>(
    root: &Path,
    log: &Path,
    kind: Kind,
    key: &str,
    value: &str,
    make: impl FnOnce() -> Result<Record, E>,
) -> Result<Option<Record>, E>
where
    E: From<AppendError>,
{
    let mut f = open_locked(root, log, true)?;
    if let Some(first) = earlier_record(&mut f, kind, key, value)? {
        return Ok(Some(first));
    }
    let line = make()?.encode()?;
    write_locked(&mut f, line.as_bytes(), true, LOG_READ_CAP)?;
    Ok(None)
}

/// Read the settled log through the locked handle and find the first record of `kind` whose `key` field is the string
/// `value`. The read is bounded by `LOG_READ_CAP` like `read_log`; a corrupt or torn log is refused.
fn earlier_record(f: &mut File, kind: Kind, key: &str, value: &str) -> Result<Option<Record>, AppendError> {
    let io = |e: std::io::Error| AppendError::Io(e.kind().to_string());
    let mut bytes = Vec::new();
    (&mut *f).take(LOG_READ_CAP + 1).read_to_end(&mut bytes).map_err(io)?;
    if bytes.len() as u64 > LOG_READ_CAP {
        return Err(AppendError::OverCap(LOG_READ_CAP));
    }
    let read = parse_log(&bytes);
    if let Some(c) = &read.corrupt {
        return Err(AppendError::Invalid(format!("log is corrupt at line {} ({})", c.line, c.msg)));
    }
    if read.torn_tail.is_some() {
        return Err(AppendError::TornTail);
    }
    let earlier = read.events.iter().find(|e| e.kind == kind && matches!(e.field(key), Some(Field::Str(s)) if s == value));
    Ok(earlier.cloned())
}

/// Open the checked path for appending, creating it only when `create`, then re-bind the path check to the OPENED
/// HANDLE (the check resolved the path and the open resolves it a second time; the old window between the two — a
/// final-component symlink swapped in after the check, pointing the open outside the root — is closed here). All
/// three writers go through this seam: `append`/`append_impl` and `append_record` (both create = true) and
/// `append_under_run` (create = inherited.is_none(), so the create branch is exercised by the production caller too).
fn open_checked(path: &Path, create: bool) -> Result<File, AppendError> {
    let io = |e: std::io::Error| AppendError::Io(e.kind().to_string());
    let f = OpenOptions::new().read(true).append(true).create(create).open(path).map_err(io)?;
    verify_opened_handle(&f, path)?;
    Ok(f)
}

/// Prove the opened handle is the very file that passed the path check: fstat the handle (the file the bytes will
/// actually reach) and lstat the checked path (which does not follow the final component), and refuse when they
/// disagree. The check-then-open race on the final component is closed by this re-bind, not by the check alone.
/// Honest limits (std-only, so no O_NOFOLLOW/O_EXCL and no per-component walk):
/// - the create branch may still CREATE an empty file at the symlink's destination before refusing (the open has
///   already happened; only the write is refused);
/// - a parent-directory component swapped to a symlink during the same window can alias for both the open and the
///   lstat (lstat follows parents), so the promise is the final component only;
/// - a concurrent plain RENAME of the log between open and lstat now refuses where the old code appended to the
///   renamed inode — a deliberate tightening;
/// - hard links are indistinguishable (the root is a path boundary, not an inode label).
#[cfg(unix)]
fn verify_opened_handle(f: &File, path: &Path) -> Result<(), AppendError> {
    use std::os::unix::fs::MetadataExt;
    let bad = |m: &str| AppendError::Path(m.to_string());
    let h = f.metadata().map_err(|e| AppendError::Io(e.kind().to_string()))?;
    let p = match fs::symlink_metadata(path) {
        Ok(m) => m,
        // An lstat error (e.g. the file removed between open and verify) is a REFUSAL, never a panic.
        Err(_) => return Err(bad("path changed between check and open")),
    };
    if p.file_type().is_symlink() {
        return Err(bad("path changed to a symlink between check and open"));
    }
    if (h.dev(), h.ino()) != (p.dev(), p.ino()) {
        return Err(bad("opened file is not the checked path"));
    }
    Ok(())
}

/// Open the log for appending under the module's exclusive advisory lock: path check, open through the re-checked
/// seam (creating it only when `create`
/// — an inherited-id check must never conjure an empty log into existence), lock, then the torn-tail check on the last
/// byte. The handle is left readable at position 0, so a caller may read the settled file through the SAME lock before
/// writing — no concurrent writer of this module can be caught mid-append.
fn open_locked(root: &Path, log: &Path, create: bool) -> Result<File, AppendError> {
    let path = check_log_path(root, log)?;
    let io = |e: std::io::Error| AppendError::Io(e.kind().to_string());
    let mut f = open_checked(&path, create)?;
    // Exclusive advisory lock across check + write + sync, so the torn-tail check only ever sees a settled file (another
    // writer of this module is never caught mid-append). Held until `f` drops. It does not bind a writer outside this module.
    f.lock().map_err(|e| AppendError::Io(e.to_string()))?;
    let len = f.metadata().map_err(io)?.len();
    if len > 0 {
        f.seek(SeekFrom::End(-1)).map_err(io)?;
        let mut last = [0u8; 1];
        f.read_exact(&mut last).map_err(io)?;
        if last[0] != b'\n' {
            return Err(AppendError::TornTail);
        }
    }
    f.seek(SeekFrom::Start(0)).map_err(io)?;
    Ok(f)
}

/// Write the already-encoded bytes and (optionally) sync. One `write` of the whole payload. Before the write,
/// under the same exclusive lock the torn-tail check holds, the LOCKED handle's own length plus the payload is
/// checked against `cap` (the writer-side face of the same `LOG_READ_CAP` the reader enforces): an append that
/// would take the log past the cap is refused with nothing written, so this module can never produce a log its
/// own reader refuses. The length is the OPENED handle's (the resolved target's), never an lstat of the given
/// path — a symlinked log is measured at its target.
fn write_locked(f: &mut File, bytes: &[u8], do_sync: bool, cap: u64) -> Result<(), AppendError> {
    let io = |e: std::io::Error| AppendError::Io(e.kind().to_string());
    let len = f.metadata().map_err(io)?.len();
    if len.saturating_add(bytes.len() as u64) > cap {
        return Err(AppendError::OverCap(cap));
    }
    let n = f.write(bytes).map_err(io)?;
    if n != bytes.len() {
        return Err(AppendError::Io("short write".to_string()));
    }
    if do_sync {
        sync(f).map_err(io)?;
    }
    Ok(())
}

// ---------------------------------------------------------------- the torn tail cut (harness recover --apply)

/// What a cut step found under the writer's lock. `cut_log_tail` and `manifest::cut_manifest_tail` answer it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cut {
    /// A raw torn tail was copied to its park file, the copy read back equal, and the tail was cut: the file is clean now.
    Cut,
    /// The file reads clean: nothing was cut and no park file was made.
    Clean,
    /// A complete line does not decode, or the file is over its cap: nothing was cut. Corruption is reported, not repaired.
    Corrupt,
    /// The torn tail decodes as a whole record (its write landed, its newline did not): nothing was cut.
    WholeRecord,
}

/// Why a cut step failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CutError {
    /// The ticket id is not a plain token.
    Invalid(String),
    /// A writer held the lock past the bounded wait.
    Busy,
    /// The manifest holds a fragment and no complete line, so a cut would leave no root line.
    FragmentOnly,
    /// A park file of that name is there: it is not overwritten.
    Taken,
    /// `@recover` or `@recover/<ticket>` is a link or not a folder, or could not be made or opened.
    Park(String),
    /// A failure on the target file or the tail copy; the string holds the cause.
    Copy(String),
    /// The tail was cut, then the file sync failed.
    SyncAfterCut(String),
}

impl fmt::Display for CutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CutError::Invalid(m) | CutError::Park(m) | CutError::Copy(m) => write!(f, "{m}"),
            CutError::Busy => write!(f, "a writer holds the lock"),
            CutError::FragmentOnly => write!(f, "the manifest holds nothing but a fragment"),
            CutError::Taken => write!(f, "a park file of that name is there and is not overwritten"),
            CutError::SyncAfterCut(m) => write!(f, "was cut, but its sync failed ({m})"),
        }
    }
}

impl std::error::Error for CutError {}

/// How long a cut step waits for a writer's exclusive lock, the reader's own limit (`manifest.rs`,
/// `READ_LOCK_WAIT_MS`).
const CUT_LOCK_WAIT_MS: u64 = 10000;

/// Where a cut tail is parked: `<quarantine-dir>/@recover/<ticket>/`. The two folders are made with mode 0700
/// when missing, at the cut that needs them, and kept after that. `@` is outside the ticket token alphabet, so the
/// sweep makes no folder of that name. `quarantine` is an existing real folder: the command checks it.
pub struct TailPark {
    quarantine: PathBuf,
    ticket: String,
    dir: Option<PathBuf>,
}

impl TailPark {
    pub fn new(quarantine: PathBuf, ticket: &str) -> TailPark {
        TailPark { quarantine, ticket: ticket.to_string(), dir: None }
    }

    /// The park folder `<quarantine-dir>/@recover/<ticket>/`, made when missing. A link or a non-folder
    /// at `@recover` or at `@recover/<ticket>` is a refusal.
    pub fn dir(&mut self) -> Result<&Path, CutError> {
        if self.dir.is_none() {
            let made = self.make()?;
            self.dir = Some(made);
        }
        Ok(self.dir.as_deref().unwrap_or_else(|| unreachable!("the park folder was set")))
    }

    /// Make and check the two park folders; the ticket folder's path. A link or a non-folder at
    /// `@recover` or at `@recover/<ticket>` is a refusal.
    fn make(&self) -> Result<PathBuf, CutError> {
        if !token_ok(&self.ticket) {
            return Err(CutError::Invalid("the ticket id must be a plain token (lowercase letters, digits, '-', '_', '.'; not empty, not '.' or '..')".to_string()));
        }
        let at = park_folder(&self.quarantine.join("@recover"), "@recover")?;
        park_folder(&at.join(&self.ticket), "@recover/<ticket>")
    }

    /// The path of a park file: `<park folder>/<what>-<ts_ms>.frag`.
    pub(crate) fn file(&mut self, what: &str, ts_ms: u64) -> Result<PathBuf, CutError> {
        Ok(self.dir()?.join(format!("{what}-{ts_ms}.frag")))
    }
}

/// One park folder: made with mode 0700 when missing, then opened with no link follow. A link or a non-folder
/// is an `Err` naming the place (`what`), no path.
fn park_folder(p: &Path, what: &str) -> Result<PathBuf, CutError> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let bad = |m: String| CutError::Park(format!("{what} {m}"));
    match fs::symlink_metadata(p) {
        Ok(m) if m.file_type().is_symlink() => return Err(bad("is a link".to_string())),
        Ok(m) if !m.is_dir() => return Err(bad("is not a folder".to_string())),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::DirBuilder::new().mode(0o700).create(p).map_err(|e| bad(format!("could not be made ({})", e.kind())))?;
        }
        Err(e) => return Err(bad(format!("cannot be examined ({})", e.kind()))),
    }
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(crate::open_flags::O_DIRECTORY | crate::open_flags::OPEN_NOFOLLOW_NONBLOCK)
        .open(p)
        .map_err(|_| bad("cannot be opened as a folder (a link is refused)".to_string()))?;
    if !f.metadata().map(|m| m.is_dir()).unwrap_or(false) {
        return Err(bad("is not a folder".to_string()));
    }
    Ok(p.to_path_buf())
}

/// Open the file a cut step is to cut: a no-follow stat names a regular file that is no link, the open follows
/// no link and blocks on no fifo, and the handle must be that regular file. `what` names the file in a refusal.
pub(crate) fn open_for_cut(path: &Path, what: &str) -> Result<File, CutError> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let bad = |m: &str| CutError::Copy(format!("{what} {m}"));
    let seen = fs::symlink_metadata(path).map_err(|_| bad("cannot be inspected"))?;
    if seen.file_type().is_symlink() {
        return Err(bad("is a symbolic link"));
    }
    if !seen.is_file() {
        return Err(bad("is not a regular file"));
    }
    #[cfg(test)]
    if let Some(hook) = CUT_SEAM.with(|s| s.borrow_mut().before_open.take()) {
        hook(path);
    }
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(crate::open_flags::OPEN_NOFOLLOW_NONBLOCK)
        .open(path)
        .map_err(|_| bad("cannot be opened for the cut"))?;
    let md = f.metadata().map_err(|_| bad("cannot be inspected through its handle"))?;
    if !md.is_file() || (md.dev(), md.ino()) != (seen.dev(), seen.ino()) {
        return Err(bad("changed between the check and the open"));
    }
    Ok(f)
}

/// Take the exclusive lock a writer of the module takes, retrying `try_lock` on a short sleep until `wait_ms`
/// passes: then `Busy`, nothing written. A lock error other than would-block is a `Copy` refusal at once.
pub(crate) fn lock_for_cut(f: &File, wait_ms: u64) -> Result<(), CutError> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(wait_ms);
    loop {
        match f.try_lock() {
            Ok(()) => {
                #[cfg(test)]
                CUT_LOCK_TAKES.with(|c| c.set(c.get() + 1));
                return Ok(());
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                #[cfg(test)]
                if let Some(hook) = CUT_SEAM.with(|s| s.borrow_mut().on_lock_wait.take()) {
                    hook();
                }
                if std::time::Instant::now() >= deadline {
                    return Err(CutError::Busy);
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(CutError::Copy(format!("its lock cannot be taken ({})", e.kind()))),
        }
    }
}

/// The test hooks of the copy-compare-cut step, so the compare and the held lock can go red (see the `SEAM`
/// of `manifest.rs` and `CUT_SEAM` here). `NoSeam` is the release build's: it changes nothing.
pub(crate) trait CutSeam {
    /// Applied to the bytes read back from the park file, ahead of the compare with the tail.
    fn readback(&self, bytes: Vec<u8>) -> Vec<u8> {
        bytes
    }

    /// Run under the lock, between the compare and the cut.
    fn before_cut(&self, _file: &Path) {}
}

/// The release build's hooks: none.
#[cfg(not(test))]
pub(crate) struct NoSeam;

#[cfg(not(test))]
impl CutSeam for NoSeam {}

/// Copy `tail` to `dest` and prove the copy: an exclusive create at mode 0600 (a file that is there is not
/// overwritten), one write, the file and its folder synced, then `dest` is read again and compared with the
/// tail. The torn file is not touched here. An `Err` names the step that failed.
pub(crate) fn copy_tail(tail: &[u8], dest: &Path, seam: &dyn CutSeam) -> Result<(), CutError> {
    use std::os::unix::fs::OpenOptionsExt;
    let copy = |what: &str, e: std::io::Error| CutError::Copy(format!("the tail could not be copied: {what} ({})", e.kind()));
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(crate::open_flags::OPEN_NOFOLLOW_NONBLOCK)
        .open(dest)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => CutError::Taken,
            _ => copy("the park file cannot be made", e),
        })?;
    f.write_all(tail).map_err(|e| copy("the write failed", e))?;
    sync(&f).map_err(|e| copy("the file sync failed", e))?;
    File::open(dest.parent().unwrap_or(Path::new("."))).map_err(|e| copy("the folder sync failed", e))?.sync_all().map_err(|e| copy("the folder sync failed", e))?;
    let mut back = Vec::new();
    OpenOptions::new()
        .read(true)
        .custom_flags(crate::open_flags::OPEN_NOFOLLOW_NONBLOCK)
        .open(dest)
        .map_err(|e| copy("the park file cannot be read back", e))?
        .read_to_end(&mut back)
        .map_err(|e| copy("the park file cannot be read back", e))?;
    if seam.readback(back) != tail {
        return Err(CutError::Copy("the copy read back different from the tail".to_string()));
    }
    Ok(())
}

#[cfg(test)]
thread_local! {
    /// Test hooks of the torn tail cut, one-shot, thread_local for the reason `manifest.rs` gives its `SEAM`.
    static CUT_SEAM: std::cell::RefCell<CutSeamState> = std::cell::RefCell::new(CutSeamState::default());
}

#[cfg(test)]
thread_local! {
    /// How many times `lock_for_cut` took the lock on this thread. A cut step takes it once and holds it to
    /// the cut; a step that lets it go and takes it again counts two.
    static CUT_LOCK_TAKES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The count of `CUT_LOCK_TAKES`; the unit tests of both cut steps compare it around a cut.
#[cfg(test)]
pub(crate) fn cut_lock_takes() -> usize {
    CUT_LOCK_TAKES.with(|c| c.get())
}

#[cfg(test)]
type BeforeCut = Box<dyn FnOnce(&Path) + Send>;

#[cfg(test)]
type LockWait = Box<dyn FnOnce() + Send>;

/// Arm the one-shot hook `lock_for_cut` runs on `WouldBlock` (for tests in this module and `manifest.rs`).
#[cfg(test)]
pub(crate) fn set_on_lock_wait(f: LockWait) {
    CUT_SEAM.with(|s| s.borrow_mut().on_lock_wait = Some(f));
}

/// Whether the `lock_for_cut` wait hook is still armed (not yet run).
#[cfg(test)]
pub(crate) fn on_lock_wait_pending() -> bool {
    CUT_SEAM.with(|s| s.borrow().on_lock_wait.is_some())
}

#[cfg(test)]
#[derive(Default)]
struct CutSeamState {
    /// Make the read-back of the park file differ from the tail.
    wrong_readback: bool,
    /// Run under the lock, between the compare and the cut.
    before_cut: Option<BeforeCut>,
    /// Run in `open_for_cut` between the no-follow stat and the open.
    before_open: Option<BeforeCut>,
    /// Run in `lock_for_cut` on `WouldBlock`.
    on_lock_wait: Option<LockWait>,
    /// Make the next `sync` fail.
    fail_sync: bool,
}

/// The test build's hooks; see `CUT_SEAM`.
#[cfg(test)]
struct CutHooks;

#[cfg(test)]
impl CutSeam for CutHooks {
    fn readback(&self, mut bytes: Vec<u8>) -> Vec<u8> {
        if CUT_SEAM.with(|s| std::mem::take(&mut s.borrow_mut().wrong_readback)) {
            if let Some(last) = bytes.last_mut() {
                *last ^= 1;
            }
        }
        bytes
    }

    fn before_cut(&self, file: &Path) {
        if let Some(f) = CUT_SEAM.with(|s| std::mem::take(&mut s.borrow_mut().before_cut)) {
            f(file);
        }
    }
}

/// Cut the raw torn tail of the log at `log`: the repair step `harness recover --apply` runs. The tail and
/// its length are not given: the log is read again under the lock. The path goes through `check_log_path`
/// with `root` the log's folder; the file is opened with no link follow (`open_for_cut`) and the exclusive
/// lock a writer of this module takes is taken with a bounded wait (`Busy`: nothing written). Under the lock
/// the log is read and classified again: clean is `Clean`, a complete bad line or a log over the cap is
/// `Corrupt`, a tail that decodes as a whole record is `WholeRecord`; the three cut nothing and make no park
/// file. A raw tail is copied to `<park folder>/log-<ts_ms>.frag` (`copy_tail`), the handle's length is read
/// again and, equal to the length read, the tail is cut (the file shortened in place) and synced.
pub fn cut_log_tail(root: &Path, log: &Path, park: &mut TailPark, ts_ms: u64) -> Result<Cut, CutError> {
    cut_log_tail_wait(root, log, park, ts_ms, CUT_LOCK_WAIT_MS)
}

/// `cut_log_tail` with the lock wait as a parameter: the command passes `CUT_LOCK_WAIT_MS` and unit tests
/// a short one, so no switch exists in a release build.
fn cut_log_tail_wait(root: &Path, log: &Path, park: &mut TailPark, ts_ms: u64, wait_ms: u64) -> Result<Cut, CutError> {
    let io = |what: &str, e: std::io::Error| CutError::Copy(format!("the log {what} ({})", e.kind()));
    let path = check_log_path(root, log).map_err(|e| CutError::Copy(e.to_string()))?;
    let mut f = open_for_cut(&path, "the log file")?;
    lock_for_cut(&f, wait_ms)?;
    let mut bytes = Vec::new();
    (&mut f).take(LOG_READ_CAP + 1).read_to_end(&mut bytes).map_err(|e| io("cannot be read under the lock", e))?;
    if bytes.len() as u64 > LOG_READ_CAP {
        return Ok(Cut::Corrupt);
    }
    let read = parse_log(&bytes);
    if read.corrupt.is_some() {
        return Ok(Cut::Corrupt);
    }
    let Some(t) = read.torn_tail else { return Ok(Cut::Clean) };
    let tail = &bytes[bytes.len() - t.bytes..];
    if std::str::from_utf8(tail).ok().and_then(|s| Record::decode(s).ok()).is_some() {
        return Ok(Cut::WholeRecord);
    }
    let dest = park.file("log", ts_ms)?;
    #[cfg(test)]
    let seam: &dyn CutSeam = &CutHooks;
    #[cfg(not(test))]
    let seam: &dyn CutSeam = &NoSeam;
    copy_tail(tail, &dest, seam)?;
    seam.before_cut(&path);
    if f.metadata().map_err(|e| io("cannot be measured under the lock", e))?.len() != bytes.len() as u64 {
        return Err(CutError::Copy("the log changed length under the lock".to_string()));
    }
    f.set_len((bytes.len() - t.bytes) as u64).map_err(|e| io("could not be cut", e))?;
    sync(&f).map_err(|e| CutError::SyncAfterCut(e.kind().to_string()))?;
    Ok(Cut::Cut)
}

// ---------------------------------------------------------------- run identity (v2)

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// A fresh run id: `run-<ms>-<pid>-<seq>`, a plain token, unique per call. The wall clock is only the first part: the
/// process id separates concurrent invocations and the process-wide sequence separates two issues inside one process
/// inside one millisecond, so two appends back-to-back never share an id.
pub fn new_run_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    format!("run-{}-{}-{}", now_ms(), std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed) + 1)
}

/// Write one event under one run identity (the v2 writer).
///
/// Without `inherited` (the caller had no `HARNESS_RUN_ID`) a fresh id is self-issued: a `run_issued` line is written
/// first, carrying the same `ts_ms`, `ticket`, `repo`, `role` and `model` as the event, then the event itself — two lines
/// in one write, one sync.
///
/// With `inherited` (the value of `HARNESS_RUN_ID`), that exact id is accepted only when this same log already holds a
/// `run_issued` line for it; then exactly ONE line (the event) is appended. The whole operation — open, lock, read the
/// settled log, check the issue, write — happens under the module's exclusive lock, so a concurrent writer can never make
/// the issue check read a half-written line as torn or corrupt. An unissued, malformed or unshowable id is refused and
/// nothing is written — an id from the environment is inherited, never trusted on faith.
///
/// Both lines are encoded (validated, capped) before any byte is written: a refused event leaves no orphaned `run_issued`
/// line. The `LOG_READ_CAP` write check counts the WHOLE payload (both lines of a self-issue, one line of an inherited
/// append): a refusal writes nothing. The event's own `run_id` field is ignored (overwritten by the resolved id).
pub fn append_under_run(root: &Path, log: &Path, ev: &Event, inherited: Option<&str>) -> Result<String, AppendError> {
    append_under_run_impl(root, log, ev, inherited, LOG_READ_CAP)
}

/// `append_under_run` under a caller-chosen cap (unit tests only; production always passes `LOG_READ_CAP`).
fn append_under_run_impl(
    root: &Path,
    log: &Path,
    ev: &Event,
    inherited: Option<&str>,
    cap: u64,
) -> Result<String, AppendError> {
    let bad = |m: String| AppendError::Invalid(m);
    if let Some(id) = inherited {
        if !token_ok(id) {
            return Err(bad(format!(
                "HARNESS_RUN_ID {id:?} must be a plain token (lowercase letters, digits, '-', '_', '.'; not empty, not '.' or '..')"
            )));
        }
    }
    // Self-issue: the id and BOTH lines are settled before the file is touched, so a refused event never creates the log
    // and never leaves an orphaned run_issued line behind.
    let prepared = if inherited.is_none() {
        let run_id = new_run_id();
        let under = Event { run_id: run_id.clone(), ..ev.clone() };
        let under_line = under.encode()?;
        let issue = Event {
            kind: Kind::RunIssued,
            ts_ms: under.ts_ms,
            run_id: run_id.clone(),
            ticket: under.ticket.clone(),
            repo: under.repo.clone(),
            reason: REASON_RUN_ISSUED.to_string(),
            role: under.role.clone(),
            model: under.model.clone(),
        };
        Some((run_id, format!("{}{}", issue.encode()?, under_line)))
    } else {
        None
    };
    // No creation for an inherited id: a log that does not exist cannot show an issue, and the refusal must not
    // conjure an empty log into being.
    let mut f = open_locked(root, log, inherited.is_none()).map_err(|e| match (&e, inherited.is_some()) {
        (AppendError::Io(m), true) => bad(format!("HARNESS_RUN_ID is set, so the log must be readable to show that id was issued: {m}")),
        _ => e,
    })?;
    let io = |e: std::io::Error| AppendError::Io(e.kind().to_string());
    let (run_id, payload) = match prepared {
        Some(done) => done,
        None => {
            let id = inherited.unwrap();
            // Read through the locked handle: the file is settled (no writer of this module is mid-append), so the issue
            // check can never see a phantom torn tail or a fused line from an in-flight write.
            // Read through the locked handle: the file is settled (no writer of this module is mid-append), so the issue
            // check can never see a phantom torn tail or a fused line from an in-flight write. The read is bounded by
            // `LOG_READ_CAP` (take, then refuse one over) — the same cap as `read_log`, so an inherited-id append onto
            // a giant log is refused without buffering it, and nothing is written.
            let mut bytes = Vec::new();
            (&mut f).take(LOG_READ_CAP + 1).read_to_end(&mut bytes).map_err(io)?;
            if bytes.len() as u64 > LOG_READ_CAP {
                return Err(bad(format!("HARNESS_RUN_ID is set, but the log is over the {}-byte read cap", LOG_READ_CAP)));
            }
            let read = parse_log(&bytes);
            if let Some(c) = &read.corrupt {
                return Err(bad(format!("HARNESS_RUN_ID is set, but the log is corrupt at line {} ({})", c.line, c.msg)));
            }
            if let Some(t) = &read.torn_tail {
                return Err(bad(format!("HARNESS_RUN_ID is set, but the log has a torn tail at line {}", t.line)));
            }
            if !read.events.iter().any(|e| e.kind == Kind::RunIssued && e.run_id == id) {
                return Err(bad(format!("HARNESS_RUN_ID {id:?} was not issued in this log; an unissued id is never written under")));
            }
            let under = Event { run_id: id.to_string(), ..ev.clone() };
            (id.to_string(), under.encode()?)
        }
    };
    write_locked(&mut f, payload.as_bytes(), true, cap)?;
    Ok(run_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    /// A scratch folder outside the repo, removed on drop.
    struct Tmp(PathBuf);

    impl Tmp {
        fn new() -> Tmp {
            let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
            let p = std::env::temp_dir().join(format!("events-core-{}-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::SeqCst), nanos));
            fs::create_dir_all(&p).unwrap();
            Tmp(p.canonicalize().unwrap())
        }

        fn log(&self) -> PathBuf {
            self.0.join("events.jsonl")
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn ev(kind: Kind, n: u64) -> Event {
        Event {
            kind,
            ts_ms: n,
            run_id: "run-1".to_string(),
            ticket: "t-1".to_string(),
            repo: "my-repo".to_string(),
            reason: "cap.hit".to_string(),
            role: "executor".to_string(),
            model: "m-1".to_string(),
        }
    }

    /// The read record of a base-kind event (the reader's view of `ev`).
    fn rec(e: &Event) -> Record {
        Record::decode(e.encode().unwrap().trim_end()).unwrap()
    }

    /// The three cap kinds (run_issued has its own tests below); three lines, so a torn tail is always the third.
    fn three(t: &Tmp) -> Vec<u8> {
        for (i, k) in Kind::ALL.iter().take(3).enumerate() {
            append(&t.0, &t.log(), &ev(*k, i as u64 + 1)).unwrap();
        }
        fs::read(t.log()).unwrap()
    }

    // AC1 round trip

    #[test]
    fn ac1_each_kind_round_trips_byte_identical_in_append_order() {
        let t = Tmp::new();
        let bytes = three(&t);
        let r = read_log(&t.log()).unwrap();
        assert!(r.is_clean());
        assert_eq!(r.events.len(), 3);
        let again: String = r.events.iter().map(|e| e.encode().unwrap()).collect();
        assert_eq!(again.as_bytes(), &bytes[..], "re-encoding the read events is byte-identical");
        assert_eq!(r.events.iter().map(|e| e.kind).collect::<Vec<_>>(), Kind::ALL[..3].to_vec());
        assert_eq!(
            ev(Kind::BudgetExceeded, 7).encode().unwrap(),
            "{\"v\":2,\"kind\":\"budget_exceeded\",\"ts_ms\":7,\"run_id\":\"run-1\",\"ticket\":\"t-1\",\"repo\":\"my-repo\",\"reason\":\"cap.hit\",\"role\":\"executor\",\"model\":\"m-1\"}\n"
        );
    }

    #[test]
    fn ac1_planted_a_fifth_kind_is_refused_on_read_and_cannot_be_constructed() {
        assert_eq!(Kind::parse("surprise"), None);
        let l = "{\"v\":2,\"kind\":\"surprise\",\"ts_ms\":1,\"run_id\":\"run-1\",\"ticket\":\"t\",\"repo\":\"r\",\"reason\":\"x\",\"role\":\"executor\",\"model\":\"m-1\"}";
        assert!(Record::decode(l).unwrap_err().contains("unknown kind"));
        // The twin: the same line with a real kind decodes.
        assert!(Record::decode(&l.replace("surprise", "escalation")).is_ok());
    }

    // AC2 torn tail

    #[test]
    fn ac2_torn_tail_is_reported_and_never_read_as_an_event() {
        let t = Tmp::new();
        let bytes = three(&t);
        let third_start = bytes.len() - bytes.iter().rev().skip(1).position(|b| *b == b'\n').unwrap() - 1;
        for cut in [third_start + 1, third_start + 20, bytes.len() - 1] {
            let r = parse_log(&bytes[..cut]);
            assert_eq!(r.events.len(), 2, "cut at {cut}: never 3, never the fragment");
            assert_eq!(r.torn_tail, Some(TornTail { line: 3, bytes: cut - third_start }));
            assert!(r.corrupt.is_none());
            assert!(!r.is_clean());
        }
    }

    #[test]
    fn ac2_planted_a_cut_exactly_at_a_line_boundary_is_clean() {
        let t = Tmp::new();
        let bytes = three(&t);
        let r = parse_log(&bytes);
        assert!(r.is_clean());
        assert_eq!(r.events.len(), 3);
        let two = parse_log(&bytes[..bytes.iter().position(|b| *b == b'\n').unwrap() + 1]);
        assert!(two.is_clean() && two.events.len() == 1);
    }

    #[test]
    fn ac2_planted_a_valid_json_fragment_without_a_newline_is_still_torn() {
        let one = ev(Kind::Escalation, 1).encode().unwrap();
        let no_nl = one.trim_end_matches('\n');
        let r = parse_log(no_nl.as_bytes());
        assert!(r.events.is_empty(), "a complete-looking event with no newline is not an event");
        assert_eq!(r.torn_tail, Some(TornTail { line: 1, bytes: no_nl.len() }));
        // The twin: add the newline and it is one event.
        assert_eq!(parse_log(one.as_bytes()).events.len(), 1);
    }

    #[test]
    fn ac2_a_torn_tail_that_is_not_utf8_is_torn_not_corrupt() {
        let mut b = ev(Kind::Escalation, 1).encode().unwrap().into_bytes();
        b.extend_from_slice(&[0xff, 0xfe, b'{']);
        let r = parse_log(&b);
        assert_eq!(r.events.len(), 1);
        assert!(r.torn_tail.is_some() && r.corrupt.is_none());
    }

    // AC3 no fusion

    #[test]
    fn ac3_append_onto_a_torn_tail_is_refused_and_the_file_is_unchanged() {
        let t = Tmp::new();
        let bytes = three(&t);
        let cut = &bytes[..bytes.len() - 7];
        fs::write(t.log(), cut).unwrap();
        let e = append(&t.0, &t.log(), &ev(Kind::Escalation, 9)).unwrap_err();
        assert_eq!(e, AppendError::TornTail);
        assert!(e.to_string().contains("torn tail"));
        assert_eq!(fs::read(t.log()).unwrap(), cut, "bytes unchanged");
        // The twin: the same log with its newline restored accepts the append.
        fs::write(t.log(), &bytes).unwrap();
        append(&t.0, &t.log(), &ev(Kind::Escalation, 9)).unwrap();
        assert_eq!(read_log(&t.log()).unwrap().events.len(), 4);
    }

    #[test]
    fn ac3_a_file_holding_only_a_fragment_is_a_torn_tail_too() {
        let t = Tmp::new();
        fs::write(t.log(), b"{\"v\":1").unwrap();
        assert_eq!(append(&t.0, &t.log(), &ev(Kind::Escalation, 1)).unwrap_err(), AppendError::TornTail);
        assert_eq!(fs::read(t.log()).unwrap(), b"{\"v\":1");
    }

    // harness recover --apply: the cut of a raw torn tail

    /// A park whose quarantine folder exists.
    fn park(t: &Tmp) -> TailPark {
        fs::create_dir_all(t.0.join("q")).unwrap();
        TailPark::new(t.0.join("q"), "t-1")
    }

    /// The log with its three lines and a 9-byte raw tail appended by hand; the bytes ahead of the tail.
    fn torn(t: &Tmp) -> Vec<u8> {
        let ahead = three(t);
        let mut f = OpenOptions::new().append(true).open(t.log()).unwrap();
        f.write_all(b"{\"v\":2,\"k").unwrap();
        ahead
    }

    const RAW: &[u8] = b"{\"v\":2,\"k";

    #[test]
    fn cut_log_tail_parks_the_raw_tail_then_cuts_it() {
        let t = Tmp::new();
        let ahead = torn(&t);
        let mut p = park(&t);
        assert_eq!(cut_log_tail(&t.0, &t.log(), &mut p, 1000).unwrap(), Cut::Cut);
        let frag = t.0.join("q").join("@recover").join("t-1").join("log-1000.frag");
        assert_eq!(fs::read(&frag).unwrap(), RAW, "the park file holds the tail");
        assert_eq!(fs::metadata(&frag).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::read(t.log()).unwrap(), ahead, "the log is its bytes ahead of the tail");
        assert!(read_log(&t.log()).unwrap().is_clean());
        append(&t.0, &t.log(), &ev(Kind::Escalation, 9)).unwrap();
        assert_eq!(read_log(&t.log()).unwrap().events.len(), 4, "the writer appends again");
    }

    /// (a) The read-back of the park file differs from the tail: nothing is cut, the refusal is the one the
    /// command maps to exit 2.
    #[test]
    fn cut_refuses_wrong_readback() {
        let t = Tmp::new();
        torn(&t);
        let planted = fs::read(t.log()).unwrap();
        let mut p = park(&t);
        CUT_SEAM.with(|s| s.borrow_mut().wrong_readback = true);
        let e = cut_log_tail(&t.0, &t.log(), &mut p, 1000).unwrap_err();
        assert!(matches!(e, CutError::Copy(ref m) if m.contains("read back")), "{e}");
        assert_eq!(fs::read(t.log()).unwrap(), planted, "the log is not shortened");
    }

    /// (b) The lock is held to the cut: a second handle opened between the compare and the cut gets
    /// would-block, and the step took the lock once (a step that lets it go and takes it again in that
    /// gap counts two).
    #[test]
    fn cut_holds_lock_to_the_cut() {
        let t = Tmp::new();
        torn(&t);
        let mut p = park(&t);
        CUT_SEAM.with(|s| {
            s.borrow_mut().before_cut = Some(Box::new(|file: &Path| {
                let second = OpenOptions::new().read(true).write(true).open(file).unwrap();
                assert!(matches!(second.try_lock(), Err(std::fs::TryLockError::WouldBlock)), "the lock was let go ahead of the cut");
            }))
        });
        let takes = cut_lock_takes();
        let r = cut_log_tail(&t.0, &t.log(), &mut p, 1000);
        assert!(CUT_SEAM.with(|s| s.borrow().before_cut.is_none()), "the hook ran");
        assert_eq!(cut_lock_takes(), takes + 1, "the step took the lock once");
        assert_eq!(r.unwrap(), Cut::Cut);
    }

    /// The log is read under the writer lock: while another handle holds the lock with an in-flight
    /// half line, `cut_log_tail` waits on the lock and reads after the writer finishes the line and
    /// drops the lock, seeing a clean log. Moving the read ahead of `lock_for_cut` reads the half line
    /// and fails.
    #[test]
    fn cut_reads_under_the_writer_lock() {
        let t = Tmp::new();
        let ahead = three(&t);
        let full = ev(Kind::Escalation, 9).encode().unwrap();
        let (head, rest) = full.as_bytes().split_at(full.len() / 2);
        let mut holder = OpenOptions::new().append(true).open(t.log()).unwrap();
        holder.lock().unwrap();
        holder.write_all(head).unwrap();
        let rest_owned = rest.to_vec();
        set_on_lock_wait(Box::new(move || {
            holder.write_all(&rest_owned).unwrap();
            drop(holder);
        }));
        let mut p = park(&t);
        let r = cut_log_tail(&t.0, &t.log(), &mut p, 1000);
        assert!(!on_lock_wait_pending(), "the lock-wait hook ran");
        assert_eq!(r.unwrap(), Cut::Clean);
        let want = [ahead.as_slice(), full.as_bytes()].concat();
        assert_eq!(fs::read(t.log()).unwrap(), want, "the completed line stayed intact");
        assert!(!t.0.join("q").join("@recover").exists(), "no park folder was made");
    }

    /// `open_for_cut` checks the opened handle's dev and ino against its no-follow stat: swapping
    /// another regular file in between the stat and the open is refused and cuts nothing.
    #[test]
    fn open_for_cut_refuses_a_swapped_file() {
        let t = Tmp::new();
        let ahead = torn(&t);
        let other = t.0.join("other.jsonl");
        let swapped = [ahead.as_slice(), RAW].concat();
        fs::write(&other, &swapped).unwrap();
        let other_clone = other.clone();
        CUT_SEAM.with(|s| {
            s.borrow_mut().before_open = Some(Box::new(move |path: &Path| {
                fs::rename(&other_clone, path).unwrap();
            }));
        });
        let mut p = park(&t);
        let e = cut_log_tail(&t.0, &t.log(), &mut p, 1000).unwrap_err();
        assert!(CUT_SEAM.with(|s| s.borrow().before_open.is_none()), "the swap hook ran");
        assert!(matches!(e, CutError::Copy(ref m) if m.contains("changed between the check and the open")), "{e}");
        assert_eq!(fs::read(t.log()).unwrap(), swapped, "the swapped-in file was not cut");
        assert!(!t.0.join("q").join("@recover").exists(), "no park folder was made");
        // Twin: with no swap, the same file cuts cleanly.
        assert_eq!(cut_log_tail(&t.0, &t.log(), &mut p, 1000).unwrap(), Cut::Cut);
        assert_eq!(fs::read(t.log()).unwrap(), ahead);
    }

    /// (c) A clean log and a log whose tail decodes as a whole record: no park file, the bytes unchanged.
    #[test]
    fn cut_leaves_clean_and_whole_record_tails() {
        let t = Tmp::new();
        let clean = three(&t);
        let mut p = park(&t);
        assert_eq!(cut_log_tail(&t.0, &t.log(), &mut p, 1000).unwrap(), Cut::Clean);
        assert_eq!(fs::read(t.log()).unwrap(), clean);
        assert!(!t.0.join("q").join("@recover").exists(), "a clean log makes no park folder");

        let whole = ev(Kind::Escalation, 1).encode().unwrap().trim_end().to_string();
        let mut with_tail = clean.clone();
        with_tail.extend_from_slice(whole.as_bytes());
        fs::write(t.log(), &with_tail).unwrap();
        assert_eq!(cut_log_tail(&t.0, &t.log(), &mut p, 1000).unwrap(), Cut::WholeRecord);
        assert_eq!(fs::read(t.log()).unwrap(), with_tail, "a whole-record tail is kept");
        assert!(!t.0.join("q").join("@recover").exists(), "a whole-record tail makes no park folder");
    }

    #[test]
    fn cut_refuses_a_log_that_changed_length_under_the_lock() {
        let t = Tmp::new();
        torn(&t);
        let planted = fs::read(t.log()).unwrap();
        let mut p = park(&t);
        CUT_SEAM.with(|s| {
            s.borrow_mut().before_cut = Some(Box::new(|file: &Path| {
                OpenOptions::new().append(true).open(file).unwrap().write_all(b"x").unwrap();
            }))
        });
        let e = cut_log_tail(&t.0, &t.log(), &mut p, 1000).unwrap_err();
        assert!(matches!(e, CutError::Copy(ref m) if m.contains("length")), "{e}");
        let now = fs::read(t.log()).unwrap();
        assert_eq!(&now[..now.len() - 1], planted.as_slice(), "nothing was cut");
        assert_eq!(&now[now.len() - 1..], b"x");
        assert_eq!(fs::read_dir(t.0.join("q").join("@recover").join("t-1")).unwrap().count(), 1, "the park file of the refused run stays");
    }

    #[test]
    fn cut_refuses_to_overwrite_a_park_file() {
        let t = Tmp::new();
        let planted_log = torn(&t);
        let mut p = park(&t);
        let dir = p.dir().unwrap().to_path_buf();
        fs::write(dir.join("log-1000.frag"), b"planted").unwrap();
        let e = cut_log_tail(&t.0, &t.log(), &mut p, 1000).unwrap_err();
        assert_eq!(e, CutError::Taken);
        assert_eq!(fs::read(dir.join("log-1000.frag")).unwrap(), b"planted", "the planted park file keeps its bytes");
        assert_eq!(fs::read(t.log()).unwrap().len(), planted_log.len() + RAW.len(), "the log is not cut");
        // The twin: a free name parks and cuts.
        assert_eq!(cut_log_tail(&t.0, &t.log(), &mut p, 1001).unwrap(), Cut::Cut);
        assert_eq!(fs::read(dir.join("log-1001.frag")).unwrap(), RAW);
        assert_eq!(fs::read(t.log()).unwrap(), planted_log);
    }

    #[test]
    fn cut_answers_busy_while_a_writer_holds_the_lock() {
        let t = Tmp::new();
        torn(&t);
        let planted = fs::read(t.log()).unwrap();
        let mut p = park(&t);
        let log = t.log();
        let (held_tx, held_rx) = std::sync::mpsc::channel::<()>();
        let (free_tx, free_rx) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            let f = OpenOptions::new().read(true).write(true).open(&log).unwrap();
            f.lock().unwrap();
            held_tx.send(()).unwrap();
            free_rx.recv().unwrap();
        });
        held_rx.recv().unwrap();
        let e = cut_log_tail_wait(&t.0, &t.log(), &mut p, 1000, 40).unwrap_err();
        free_tx.send(()).unwrap();
        holder.join().unwrap();
        assert_eq!(e, CutError::Busy);
        assert_eq!(fs::read(t.log()).unwrap(), planted, "a busy log is not cut");
        assert!(!t.0.join("q").join("@recover").exists(), "a busy log makes no park folder");
    }

    #[test]
    fn cut_answers_corrupt_for_a_complete_bad_line() {
        let t = Tmp::new();
        torn(&t);
        let mut bytes = fs::read(t.log()).unwrap();
        bytes.extend_from_slice(b"{not json}\n");
        fs::write(t.log(), &bytes).unwrap();
        let mut p = park(&t);
        assert_eq!(cut_log_tail(&t.0, &t.log(), &mut p, 1000).unwrap(), Cut::Corrupt);
        assert_eq!(fs::read(t.log()).unwrap(), bytes, "corruption is reported, not repaired");
        assert!(!t.0.join("q").join("@recover").exists());
    }

    /// A failed sync after `set_len` answers `CutError::SyncAfterCut` and prints that the log was cut
    /// and its sync failed.
    #[test]
    fn cut_reports_sync_failure_after_cut() {
        let t = Tmp::new();
        let ahead = torn(&t);
        let planted = fs::read(t.log()).unwrap();
        let mut p = park(&t);
        CUT_SEAM.with(|s| {
            s.borrow_mut().before_cut = Some(Box::new(|_| {
                CUT_SEAM.with(|s| s.borrow_mut().fail_sync = true);
            }));
        });
        let e = cut_log_tail(&t.0, &t.log(), &mut p, 1000).unwrap_err();
        assert!(CUT_SEAM.with(|s| s.borrow().before_cut.is_none() && !s.borrow().fail_sync), "the sync fault fired");
        assert_eq!(e, CutError::SyncAfterCut("other error".to_string()));
        assert_eq!(fs::read(t.log()).unwrap(), ahead, "the log is cut");
        assert_eq!(fs::read(t.0.join("q").join("@recover").join("t-1").join("log-1000.frag")).unwrap(), RAW, "the park file holds the tail");

        #[cfg(unix)]
        {
            fs::write(t.log(), &planted).unwrap();
            let root = t.0.join("root");
            let mdir = t.0.join("man");
            fs::create_dir_all(&root).unwrap();
            crate::manifest::apply(&mdir, "t-1", &crate::manifest::Op::Init { roots: &[root] }, 1).unwrap();
            // A raw manifest tail too: the manifest step cuts, then the log step's sync fails.
            let mfile = crate::manifest::manifest_file(&mdir, "t-1");
            let m_ahead = fs::read(&mfile).unwrap();
            fs::write(&mfile, [m_ahead.as_slice(), RAW].concat()).unwrap();
            let cfg = t.0.join("config.yaml");
            fs::write(&cfg, "repos:\nbudgets:\n  s_wall_seconds: 1\n  s_tokens: 1\n  m_wall_seconds: 1\n  m_tokens: 1\n  l_wall_seconds: 1\n  l_tokens: 1\nshadow:\n  p1a_cap: 1\n  p4a_cap: 1\n  d2a_cap: 1\n  p7_cap: 1\n  p1a_token_budget: 1\n  p4a_token_budget: 1\n  d2a_token_budget: 1\n  p7_token_budget: 1\nlanes:\n  count: 2\nfriction:\n  inbox: /placeholder/friction-inbox.jsonl\nfactory:\n  design_tier: T3\n").unwrap();
            CUT_SEAM.with(|s| {
                s.borrow_mut().before_cut = Some(Box::new(|_| {
                    CUT_SEAM.with(|s| s.borrow_mut().fail_sync = true);
                }));
            });
            let got = crate::recover::recover_apply_at(
                "t-1",
                &mdir,
                &t.0.join("lanes"),
                cfg.to_str().unwrap(),
                &t.log(),
                Path::new("/bin/kill"),
                crate::recover::ApplyOptions { quarantine_dir: &t.0.join("q"), ts_ms: 1001 },
            )
            .unwrap();
            assert_eq!(got.line, None);
            assert_eq!(got.code, 2);
            assert_eq!(got.reason, "recover: the log was cut, but its sync failed (other error)");
            assert_eq!(fs::read(t.log()).unwrap(), ahead, "the log is cut");
            assert_eq!(fs::read(&mfile).unwrap(), m_ahead, "the manifest stays cut");
            assert_eq!(fs::read(t.0.join("q").join("@recover").join("t-1").join("manifest-1001.frag")).unwrap(), RAW, "the manifest's park file");
        }
    }

    #[test]
    fn park_refuses_a_link_and_a_file_at_its_two_folders() {
        let t = Tmp::new();
        fs::create_dir_all(t.0.join("q")).unwrap();
        let elsewhere = t.0.join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, t.0.join("q").join("@recover")).unwrap();
        let mut p = TailPark::new(t.0.join("q"), "t-1");
        assert!(matches!(p.dir().unwrap_err(), CutError::Park(ref m) if m.starts_with("@recover is a link")));
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0, "the link target gained nothing");
        fs::remove_file(t.0.join("q").join("@recover")).unwrap();
        fs::write(t.0.join("q").join("@recover"), b"").unwrap();
        assert!(matches!(p.dir().unwrap_err(), CutError::Park(ref m) if m.starts_with("@recover is not a folder")));
        fs::remove_file(t.0.join("q").join("@recover")).unwrap();
        // The twin: real folders are made and answered.
        let made = p.dir().unwrap().to_path_buf();
        assert_eq!(made, t.0.join("q").join("@recover").join("t-1"));
        // The ticket folder as a link.
        fs::remove_dir(&made).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &made).unwrap();
        let mut p2 = TailPark::new(t.0.join("q"), "t-1");
        assert!(matches!(p2.dir().unwrap_err(), CutError::Park(ref m) if m.starts_with("@recover/<ticket> is a link")));
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0, "the link target gained nothing");
        // A ticket id that is not a token names no folder.
        let mut bad = TailPark::new(t.0.join("q"), "../escape");
        assert!(matches!(bad.dir().unwrap_err(), CutError::Invalid(_)));
    }

    #[test]
    fn park_folders_are_made_with_mode_0700() {
        let t = Tmp::new();
        fs::create_dir_all(t.0.join("q")).unwrap();
        let mut p = TailPark::new(t.0.join("q"), "t-1");
        let dir = p.dir().unwrap().to_path_buf();
        assert_eq!(dir, t.0.join("q").join("@recover").join("t-1"));
        assert_eq!(fs::metadata(t.0.join("q").join("@recover")).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
    }

    // AC4 unknown schema version

    #[test]
    fn ac4_unknown_or_missing_v_is_refused_naming_v_and_yields_no_event() {
        let good = ev(Kind::Escalation, 1).encode().unwrap();
        let good = good.trim_end();
        assert!(Record::decode(good).is_ok(), "twin: v=2 passes");
        for (bad, want) in [
            (good.replace("\"v\":2", "\"v\":3"), "unsupported v 3"),
            (good.replace("\"v\":2", "\"v\":1"), "unsupported v 1"),
            (good.replace("\"v\":2", "\"v\":0"), "unsupported v 0"),
            (good.replace("\"v\":2,", ""), "v missing"),
            (good.replace("\"v\":2", "\"v\":\"2\""), "v has the wrong type"),
        ] {
            assert_eq!(Record::decode(&bad).unwrap_err(), want, "{bad}");
            let log = format!("{good}\n{bad}\n{good}\n");
            let r = parse_log(log.as_bytes());
            assert_eq!(r.events.len(), 1, "only the line before the bad one");
            let c = r.corrupt.unwrap();
            assert_eq!(c.line, 2);
            assert_eq!(c.msg, want);
        }
        // v is checked before the rest, so a v3 line with an unknown kind still names v. A v1 line (no run identity) is
        // refused the same way: it is never upgraded by guess.
        assert_eq!(Record::decode(&good.replace("\"v\":2", "\"v\":3").replace("escalation", "future")).unwrap_err(), "unsupported v 3");
        let v1 = "{\"v\":1,\"kind\":\"escalation\",\"ts_ms\":1,\"ticket\":\"t\",\"repo\":\"r\",\"reason\":\"x\"}";
        assert_eq!(Record::decode(v1).unwrap_err(), "unsupported v 1");
    }

    // AC5 corruption is refused, not skipped

    #[test]
    fn ac5_each_failure_type_in_the_middle_stops_the_read_at_that_line() {
        let good = ev(Kind::ReplanRequired, 1).encode().unwrap();
        let g = good.trim_end();
        let bads = [
            ("bad json", "{not json}".to_string()),
            ("extra key", g.replace("}", ",\"extra\":\"x\"}")),
            ("missing key", g.replace(",\"reason\":\"cap.hit\"", "")),
            ("duplicate key", g.replace("\"repo\":\"my-repo\",", "\"repo\":\"a\",\"repo\":\"b\",")),
            ("unknown kind", g.replace("replan_required", "nope")),
            ("wrong type", g.replace("\"ts_ms\":1", "\"ts_ms\":\"1\"")),
            ("bad token", g.replace("my-repo", "My Repo")),
            ("escape", g.replace("cap.hit", "cap\\u002ehit")),
            ("negative ts", g.replace("\"ts_ms\":1", "\"ts_ms\":-1")),
            ("empty line", String::new()),
            ("trailing bytes", format!("{g} x")),
        ];
        for (name, bad) in bads {
            let log = format!("{g}\n{g}\n{bad}\n{g}\n");
            let r = parse_log(log.as_bytes());
            assert_eq!(r.events.len(), 2, "{name}: the intact events before the bad line");
            assert_eq!(r.corrupt.as_ref().map(|c| c.line), Some(3), "{name}");
            assert!(r.torn_tail.is_none(), "{name}");
        }
        // The twin: the same log with a good third line is clean with four events.
        let all = parse_log(format!("{g}\n{g}\n{g}\n{g}\n").as_bytes());
        assert!(all.is_clean() && all.events.len() == 4);
    }

    #[test]
    fn ac5_a_corrupt_first_line_returns_nothing() {
        let g = ev(Kind::Escalation, 1).encode().unwrap();
        let r = parse_log(format!("garbage\n{g}").as_bytes());
        assert!(r.events.is_empty());
        assert_eq!(r.corrupt.unwrap().line, 1);
        // The twin: a valid first line passes.
        assert!(parse_log(g.as_bytes()).is_clean());
    }

    #[test]
    fn ac5_corruption_wins_over_a_later_torn_tail() {
        let g = ev(Kind::Escalation, 1).encode().unwrap();
        let r = parse_log(format!("{g}bad\n{{\"v\"").as_bytes());
        assert_eq!(r.events.len(), 1);
        assert_eq!(r.corrupt.unwrap().line, 2);
        assert!(r.torn_tail.is_none());
    }

    #[test]
    fn ac5_an_over_cap_complete_line_is_corruption() {
        let long = format!(
            "{{\"v\":2,\"kind\":\"escalation\",\"ts_ms\":1,\"run_id\":\"run-1\",\"ticket\":\"{}\",\"repo\":\"r\",\"reason\":\"x\",\"role\":\"executor\",\"model\":\"m-1\"}}",
            "a".repeat(LINE_CAP)
        );
        let r = parse_log(format!("{long}\n").as_bytes());
        assert!(r.events.is_empty());
        assert!(r.corrupt.unwrap().msg.contains("cap"));
    }

    // AC6 concurrent writers

    const WRITERS: usize = 8;
    const PER: usize = 50;

    fn run_writers(t: &Tmp, write_one: fn(&Path, &Path, &Event)) {
        let barrier = Arc::new(std::sync::Barrier::new(WRITERS));
        let handles: Vec<_> = (0..WRITERS)
            .map(|w| {
                let (root, log, b) = (t.0.clone(), t.log(), barrier.clone());
                std::thread::spawn(move || {
                    b.wait();
                    for i in 0..PER {
                        let e = Event { kind: Kind::Escalation, ts_ms: i as u64, run_id: format!("run-{w}"), ticket: format!("w{w}"), repo: "r".to_string(), reason: "x".to_string(), role: "executor".to_string(), model: "m-1".to_string() };
                        write_one(&root, &log, &e);
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
    }

    fn real_write(root: &Path, log: &Path, e: &Event) {
        append(root, log, e).unwrap();
    }

    /// Test-only: two writes per line. This is what a non-atomic writer looks like.
    fn split_write(_root: &Path, log: &Path, e: &Event) {
        let line = e.encode().unwrap();
        let (a, b) = line.as_bytes().split_at(line.len() / 2);
        let mut f = OpenOptions::new().append(true).create(true).open(log).unwrap();
        f.write_all(a).unwrap();
        std::thread::sleep(Duration::from_micros(300));
        f.write_all(b).unwrap();
    }

    #[test]
    fn ac6_eight_writers_fifty_events_each_no_fused_line() {
        let t = Tmp::new();
        run_writers(&t, real_write);
        let r = read_log(&t.log()).unwrap();
        assert!(r.is_clean(), "{:?}", r.corrupt);
        assert_eq!(r.events.len(), WRITERS * PER);
        for w in 0..WRITERS {
            let mine: Vec<u64> = r.events.iter().filter(|e| e.ticket == format!("w{w}")).map(|e| e.ts_ms).collect();
            assert_eq!(mine, (0..PER as u64).collect::<Vec<_>>(), "writer {w}: all present, own order kept");
        }
    }

    #[test]
    fn ac6_planted_a_non_atomic_writer_is_caught_by_the_same_check() {
        let t = Tmp::new();
        run_writers(&t, split_write);
        let r = read_log(&t.log()).unwrap();
        assert!(!r.is_clean() || r.events.len() != WRITERS * PER, "the check must see interleaving from a two-write writer");
    }

    /// Mutation proof for the lock: while another handle holds the lock with a half-written line on disk, `append` must wait
    /// (not refuse). Without the lock it would read the half line as a torn tail and return `Err(TornTail)` at once.
    #[test]
    fn ac6_append_waits_for_the_lock_instead_of_seeing_an_in_flight_line() {
        let t = Tmp::new();
        let line = ev(Kind::Escalation, 1).encode().unwrap();
        let (a, b) = line.as_bytes().split_at(line.len() / 2);
        let mut holder = OpenOptions::new().append(true).create(true).open(t.log()).unwrap();
        holder.lock().unwrap();
        holder.write_all(a).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let (root, log) = (t.0.clone(), t.log());
        let h = std::thread::spawn(move || tx.send(append(&root, &log, &ev(Kind::Escalation, 2))).unwrap());
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "append must still be waiting on the lock, not have refused");
        holder.write_all(b).unwrap();
        drop(holder);
        assert_eq!(rx.recv_timeout(Duration::from_secs(20)).unwrap(), Ok(()));
        h.join().unwrap();
        let r = read_log(&t.log()).unwrap();
        assert!(r.is_clean());
        assert_eq!(r.events.iter().map(|e| e.ts_ms).collect::<Vec<_>>(), vec![1, 2]);
    }

    #[test]
    fn ac6_planted_deterministic_interleave_is_seen() {
        let g = ev(Kind::Escalation, 1).encode().unwrap();
        let (a, b) = g.as_bytes().split_at(g.len() / 2);
        let other = ev(Kind::Escalation, 2).encode().unwrap();
        let mut bytes = a.to_vec();
        bytes.extend_from_slice(other.as_bytes());
        bytes.extend_from_slice(b);
        assert!(parse_log(&bytes).corrupt.is_some());
    }

    // AC7 durability and size

    #[test]
    fn ac7_an_over_cap_event_is_refused_and_the_file_is_unchanged() {
        let t = Tmp::new();
        append(&t.0, &t.log(), &ev(Kind::Escalation, 1)).unwrap();
        let before = fs::read(t.log()).unwrap();
        let mut big = ev(Kind::Escalation, 2);
        big.reason = "a".repeat(LINE_CAP);
        assert!(matches!(append(&t.0, &t.log(), &big).unwrap_err(), AppendError::TooLong(_)));
        assert_eq!(fs::read(t.log()).unwrap(), before);
        // The twin: just under the cap passes (line, newline included, is exactly LINE_CAP).
        let fixed = big.encode().map(|_| 0).unwrap_err();
        let AppendError::TooLong(n) = fixed else { panic!() };
        big.reason = "a".repeat(LINE_CAP - (n - LINE_CAP));
        assert_eq!(big.encode().unwrap().len(), LINE_CAP);
        append(&t.0, &t.log(), &big).unwrap();
        assert!(read_log(&t.log()).unwrap().is_clean());
    }

    fn syncs_during(f: impl FnOnce()) -> usize {
        SYNC_CALLS.with(|c| c.set(0));
        f();
        SYNC_CALLS.with(|c| c.get())
    }

    #[test]
    fn ac7_a_successful_append_calls_sync_all_once_and_a_writer_that_skips_it_is_seen() {
        let t = Tmp::new();
        assert_eq!(syncs_during(|| append(&t.0, &t.log(), &ev(Kind::Escalation, 1)).unwrap()), 1, "the real writer must fsync");
        // Planted: the no-fsync writer registers zero calls, which is exactly what the assertion above would fail on.
        assert_eq!(syncs_during(|| append_impl(&t.0, &t.log(), &ev(Kind::Escalation, 2), false, LOG_READ_CAP).unwrap()), 0);
        // A refused append never reaches the sync.
        let mut bad = ev(Kind::Escalation, 0);
        bad.ticket = "BAD".to_string();
        assert_eq!(syncs_during(|| drop(append(&t.0, &t.log(), &bad))), 0);
    }

    #[test]
    fn ac7_the_line_is_on_disk_when_append_returns() {
        let t = Tmp::new();
        append(&t.0, &t.log(), &ev(Kind::BudgetExceeded, 5)).unwrap();
        // Read through a fresh handle: no in-process state is involved.
        let r = read_log(&t.log()).unwrap();
        assert_eq!(r.events, vec![rec(&ev(Kind::BudgetExceeded, 5))]);
    }

    #[test]
    fn rule18_fsync_cost_is_measured_not_assumed() {
        let t = Tmp::new();
        let st = std::time::Instant::now();
        for i in 0..20 {
            append(&t.0, &t.log(), &ev(Kind::Escalation, i)).unwrap();
        }
        eprintln!("events fsync smoke: 20 appends in {:?}", st.elapsed());
        assert_eq!(read_log(&t.log()).unwrap().events.len(), 20);
    }

    // AC8 restart

    #[test]
    fn ac8_a_second_writer_after_the_first_exits_appends_in_order() {
        let t = Tmp::new();
        let a = |n| append(&t.0, &t.log(), &ev(Kind::Escalation, n)).unwrap();
        a(1);
        a(2);
        a(3);
        assert_eq!(read_log(&t.log()).unwrap().events.iter().map(|e| e.ts_ms).collect::<Vec<_>>(), vec![1, 2, 3]);
    }

    #[test]
    fn ac8_planted_a_bad_first_line_is_refused_by_the_reader_but_not_by_the_tail_only_writer() {
        let t = Tmp::new();
        let g = ev(Kind::Escalation, 1).encode().unwrap();
        fs::write(t.log(), format!("garbage\n{g}")).unwrap();
        let r = read_log(&t.log()).unwrap();
        assert!(r.events.is_empty() && r.corrupt.is_some());
        append(&t.0, &t.log(), &ev(Kind::Escalation, 2)).unwrap();
        assert_eq!(read_log(&t.log()).unwrap().corrupt.unwrap().line, 1, "still refused on read");
        // Twin: a valid first line passes.
        fs::write(t.log(), &g).unwrap();
        assert!(read_log(&t.log()).unwrap().is_clean());
    }

    // AC9 fail-closed inputs

    #[test]
    fn ac9_bad_tokens_are_refused_and_nothing_is_created() {
        let t = Tmp::new();
        for bad in ["", "Upper", "has space", "nl\n", "q\"uote", "back\\slash", ".", "..", "a/b", "tab\t", "uni\u{e9}"] {
            for field in 0..6 {
                let mut e = ev(Kind::Escalation, 1);
                match field {
                    0 => e.run_id = bad.to_string(),
                    1 => e.ticket = bad.to_string(),
                    2 => e.repo = bad.to_string(),
                    3 => e.reason = bad.to_string(),
                    4 => e.role = bad.to_string(),
                    _ => e.model = bad.to_string(),
                }
                assert!(matches!(append(&t.0, &t.log(), &e).unwrap_err(), AppendError::Invalid(_)), "{bad:?} field {field}");
            }
        }
        assert!(!t.log().exists(), "a refused event leaves no file");
        // Twin: the valid token passes.
        assert!(token_ok("a-b_c.1"));
        append(&t.0, &t.log(), &ev(Kind::Escalation, 1)).unwrap();
    }

    #[test]
    fn ac9_a_directory_as_the_log_is_refused() {
        let t = Tmp::new();
        let d = t.0.join("adir");
        fs::create_dir(&d).unwrap();
        assert!(matches!(append(&t.0, &d, &ev(Kind::Escalation, 1)).unwrap_err(), AppendError::Path(_)));
    }

    #[cfg(unix)]
    #[test]
    fn ac9_a_symlink_resolving_outside_the_root_is_refused() {
        let root = Tmp::new();
        let outside = Tmp::new();
        std::os::unix::fs::symlink(outside.log(), root.log()).unwrap();
        assert!(matches!(append(&root.0, &root.log(), &ev(Kind::Escalation, 1)).unwrap_err(), AppendError::Path(_)));
        assert!(!outside.log().exists(), "nothing was written through the link");
        // A symlinked folder out of the root is refused for a new file too.
        let link = root.0.join("out");
        std::os::unix::fs::symlink(&outside.0, &link).unwrap();
        assert!(matches!(append(&root.0, &link.join("e.jsonl"), &ev(Kind::Escalation, 1)).unwrap_err(), AppendError::Path(_)));
        // A dangling link is refused.
        let dang = root.0.join("dangling.jsonl");
        std::os::unix::fs::symlink(root.0.join("nowhere"), &dang).unwrap();
        assert!(matches!(append(&root.0, &dang, &ev(Kind::Escalation, 1)).unwrap_err(), AppendError::Path(_)));
        // Twin: a symlink that stays inside the root is accepted.
        let real = root.0.join("real.jsonl");
        let inside = root.0.join("inside.jsonl");
        fs::write(&real, b"").unwrap();
        std::os::unix::fs::symlink(&real, &inside).unwrap();
        append(&root.0, &inside, &ev(Kind::Escalation, 1)).unwrap();
        assert_eq!(read_log(&real).unwrap().events.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn race_final_component_symlink_swap_refused() {
        use std::os::unix::fs::symlink;
        // The attacker's move placed exactly inside the window: after check_log_path has resolved the path (and so
        // proven the final component was a regular file), the final component is replaced by a symlink pointing
        // outside the root. Both branches of the open (existing file / create) must refuse through the handle re-check.
        let root = Tmp::new();
        let outside = Tmp::new();
        // Existing-file branch: the checked real log is removed and a symlink is planted on its name.
        fs::write(root.log(), b"").unwrap();
        let checked = check_log_path(&root.0, &root.log()).unwrap();
        assert!(checked.starts_with(&root.0), "the check resolved the log inside the root");
        fs::remove_file(root.log()).unwrap();
        symlink(outside.log(), root.log()).unwrap();
        let r = open_checked(&checked, true);
        let state = if outside.log().exists() { "outside target created" } else { "outside target absent" };
        match &r {
            Err(AppendError::Path(m)) => assert!(
                m.contains("symlink"),
                "existing branch: refusal {m:?} must name the swapped-in symlink"
            ),
            Err(other) => panic!("existing branch: expected a Path refusal, got {other:?}"),
            Ok(_) => panic!("existing branch: the open succeeded through the swap ({state})"),
        }
        assert!(!outside.log().exists() || fs::metadata(outside.log()).unwrap().len() == 0, "existing branch: no byte through the link");
        // Create branch: the checked name does not exist yet and a symlink is planted on it before the create.
        let absent = root.0.join("absent.jsonl");
        let checked_absent = check_log_path(&root.0, &absent).unwrap();
        assert!(checked_absent.starts_with(&root.0), "the check resolved the absent name inside the root");
        symlink(outside.0.join("victim.jsonl"), &absent).unwrap();
        let r = open_checked(&checked_absent, true);
        let victim = outside.0.join("victim.jsonl");
        let state = if victim.exists() { "outside target created" } else { "outside target absent" };
        match &r {
            Err(AppendError::Path(m)) => assert!(
                m.contains("symlink"),
                "create branch: refusal {m:?} must name the swapped-in symlink"
            ),
            Err(other) => panic!("create branch: expected a Path refusal, got {other:?}"),
            Ok(_) => panic!("create branch: the open succeeded through the swap ({state})"),
        }
        assert!(!victim.exists() || fs::metadata(victim).unwrap().len() == 0, "create branch: no byte through the link");
    }

    #[cfg(unix)]
    #[test]
    fn race_a_regular_file_replaced_or_removed_after_the_open_is_refused() {
        // The other two arms of the re-check, each ALONE: the final component is a REGULAR file (or gone) at verify
        // time, so neither the outside-root check nor the symlink arm can refuse — only the fstat/lstat identity
        // comparison, or the lstat error, stands between the handle and the write.
        let t = Tmp::new();
        fs::write(t.log(), b"").unwrap();
        let checked = check_log_path(&t.0, &t.log()).unwrap();
        // A different regular file now sits at the checked path (the concurrent-rename tightening): the handle and
        // the path disagree on (dev, ino) while the lstat is a perfectly regular in-root file.
        let f = open_checked(&checked, false).unwrap();
        fs::remove_file(t.log()).unwrap();
        fs::write(t.log(), b"x").unwrap();
        match verify_opened_handle(&f, &checked) {
            Err(AppendError::Path(m)) => assert!(
                m.contains("not the checked path"),
                "rename branch: refusal {m:?} must name the identity mismatch"
            ),
            Err(other) => panic!("rename branch: expected a Path refusal, got {other:?}"),
            Ok(()) => panic!("rename branch: a handle to a removed inode was accepted for the checked path"),
        }
        // The file is gone entirely between open and verify: the lstat error maps to a REFUSAL, never a panic.
        let f = open_checked(&checked, false).unwrap();
        fs::remove_file(t.log()).unwrap();
        match verify_opened_handle(&f, &checked) {
            Err(AppendError::Path(_)) => {}
            Err(other) => panic!("removed branch: expected a Path refusal, got {other:?}"),
            Ok(()) => panic!("removed branch: a handle to a deleted path was accepted"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn ac9_an_unwritable_log_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let t = Tmp::new();
        append(&t.0, &t.log(), &ev(Kind::Escalation, 1)).unwrap();
        fs::set_permissions(t.log(), fs::Permissions::from_mode(0o400)).unwrap();
        let writable_anyway = OpenOptions::new().append(true).open(t.log()).is_ok(); // running as a user that ignores modes
        let r = append(&t.0, &t.log(), &ev(Kind::Escalation, 2));
        fs::set_permissions(t.log(), fs::Permissions::from_mode(0o600)).unwrap();
        if !writable_anyway {
            assert!(matches!(r.unwrap_err(), AppendError::Io(_)));
            assert_eq!(read_log(&t.log()).unwrap().events.len(), 1);
        }
    }

    #[test]
    fn a_missing_log_is_an_error_on_read_not_an_empty_log() {
        let t = Tmp::new();
        assert!(read_log(&t.log()).is_err());
    }

    #[test]
    fn every_kind_declares_the_trio_first_an_exact_unique_key_set_and_only_v2() {
        let trio = ["v", "kind", "ts_ms"];
        for k in Kind::ALL {
            let keys = k.keys();
            assert_eq!(&keys[..3], &trio, "{}: the shared trio comes first", k.as_str());
            assert_eq!(keys.len(), keys.iter().collect::<std::collections::HashSet<_>>().len(), "{}: no key twice", k.as_str());
            assert_eq!(k.version(), SCHEMA_VERSION, "{}: the table's v row", k.as_str());
            assert_eq!(Kind::parse(k.as_str()), Some(k));
            if k.is_base() {
                assert_eq!(keys, KEYS_V2, "{}: the PRE-B envelope, bytes as on master", k.as_str());
            } else {
                assert!(keys.starts_with(&P1B_ENVELOPE), "{}: the shared P1b envelope", k.as_str());
                assert!(keys.len() > 3, "{}: at least one payload field", k.as_str());
            }
        }
        assert_eq!(Kind::ALL.iter().filter(|k| k.is_base()).count(), 4);
        assert_eq!(Kind::ALL.iter().filter(|k| !k.is_base()).count(), 13);
    }

    #[test]
    fn a_base_kind_line_encodes_exactly_its_declared_keys_in_order() {
        for k in [Kind::Escalation, Kind::ReplanRequired, Kind::BudgetExceeded, Kind::RunIssued] {
            let mut e = ev(k, 1);
            if k == Kind::RunIssued {
                e.reason = REASON_RUN_ISSUED.to_string();
            }
            let line = e.encode().unwrap();
            let mut p = P { b: line.trim_end().as_bytes(), i: 0 };
            let keys: Vec<String> = p.object().unwrap().into_iter().map(|(k, _)| k).collect();
            assert_eq!(keys, k.keys());
            // The reader returns the same line back.
            let r = Record::decode(line.trim_end()).unwrap();
            assert_eq!(r.encode().unwrap(), line);
        }
    }

    #[test]
    fn the_base_event_writer_refuses_a_p1b_kind_before_any_value_is_looked_at() {
        for k in Kind::ALL {
            let mut e = ev(Kind::Escalation, 1);
            e.kind = k;
            let got = e.validate();
            if k.is_base() {
                assert!(got.is_ok(), "{}", k.as_str());
            } else {
                assert_eq!(got.unwrap_err(), format!("kind {} is a P1b kind: the base event shape cannot express its payload (write it through the record writer)", k.as_str()));
                // Refused at encode, so `append`/`append_under_run` write nothing.
                assert!(matches!(e.encode(), Err(AppendError::Invalid(_))));
            }
        }
    }

    // ---------------------------------------------------------------- run identity (v2)

    #[test]
    fn run_ids_are_unique_tokens_even_back_to_back() {
        let a = new_run_id();
        let b = new_run_id();
        let c = new_run_id();
        assert!(a != b && b != c && a != c, "three issues in one millisecond differ: {a} {b} {c}");
        for id in [a, b, c] {
            assert!(token_ok(&id), "{id} is a plain token");
            assert!(id.starts_with("run-"), "{id}");
        }
    }

    #[test]
    fn a_self_issued_write_appends_run_issued_then_the_event_under_one_id() {
        let t = Tmp::new();
        let id = append_under_run(&t.0, &t.log(), &ev(Kind::Escalation, 5), None).unwrap();
        assert!(token_ok(&id));
        let r = read_log(&t.log()).unwrap();
        assert!(r.is_clean());
        assert_eq!(r.events.len(), 2, "exactly two lines: run_issued, then the event");
        assert_eq!((r.events[0].kind, r.events[0].run_id.as_str(), r.events[0].reason.as_str()), (Kind::RunIssued, id.as_str(), REASON_RUN_ISSUED));
        assert_eq!(
            (r.events[1].kind, r.events[1].run_id.as_str(), r.events[1].ts_ms, r.events[1].ticket.as_str(), r.events[1].role.as_str(), r.events[1].model.as_str()),
            (Kind::Escalation, id.as_str(), 5, "t-1", "executor", "m-1")
        );
        // The issue line carries the event's own stamp and identity, not a second clock read.
        assert_eq!(r.events[0].ts_ms, r.events[1].ts_ms);
        assert_eq!((r.events[0].ticket.as_str(), r.events[0].repo.as_str(), r.events[0].role.as_str(), r.events[0].model.as_str()), ("t-1", "my-repo", "executor", "m-1"));
    }

    #[test]
    fn an_inherited_issued_id_adds_exactly_one_line_and_no_new_issue() {
        let t = Tmp::new();
        let id = append_under_run(&t.0, &t.log(), &ev(Kind::Escalation, 1), None).unwrap();
        append_under_run(&t.0, &t.log(), &ev(Kind::ReplanRequired, 2), Some(&id)).unwrap();
        let r = read_log(&t.log()).unwrap();
        assert_eq!(r.events.len(), 3, "issue + two events");
        assert_eq!(r.events.iter().filter(|e| e.kind == Kind::RunIssued).count(), 1, "no second run_issued");
        assert_eq!(r.events[2].run_id, id);
        // The same id issued in a DIFFERENT log is not inherited there: the issue is per log.
        let other = Tmp::new();
        assert!(append_under_run(&other.0, &other.log(), &ev(Kind::Escalation, 1), Some(&id)).is_err());
        assert!(!other.log().exists(), "the refusal left no file");
    }

    #[test]
    fn an_unissued_or_malformed_inherited_id_is_refused_and_writes_nothing() {
        let t = Tmp::new();
        append_under_run(&t.0, &t.log(), &ev(Kind::Escalation, 1), None).unwrap();
        let before = fs::read(t.log()).unwrap();
        for bad in ["never-issued", "Bad_ID", "", ".", "..", "run-1 "] {
            let e = append_under_run(&t.0, &t.log(), &ev(Kind::Escalation, 2), Some(bad)).unwrap_err();
            assert!(matches!(e, AppendError::Invalid(_)), "{bad:?}: {e}");
            assert_eq!(fs::read(t.log()).unwrap(), before, "{bad:?}: nothing was written");
        }
        // Twin: the issued id itself passes.
        let id = read_log(&t.log()).unwrap().events[0].run_id.clone();
        assert!(append_under_run(&t.0, &t.log(), &ev(Kind::Escalation, 3), Some(&id)).is_ok());
        // An inherited id with no log at all is refused (the issue cannot be shown), never treated as fresh.
        let empty = Tmp::new();
        assert!(append_under_run(&empty.0, &empty.log(), &ev(Kind::Escalation, 1), Some("run-x")).is_err());
        assert!(!empty.log().exists());
    }

    #[test]
    fn an_inherited_id_over_a_torn_or_corrupt_log_is_refused() {
        let t = Tmp::new();
        let id = append_under_run(&t.0, &t.log(), &ev(Kind::Escalation, 1), None).unwrap();
        let bytes = fs::read(t.log()).unwrap();
        fs::write(t.log(), &bytes[..bytes.len() - 1]).unwrap();
        assert!(append_under_run(&t.0, &t.log(), &ev(Kind::Escalation, 2), Some(&id)).is_err(), "torn tail");
        fs::write(t.log(), format!("garbage\n{}", String::from_utf8_lossy(&bytes))).unwrap();
        assert!(append_under_run(&t.0, &t.log(), &ev(Kind::Escalation, 2), Some(&id)).is_err(), "corruption");
    }

    #[test]
    fn a_self_issued_event_with_a_bad_role_or_model_is_refused_and_the_issue_is_not_written() {
        let t = Tmp::new();
        let mut bad = ev(Kind::Escalation, 1);
        bad.role = "Executor".to_string();
        assert!(append_under_run(&t.0, &t.log(), &bad, None).is_err());
        assert!(!t.log().exists(), "neither the run_issued line nor the event was written");
    }

    // ------------------------------------------------------------ #211: the read cap (the seam proves the boundary with a tiny cap)

    #[test]
    fn the_cap_seam_accepts_exactly_at_the_cap_and_refuses_one_over() {
        let t = Tmp::new();
        let one = ev(Kind::Escalation, 1).encode().unwrap();
        fs::write(t.log(), one.as_bytes()).unwrap();
        let len = one.len() as u64;
        let at = read_log_with_cap(&t.log(), len).unwrap();
        assert!(at.is_clean(), "exactly at the cap is read and parsed");
        assert_eq!(at.events.len(), 1);
        let msg = read_log_with_cap(&t.log(), len - 1).unwrap_err();
        assert_eq!(msg, format!("log refused: over the {}-byte read cap; nothing was read as events", len - 1));
    }

    #[test]
    fn a_non_utf8_complete_line_under_the_cap_is_corruption_not_a_cap_or_path_refusal() {
        let t = Tmp::new();
        let one = ev(Kind::Escalation, 1).encode().unwrap();
        let mut bytes = one.clone().into_bytes();
        bytes.extend_from_slice(b"\xff\xfe\n");
        bytes.extend_from_slice(one.as_bytes());
        fs::write(t.log(), &bytes).unwrap();
        let r = read_log_with_cap(&t.log(), LOG_READ_CAP).unwrap();
        let c = r.corrupt.expect("a complete non-utf8 line is CORRUPTION");
        assert_eq!((c.line, c.msg.as_str()), (2, "invalid utf-8"));
        assert_eq!(r.events.len(), 1, "the line before it is still read");
    }

    #[cfg(unix)]
    #[test]
    fn read_log_refuses_a_symlink_or_a_directory_without_opening_it() {
        let t = Tmp::new();
        fs::write(t.log(), ev(Kind::Escalation, 1).encode().unwrap().as_bytes()).unwrap();
        let link = t.0.join("link.jsonl");
        std::os::unix::fs::symlink(t.log(), &link).unwrap();
        assert_eq!(read_log(&link).unwrap_err(), "log refused: the path is a symbolic link");
        assert_eq!(read_log(&t.0).unwrap_err(), "log refused: not a regular file");
        // Twin: the real file behind the refused link reads clean under the same cap.
        assert!(read_log(&t.log()).unwrap().is_clean());
    }

    // ------------------------------------------------------------ #213: the writer-side cap (the same constant, proven per writer at a tiny cap)

    /// The exact `OverCap` refusal text for a given cap (the number is printed from the cap the seam was given;
    /// production entry points always pass `LOG_READ_CAP`).
    fn over_cap_msg(cap: u64) -> String {
        format!("log refused: the append would take the log over the {cap}-byte read cap; nothing was appended")
    }

    #[test]
    fn ac5_213_append_accepts_exactly_to_the_cap_and_refuses_one_past() {
        let base = ev(Kind::Escalation, 1).encode().unwrap();
        let l = base.len() as u64;
        let second = ev(Kind::ReplanRequired, 2);
        let n = second.encode().unwrap().len() as u64;
        // Ok half: a log of L bytes, cap exactly L + n — the append lands to the byte and reads clean under it.
        let t = Tmp::new();
        fs::write(t.log(), base.as_bytes()).unwrap();
        append_impl(&t.0, &t.log(), &second, true, l + n).unwrap();
        assert_eq!(fs::read(t.log()).unwrap().len() as u64, l + n, "exactly at the cap: written, not refused");
        assert!(read_log_with_cap(&t.log(), l + n).unwrap().is_clean(), "the result reads clean under the very same cap");
        // Err half: one byte of cap less refuses the whole append and changes nothing.
        let t2 = Tmp::new();
        fs::write(t2.log(), base.as_bytes()).unwrap();
        let e = append_impl(&t2.0, &t2.log(), &second, true, l + n - 1).unwrap_err();
        assert_eq!(e, AppendError::OverCap(l + n - 1));
        assert_eq!(e.to_string(), over_cap_msg(l + n - 1));
        assert_eq!(fs::read(t2.log()).unwrap(), base.as_bytes(), "byte-identical: nothing was appended");
    }

    #[test]
    fn ac5_213_append_record_accepts_exactly_to_the_cap_and_refuses_one_past() {
        let base = ev(Kind::Escalation, 1).encode().unwrap();
        let l = base.len() as u64;
        let second = rec(&ev(Kind::ReplanRequired, 2));
        let n = second.encode().unwrap().len() as u64;
        let t = Tmp::new();
        fs::write(t.log(), base.as_bytes()).unwrap();
        append_record_impl(&t.0, &t.log(), &second, l + n).unwrap();
        assert_eq!(fs::read(t.log()).unwrap().len() as u64, l + n);
        assert!(read_log_with_cap(&t.log(), l + n).unwrap().is_clean());
        let t2 = Tmp::new();
        fs::write(t2.log(), base.as_bytes()).unwrap();
        let e = append_record_impl(&t2.0, &t2.log(), &second, l + n - 1).unwrap_err();
        assert_eq!(e, AppendError::OverCap(l + n - 1));
        assert_eq!(e.to_string(), over_cap_msg(l + n - 1));
        assert_eq!(fs::read(t2.log()).unwrap(), base.as_bytes());
    }

    /// Burn run ids until the sequence part is at least 16 away from its next power of ten, so every id minted
    /// over the next handful of calls has one width: a self-issue payload (two lines carrying the fresh id) is
    /// then the same length call to call and its exact boundary can be pinned without guessing the id.
    fn stable_run_id_width() {
        loop {
            let seq: u64 = new_run_id().rsplit('-').next().unwrap().parse().unwrap();
            let mut next = 1u64;
            while next <= seq {
                next *= 10;
            }
            if next - seq >= 16 {
                return;
            }
        }
    }

    #[test]
    fn ac5_213_a_self_issued_append_under_run_accepts_exactly_to_the_cap_and_refuses_one_past() {
        stable_run_id_width();
        let base = ev(Kind::Escalation, 1).encode().unwrap();
        let l = base.len() as u64;
        let second = ev(Kind::ReplanRequired, 2);
        // Measure the two-line payload (run_issued + event) of a self-issue of `second`: with the id width
        // pinned, every self-issue of `second` in this window writes exactly n bytes.
        let probe = Tmp::new();
        append_under_run_impl(&probe.0, &probe.log(), &second, None, u64::MAX).unwrap();
        let n = fs::read(probe.log()).unwrap().len() as u64;
        assert_eq!(read_log(&probe.log()).unwrap().events.len(), 2, "the probe wrote issue + event");
        // Ok half: cap exactly L + n — BOTH lines land and the log still reads clean under that cap.
        let t = Tmp::new();
        fs::write(t.log(), base.as_bytes()).unwrap();
        append_under_run_impl(&t.0, &t.log(), &second, None, l + n).unwrap();
        assert_eq!(fs::read(t.log()).unwrap().len() as u64, l + n);
        assert!(read_log_with_cap(&t.log(), l + n).unwrap().is_clean());
        // Err half: one byte less refuses the WHOLE payload, so no orphan run_issued line is left behind.
        let t2 = Tmp::new();
        fs::write(t2.log(), base.as_bytes()).unwrap();
        let e = append_under_run_impl(&t2.0, &t2.log(), &second, None, l + n - 1).unwrap_err();
        assert!(matches!(e, AppendError::OverCap(_)), "{e}");
        assert_eq!(fs::read(t2.log()).unwrap(), base.as_bytes(), "no orphan run_issued line: byte-identical");
    }

    #[test]
    fn ac5_213_an_inherited_append_under_run_accepts_exactly_to_the_cap_and_refuses_one_past() {
        // The log already holds the run_issued line for "run-1" (L bytes); an inherited append adds exactly ONE line.
        let issue = Event {
            kind: Kind::RunIssued,
            ts_ms: 1,
            run_id: "run-1".to_string(),
            ticket: "t-1".to_string(),
            repo: "my-repo".to_string(),
            reason: REASON_RUN_ISSUED.to_string(),
            role: "executor".to_string(),
            model: "m-1".to_string(),
        }
        .encode()
        .unwrap();
        let l = issue.len() as u64;
        let second = ev(Kind::ReplanRequired, 2);
        let n = Event { run_id: "run-1".to_string(), ..second.clone() }.encode().unwrap().len() as u64;
        let t = Tmp::new();
        fs::write(t.log(), issue.as_bytes()).unwrap();
        append_under_run_impl(&t.0, &t.log(), &second, Some("run-1"), l + n).unwrap();
        assert_eq!(fs::read(t.log()).unwrap().len() as u64, l + n);
        assert!(read_log_with_cap(&t.log(), l + n).unwrap().is_clean());
        let t2 = Tmp::new();
        fs::write(t2.log(), issue.as_bytes()).unwrap();
        let e = append_under_run_impl(&t2.0, &t2.log(), &second, Some("run-1"), l + n - 1).unwrap_err();
        assert_eq!(e, AppendError::OverCap(l + n - 1));
        assert_eq!(fs::read(t2.log()).unwrap(), issue.as_bytes());
    }

    #[cfg(unix)]
    #[test]
    fn ac6_213_a_symlinked_log_is_measured_at_its_target_and_refused_at_the_cap() {
        let t = Tmp::new();
        // The TARGET (L bytes) plus the payload (n bytes) sits one byte past a tiny cap, so the append is
        // refused on the target's size. The link's own lstat size is its 7-byte relative target name, far under
        // the cap: measuring the GIVEN PATH instead of the opened handle would let the append through.
        let one = ev(Kind::Escalation, 1).encode().unwrap();
        let l = one.len() as u64;
        let second = ev(Kind::ReplanRequired, 2);
        let n = second.encode().unwrap().len() as u64;
        fs::write(t.log(), one.as_bytes()).unwrap();
        let link = t.0.join("link.jsonl");
        std::os::unix::fs::symlink("events.jsonl", &link).unwrap();
        let e = append_impl(&t.0, &link, &second, true, l + n - 1).unwrap_err();
        assert_eq!(e, AppendError::OverCap(l + n - 1), "the refusal is the cap, and the size is the target's");
        assert_eq!(fs::read(t.log()).unwrap(), one.as_bytes(), "the target is byte-identical");
        // Twin: one byte more of cap and the same append goes through the link onto the TARGET.
        let t2 = Tmp::new();
        fs::write(t2.log(), one.as_bytes()).unwrap();
        let link2 = t2.0.join("link.jsonl");
        std::os::unix::fs::symlink("events.jsonl", &link2).unwrap();
        append_impl(&t2.0, &link2, &second, true, l + n).unwrap();
        assert_eq!(read_log(&t2.log()).unwrap().events.len(), 2, "the bytes reached the target");
    }

    // ------------------------------------------------------------ the quarantined reasons

    #[test]
    fn quarantined_reason_orphan_round_trips() {
        let pairs = |reason: &str| {
            [
                ("ticket", Field::Str("t-1".to_string())),
                ("repo", Field::Str("r-1".to_string())),
                ("from", Field::Str("tmp/a".to_string())),
                ("to", Field::Str("t-1/r-1-1-1/i-1".to_string())),
                ("reason", Field::Str(reason.to_string())),
            ]
        };
        let t = Tmp::new();
        let rec = Record::build(Kind::Quarantined, 1, &pairs("orphan")).unwrap();
        append_record(&t.0, &t.log(), &rec).unwrap();
        let bytes = fs::read(t.log()).unwrap();
        assert_eq!(
            bytes,
            b"{\"v\":2,\"kind\":\"quarantined\",\"ts_ms\":1,\"ticket\":\"t-1\",\"repo\":\"r-1\",\"from\":\"tmp/a\",\"to\":\"t-1/r-1-1-1/i-1\",\"reason\":\"orphan\"}\n"
        );
        let r = read_log(&t.log()).unwrap();
        assert!(r.is_clean(), "{:?}", r.corrupt);
        assert_eq!(r.events, vec![rec]);
        assert_eq!(r.events[0].encode().unwrap().as_bytes(), &bytes[..]);
        // A reason outside the list is refused by the builder and by the reader, naming the key.
        let e = Record::build(Kind::Quarantined, 1, &pairs("bogus")).unwrap_err();
        assert!(e.starts_with("reason must be one of "), "{e}");
        let line = String::from_utf8(bytes).unwrap().replace("orphan", "bogus");
        let e = Record::decode(line.trim_end()).unwrap_err();
        assert!(e.starts_with("reason must be one of "), "{e}");
    }

    // ------------------------------------------------------------ the once-only record writer

    /// A `check_in` record for `ticket`: the kind the once-only tests key on.
    fn check_in(ticket: &str, steps: u64) -> Record {
        Record::build(
            Kind::CheckIn,
            7,
            &[("ticket", Field::Str(ticket.to_string())), ("repo", Field::Str("r".to_string())), ("steps", Field::Num(steps)), ("soft_limit", Field::Num(9))],
        )
        .unwrap()
    }

    /// `append_record_once` for a `check_in` record of `ticket`, with the writer's own error type.
    fn once(t: &Tmp, rec: Record, ticket: &str) -> Result<Option<Record>, AppendError> {
        append_record_once(&t.0, &t.log(), Kind::CheckIn, "ticket", ticket, || Ok(rec))
    }

    #[test]
    fn once_writes_the_first_record_and_hands_back_the_earlier_one_for_the_same_key() {
        let t = Tmp::new();
        assert_eq!(once(&t, check_in("t-1", 1), "t-1").unwrap(), None);
        let bytes = fs::read(t.log()).unwrap();
        assert_eq!(bytes, check_in("t-1", 1).encode().unwrap().as_bytes(), "a missing log reads as empty, so the line is written");
        // The same key again: nothing written, and the FIRST record comes back.
        let held = once(&t, check_in("t-1", 2), "t-1").unwrap().unwrap();
        assert_eq!(held, check_in("t-1", 1));
        assert_eq!(fs::read(t.log()).unwrap(), bytes, "byte-identical");
        // Another key is another line.
        assert_eq!(once(&t, check_in("t-2", 3), "t-2").unwrap(), None);
        assert_eq!(read_log(&t.log()).unwrap().events.len(), 2);
        // Twin: a record that does not encode is refused and writes no line.
        let mut bad = check_in("t-3", 4);
        bad.payload.clear();
        assert!(matches!(once(&t, bad, "t-3"), Err(AppendError::Invalid(_))));
        assert_eq!(read_log(&t.log()).unwrap().events.len(), 2);
    }

    #[test]
    fn once_builds_the_record_only_after_the_look_up_found_none() {
        let t = Tmp::new();
        let built = std::cell::Cell::new(0usize);
        let make = |steps: u64| {
            built.set(built.get() + 1);
            Ok::<_, AppendError>(check_in("t-1", steps))
        };
        assert_eq!(append_record_once(&t.0, &t.log(), Kind::CheckIn, "ticket", "t-1", || make(1)).unwrap(), None);
        assert_eq!(built.get(), 1, "no earlier record: the record is built and written");
        assert_eq!(append_record_once(&t.0, &t.log(), Kind::CheckIn, "ticket", "t-1", || make(2)).unwrap(), Some(check_in("t-1", 1)));
        assert_eq!(built.get(), 1, "an earlier record: none is built");
        // A record that does not encode, on a new log, writes no line, and the open has left the empty log there.
        let t = Tmp::new();
        let mut bad = check_in("t-3", 4);
        bad.payload.clear();
        assert!(matches!(once(&t, bad, "t-3"), Err(AppendError::Invalid(_))));
        assert_eq!(fs::read(t.log()).unwrap(), b"", "the empty log the open created");
        assert_eq!(read_log(&t.log()).unwrap().events.len(), 0);
    }

    #[test]
    fn once_refuses_a_corrupt_or_torn_log_and_writes_nothing() {
        let g = check_in("t-1", 1).encode().unwrap();
        let t = Tmp::new();
        fs::write(t.log(), format!("garbage\n{g}")).unwrap();
        assert!(matches!(once(&t, check_in("t-2", 1), "t-2"), Err(AppendError::Invalid(_))), "a corrupt log");
        assert_eq!(fs::read(t.log()).unwrap(), format!("garbage\n{g}").as_bytes());
        let t = Tmp::new();
        fs::write(t.log(), &g[..g.len() - 1]).unwrap();
        assert_eq!(once(&t, check_in("t-2", 1), "t-2").unwrap_err(), AppendError::TornTail);
        assert_eq!(fs::read(t.log()).unwrap(), &g.as_bytes()[..g.len() - 1]);
    }

    #[cfg(unix)]
    #[test]
    fn once_eight_threads_one_key_leave_one_line() {
        let t = Tmp::new();
        let barrier = Arc::new(std::sync::Barrier::new(8));
        let built = Arc::new(AtomicUsize::new(0));
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let (root, log, b, built) = (t.0.clone(), t.log(), barrier.clone(), Arc::clone(&built));
                std::thread::spawn(move || {
                    b.wait();
                    append_record_once(&root, &log, Kind::CheckIn, "ticket", "t-1", || {
                        built.fetch_add(1, Ordering::SeqCst);
                        Ok::<_, AppendError>(check_in("t-1", i as u64))
                    })
                    .unwrap()
                })
            })
            .collect();
        let mut written = 0;
        for h in handles {
            if h.join().unwrap().is_none() {
                written += 1;
            }
        }
        assert_eq!(written, 1, "one line between the eight");
        assert_eq!(built.load(Ordering::SeqCst), 1, "one record built between the eight");
        let r = read_log(&t.log()).unwrap();
        assert!(r.is_clean());
        assert_eq!(r.events.len(), 1);
    }
}
