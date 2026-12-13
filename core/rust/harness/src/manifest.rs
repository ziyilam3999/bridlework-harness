//! Resource manifest core (std only): the per-ticket append-only JSON Lines file that lists what a ticket owns.
//! One operation per line, compact, fixed key order, every key present, `v` (schema version) on every line.
//! Same LINE rules as the event log (`events.rs`): a final fragment with no trailing newline is a TORN TAIL, reported and
//! not parsed; a complete bad line is CORRUPTION and stops the read. The manifest's reader and writer differ from the
//! event log's (the event log locks no reader and cuts back no failed write): the writer appends under an exclusive lock, one
//! write per line, then `sync_all`, and refuses to append onto a torn tail (the cut of a torn tail is `cut_manifest_tail`,
//! the repair step `harness recover --apply` runs); a write that
//! fails part way (a short write, a write error, a failed sync) cuts back its own bytes before the lock is released, so
//! a later write to the same ticket is not refused for good (a cut back that fails says so) — init cuts back to an empty file and syncs the manifest dir
//! plus the parent of each folder level it made; a read opens the file for reading only and takes a shared lock first,
//! waiting for a writer up to `READ_LOCK_WAIT_MS` (10 s) and then refusing as busy, reading nothing.
//! On top of that the manifest adds a fence: the first line(s) name the ticket's roots (existing folders),
//! and every path entry must resolve inside one of them. The manifest file itself must live outside the roots, so removing
//! the roots never removes the record.

use crate::events::{copy_tail, token_ok, Cut, CutError, CutSeam, LineError, TailPark, TornTail};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Schema version written on every line and the only one this reader accepts.
pub const SCHEMA_VERSION: u64 = 1;
/// Largest accepted line in bytes, newline included. Keeps each append one small write.
pub const LINE_CAP: usize = 4096;
/// Largest accepted manifest file in bytes. A bigger file is refused as corrupt: fail closed, never an unbounded read.
pub const FILE_CAP: usize = 1024 * 1024;

// ---------------------------------------------------------------- line model

/// The classes a manifest entry can have: four path classes, one process class, one port class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Worktree,
    TempDir,
    Log,
    Evidence,
    Process,
    Port,
}

impl Class {
    pub const ALL: [Class; 6] =
        [Class::Worktree, Class::TempDir, Class::Log, Class::Evidence, Class::Process, Class::Port];

    pub fn as_str(&self) -> &'static str {
        match self {
            Class::Worktree => "worktree",
            Class::TempDir => "temp_dir",
            Class::Log => "log",
            Class::Evidence => "evidence",
            Class::Process => "process",
            Class::Port => "port",
        }
    }

    pub fn parse(s: &str) -> Option<Class> {
        Class::ALL.iter().copied().find(|c| c.as_str() == s)
    }

    /// The path classes carry `path` as their target; process and port carry `pid` / `port`.
    pub fn is_path(&self) -> bool {
        matches!(self, Class::Worktree | Class::TempDir | Class::Log | Class::Evidence)
    }

    /// EVIDENCE never leaves private state (P1B-10): only `Evidence` is not exportable. Any export or
    /// publish path over manifest entries must check this.
    pub fn exportable(self) -> bool {
        !matches!(self, Class::Evidence)
    }
}

/// One manifest line. Key order is fixed per shape (the schema file mirrors these sets).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// Written only by init, only before any other line. `path` is a resolved, existing folder, never `/`.
    Root { ticket: String, path: String, ts_ms: u64 },
    AddPath { ticket: String, id: String, class: Class, path: String, ts_ms: u64 },
    AddProcess { ticket: String, id: String, pid: u64, pid_start_ms: u64, ts_ms: u64 },
    AddPort { ticket: String, id: String, port: u64, ts_ms: u64 },
    /// Written only by `process start --timeout-ms`, right after the process line for that id and before
    /// its port line (#207). Reader rule: valid only for an id that is a LIVE `process` entry with no
    /// limit yet; anything else is corruption at that line. A `remove` of the id ends the limit.
    Limit {
        ticket: String,
        id: String,
        timeout_ms: u64,
        ts_ms: u64,
    },
    /// Written only by `process start --worker` (#3706), right after the process (and limit) line for that id.
    /// Reader rule: valid only for an id that is a LIVE `process` entry with no session yet. A `remove` of
    /// the id closes the session.
    Session {
        ticket: String,
        id: String,
        session_id: String,
        ts_ms: u64,
    },
    Remove {
        ticket: String,
        id: String,
        ts_ms: u64,
    },
}

const KEYS_ROOT: [&str; 5] = ["v", "op", "ticket", "path", "ts_ms"];
const KEYS_ADD_PATH: [&str; 7] = ["v", "op", "ticket", "id", "class", "path", "ts_ms"];
const KEYS_ADD_PROCESS: [&str; 8] = ["v", "op", "ticket", "id", "class", "pid", "pid_start_ms", "ts_ms"];
const KEYS_ADD_PORT: [&str; 7] = ["v", "op", "ticket", "id", "class", "port", "ts_ms"];
const KEYS_LIMIT: [&str; 6] = ["v", "op", "ticket", "id", "timeout_ms", "ts_ms"];
const KEYS_SESSION: [&str; 6] = ["v", "op", "ticket", "id", "session_id", "ts_ms"];
const KEYS_REMOVE: [&str; 5] = ["v", "op", "ticket", "id", "ts_ms"];

/// A path as it may be stored on a line: absolute, and holding no character that would need a JSON escape
/// (a path may legally contain spaces; it may not contain `"`, `\` or a control character).
pub fn path_ok(s: &str) -> bool {
    s.starts_with('/') && s.chars().all(|c| c >= ' ' && c != '"' && c != '\\')
}

impl Line {
    pub fn ticket(&self) -> &str {
        match self {
            Line::Root { ticket, .. }
            | Line::AddPath { ticket, .. }
            | Line::AddProcess { ticket, .. }
            | Line::AddPort { ticket, .. }
            | Line::Limit { ticket, .. }
            | Line::Session { ticket, .. }
            | Line::Remove { ticket, .. } => ticket,
        }
    }

    pub fn op(&self) -> &'static str {
        match self {
            Line::Root { .. } => "root",
            Line::AddPath { .. } | Line::AddProcess { .. } | Line::AddPort { .. } => "add",
            Line::Limit { .. } => "limit",
            Line::Session { .. } => "session",
            Line::Remove { .. } => "remove",
        }
    }

    /// The schema-file branch this shape mirrors, e.g. `add_temp_dir`.
    pub fn shape_id(&self) -> String {
        match self {
            Line::Root { .. } => "root".to_string(),
            Line::AddPath { class, .. } => format!("add_{}", class.as_str()),
            Line::AddProcess { .. } => "add_process".to_string(),
            Line::AddPort { .. } => "add_port".to_string(),
            Line::Limit { .. } => "limit".to_string(),
            Line::Session { .. } => "session".to_string(),
            Line::Remove { .. } => "remove".to_string(),
        }
    }

    /// The exact key set of this shape, in canonical order.
    pub fn keys(&self) -> &'static [&'static str] {
        match self {
            Line::Root { .. } => &KEYS_ROOT,
            Line::AddPath { .. } => &KEYS_ADD_PATH,
            Line::AddProcess { .. } => &KEYS_ADD_PROCESS,
            Line::AddPort { .. } => &KEYS_ADD_PORT,
            Line::Limit { .. } => &KEYS_LIMIT,
            Line::Session { .. } => &KEYS_SESSION,
            Line::Remove { .. } => &KEYS_REMOVE,
        }
    }

    fn validate(&self) -> Result<(), String> {
        match self {
            Line::Root { ticket, path, .. } => {
                if !token_ok(ticket) {
                    return Err("ticket must be a plain token (lowercase letters, digits, '-', '_', '.'; not empty, not '.' or '..')".to_string());
                }
                if !path_ok(path) {
                    return Err("root path must be absolute with no character that would need escaping".to_string());
                }
                if path == "/" {
                    return Err("root may not be /".to_string());
                }
            }
            Line::AddPath { ticket, id, class, path, .. } => {
                if !token_ok(ticket) || !token_ok(id) {
                    return Err("ticket and id must be plain tokens (lowercase letters, digits, '-', '_', '.')".to_string());
                }
                if !class.is_path() {
                    return Err(format!("class {} does not take a path", class.as_str()));
                }
                if !path_ok(path) {
                    return Err("path must be absolute with no character that would need escaping".to_string());
                }
            }
            Line::AddProcess { ticket, id, pid, .. } => {
                if !token_ok(ticket) || !token_ok(id) {
                    return Err("ticket and id must be plain tokens (lowercase letters, digits, '-', '_', '.')".to_string());
                }
                if *pid <= 1 {
                    return Err("pid must be an integer > 1 (signalling 0, 1 or a negative would hit a group or init)".to_string());
                }
            }
            Line::AddPort { ticket, id, port, .. } => {
                if !token_ok(ticket) || !token_ok(id) {
                    return Err("ticket and id must be plain tokens (lowercase letters, digits, '-', '_', '.')".to_string());
                }
                if *port < 1 || *port > 65535 {
                    return Err("port must be an integer in 1..65535".to_string());
                }
            }
            Line::Limit { ticket, id, timeout_ms, .. } => {
                if !token_ok(ticket) || !token_ok(id) {
                    return Err("ticket and id must be plain tokens (lowercase letters, digits, '-', '_', '.')".to_string());
                }
                if *timeout_ms < 1 {
                    return Err("timeout_ms must be an integer >= 1 (a 0 ms limit is already expired)".to_string());
                }
            }
            Line::Session {
                ticket,
                id,
                session_id,
                ..
            } => {
                if !token_ok(ticket) || !token_ok(id) {
                    return Err("ticket and id must be plain tokens (lowercase letters, digits, '-', '_', '.')".to_string());
                }
                if !crate::death::uuid_ok(session_id) {
                    return Err("session_id must be a lowercase uuid (8-4-4-4-12 hex)".to_string());
                }
            }
            Line::Remove { ticket, id, .. } => {
                if !token_ok(ticket) || !token_ok(id) {
                    return Err("ticket and id must be plain tokens (lowercase letters, digits, '-', '_', '.')".to_string());
                }
            }
        }
        Ok(())
    }

    /// Canonical line including the trailing newline. Refuses an invalid line and a line over the cap.
    pub fn encode(&self) -> Result<String, ManifestError> {
        self.validate().map_err(ManifestError::Invalid)?;
        let line = match self {
            Line::Root { ticket, path, ts_ms } => {
                format!("{{\"v\":{},\"op\":\"root\",\"ticket\":\"{ticket}\",\"path\":\"{path}\",\"ts_ms\":{ts_ms}}}\n", SCHEMA_VERSION)
            }
            Line::AddPath { ticket, id, class, path, ts_ms } => {
                format!(
                    "{{\"v\":{},\"op\":\"add\",\"ticket\":\"{ticket}\",\"id\":\"{id}\",\"class\":\"{}\",\"path\":\"{path}\",\"ts_ms\":{ts_ms}}}\n",
                    SCHEMA_VERSION,
                    class.as_str()
                )
            }
            Line::AddProcess { ticket, id, pid, pid_start_ms, ts_ms } => {
                format!(
                    "{{\"v\":{},\"op\":\"add\",\"ticket\":\"{ticket}\",\"id\":\"{id}\",\"class\":\"process\",\"pid\":{pid},\"pid_start_ms\":{pid_start_ms},\"ts_ms\":{ts_ms}}}\n",
                    SCHEMA_VERSION
                )
            }
            Line::AddPort { ticket, id, port, ts_ms } => {
                format!(
                    "{{\"v\":{},\"op\":\"add\",\"ticket\":\"{ticket}\",\"id\":\"{id}\",\"class\":\"port\",\"port\":{port},\"ts_ms\":{ts_ms}}}\n",
                    SCHEMA_VERSION
                )
            }
            Line::Limit { ticket, id, timeout_ms, ts_ms } => {
                format!(
                    "{{\"v\":{},\"op\":\"limit\",\"ticket\":\"{ticket}\",\"id\":\"{id}\",\"timeout_ms\":{timeout_ms},\"ts_ms\":{ts_ms}}}\n",
                    SCHEMA_VERSION
                )
            }
            Line::Session {
                ticket,
                id,
                session_id,
                ts_ms,
            } => {
                format!(
                    "{{\"v\":{},\"op\":\"session\",\"ticket\":\"{ticket}\",\"id\":\"{id}\",\"session_id\":\"{session_id}\",\"ts_ms\":{ts_ms}}}\n",
                    SCHEMA_VERSION
                )
            }
            Line::Remove { ticket, id, ts_ms } => {
                format!("{{\"v\":{},\"op\":\"remove\",\"ticket\":\"{ticket}\",\"id\":\"{id}\",\"ts_ms\":{ts_ms}}}\n", SCHEMA_VERSION)
            }
        };
        if line.len() > LINE_CAP {
            return Err(ManifestError::TooLong(line.len()));
        }
        Ok(line)
    }

    /// Strict decode of one line WITHOUT its newline: `v` first (a refusal names `v`), then `op`, then the exact key set of
    /// the shape `op` and `class` pick, every key present, no other key, no duplicate, right types, then `validate`.
    pub fn decode(line: &str) -> Result<Line, String> {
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
        let op = match get("op") {
            None => return Err("op missing".to_string()),
            Some(Val::Str(s))
                if s == "root" || s == "add" || s == "remove" || s == "limit" || s == "session" =>
            {
                s.as_str()
            }
            Some(Val::Str(s)) => return Err(format!("unknown op {s:?}")),
            Some(_) => return Err("op has the wrong type".to_string()),
        };
        let keys: &[&str] = if op == "add" {
            match get("class") {
                None => return Err("class missing".to_string()),
                Some(Val::Str(s)) => match s.as_str() {
                    "process" => &KEYS_ADD_PROCESS,
                    "port" => &KEYS_ADD_PORT,
                    c if Class::parse(c).map(|k| k.is_path()).unwrap_or(false) => &KEYS_ADD_PATH,
                    c => return Err(format!("unknown class {c:?}")),
                },
                Some(_) => return Err("class has the wrong type".to_string()),
            }
        } else if op == "root" {
            &KEYS_ROOT
        } else if op == "limit" {
            &KEYS_LIMIT
        } else if op == "session" {
            &KEYS_SESSION
        } else {
            &KEYS_REMOVE
        };
        for (k, _) in &pairs {
            if !keys.contains(&k.as_str()) {
                return Err(format!("unexpected key {k:?}"));
            }
        }
        for k in keys {
            if get(k).is_none() {
                return Err(format!("{k} missing"));
            }
        }
        let text = |k: &str| match get(k) {
            Some(Val::Str(s)) => Ok(s.clone()),
            _ => Err(format!("{k} has the wrong type")),
        };
        let num = |k: &str| match get(k) {
            Some(Val::Num(n)) => Ok(*n),
            _ => Err(format!("{k} has the wrong type")),
        };
        let ticket = text("ticket")?;
        let ts_ms = num("ts_ms")?;
        let line = match op {
            "root" => Line::Root { ticket, path: text("path")?, ts_ms },
            "add" => {
                let id = text("id")?;
                match get("class").and_then(|v| match v {
                    Val::Str(s) => Class::parse(s),
                    _ => None,
                }) {
                    Some(c) if c.is_path() => Line::AddPath { ticket, id, class: c, path: text("path")?, ts_ms },
                    Some(Class::Process) => Line::AddProcess {
                        ticket,
                        id,
                        pid: num("pid")?,
                        pid_start_ms: num("pid_start_ms")?,
                        ts_ms,
                    },
                    Some(Class::Port) => Line::AddPort { ticket, id, port: num("port")?, ts_ms },
                    _ => unreachable!("class was checked above"),
                }
            }
            // The `limit` op must be matched EXPLICITLY before the catch-all: the `_` arm builds a Remove,
            // so an unmatched new op would silently decode as a remove of its id.
            "limit" => Line::Limit {
                ticket,
                id: text("id")?,
                timeout_ms: num("timeout_ms")?,
                ts_ms,
            },
            "session" => Line::Session {
                ticket,
                id: text("id")?,
                session_id: text("session_id")?,
                ts_ms,
            },
            _ => Line::Remove {
                ticket,
                id: text("id")?,
                ts_ms,
            },
        };
        line.validate().map_err(|e| format!("line refused: {e}"))?;
        Ok(line)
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

    /// A string with no escapes: a stored path or token never needs one, so a backslash is refused outright.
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

// ---------------------------------------------------------------- state

/// What an entry points at: a stored resolved path, a pid (with its OS start time, so a reused pid can be told apart), or a port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Path(String),
    Process { pid: u64, pid_start_ms: u64 },
    Port(u64),
}

/// The limit a `limit` line attached to a live process entry (#207): the timeout and the `ts_ms` of the
/// line that recorded it (a wall clock that reads BEFORE that ts_ms is a detectable backward jump).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitRec {
    pub timeout_ms: u64,
    pub ts_ms: u64,
}

/// One live entry, in add order. `limit` is Some only for a process entry a `limit` line followed; a
/// `remove` of the id ends it (the entry, limit and all, leaves the live set).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub class: Class,
    pub target: Target,
    pub limit: Option<LimitRec>,
    /// Some only for a process entry a `session` line followed (#3706): the worker session id the supervisor minted.
    pub session: Option<String>,
}

/// The current state: the roots plus every `add` whose `id` has no later `remove`. Roots are not entries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct State {
    pub roots: Vec<String>,
    pub live: Vec<Entry>,
}

/// What a read found. `roots` and `live` are filled only when the file is clean.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestRead {
    pub lines: Vec<Line>,
    pub roots: Vec<String>,
    pub live: Vec<Entry>,
    pub torn_tail: Option<TornTail>,
    pub corrupt: Option<LineError>,
}

impl ManifestRead {
    pub fn is_clean(&self) -> bool {
        self.torn_tail.is_none() && self.corrupt.is_none()
    }
}

/// Walk the lines and fold them into a state, or name the line that breaks an invariant. A file that breaks one was not
/// written by this module's writer (which refuses all of these at write time), so a read reports it as corruption: fail closed.
fn build_state(numbered: &[(usize, Line)]) -> Result<State, (usize, String)> {
    let mut st = State::default();
    let mut seen_op = false;
    for (n, l) in numbered {
        match l {
            Line::Root { path, .. } => {
                if seen_op {
                    return Err((*n, "second init: a root line after another operation".to_string()));
                }
                st.roots.push(path.clone());
            }
            Line::AddPath { ticket: _, id, class, path, .. } => {
                if st.roots.is_empty() {
                    return Err((*n, "add before init".to_string()));
                }
                // Stored paths are resolved at write time and fenced; one outside every root is a fence break
                // by a writer this module did not produce: corruption on read, fail closed.
                if !inside_any_root(Path::new(path.as_str()), &st.roots) {
                    return Err((*n, format!("path {path} lies outside every root")));
                }
                if st.live.iter().any(|e| e.id == *id) {
                    return Err((*n, format!("duplicate live id {id:?}")));
                }
                if st.live.iter().any(|e| matches!(&e.target, Target::Path(p) if p == path)) {
                    return Err((*n, format!("the same path is listed twice live: {path}")));
                }
                st.live.push(Entry {
                    id: id.clone(),
                    class: *class,
                    target: Target::Path(path.clone()),
                    limit: None,
                    session: None,
                });
            }
            Line::AddProcess { ticket: _, id, pid, pid_start_ms, .. } => {
                if st.roots.is_empty() {
                    return Err((*n, "add before init".to_string()));
                }
                if st.live.iter().any(|e| e.id == *id) {
                    return Err((*n, format!("duplicate live id {id:?}")));
                }
                if st.live.iter().any(|e| matches!(&e.target, Target::Process { pid: p, .. } if p == pid)) {
                    return Err((*n, format!("the same pid is listed twice live: {pid}")));
                }
                st.live.push(Entry {
                    id: id.clone(),
                    class: Class::Process,
                    target: Target::Process { pid: *pid, pid_start_ms: *pid_start_ms },
                    limit: None,
                    session: None,
                });
            }
            Line::AddPort { ticket: _, id, port, .. } => {
                if st.roots.is_empty() {
                    return Err((*n, "add before init".to_string()));
                }
                if st.live.iter().any(|e| e.id == *id) {
                    return Err((*n, format!("duplicate live id {id:?}")));
                }
                if st.live.iter().any(|e| matches!(&e.target, Target::Port(p) if p == port)) {
                    return Err((*n, format!("the same port is listed twice live: {port}")));
                }
                st.live.push(Entry {
                    id: id.clone(),
                    class: Class::Port,
                    target: Target::Port(*port),
                    limit: None,
                    session: None,
                });
            }
            Line::Limit { ticket: _, id, timeout_ms, ts_ms } => {
                if st.roots.is_empty() {
                    return Err((*n, "limit before init".to_string()));
                }
                // The reader rule: a limit line is valid ONLY for an id that is a live PROCESS entry with
                // no limit yet; anything else was not written by this module's writer, so it is corruption.
                let Some(pos) = st.live.iter().position(|e| e.id == *id) else {
                    return Err((*n, format!("limit of an id that is not live: {id}")));
                };
                if !matches!(st.live[pos].target, Target::Process { .. }) {
                    return Err((*n, format!("limit for a non-process entry: {id}")));
                }
                if st.live[pos].limit.is_some() {
                    return Err((*n, format!("a second limit for live id {id}")));
                }
                st.live[pos].limit = Some(LimitRec { timeout_ms: *timeout_ms, ts_ms: *ts_ms });
            }
            Line::Session {
                ticket: _,
                id,
                session_id,
                ..
            } => {
                if st.roots.is_empty() {
                    return Err((*n, "session before init".to_string()));
                }
                let Some(pos) = st.live.iter().position(|e| e.id == *id) else {
                    return Err((*n, format!("session of an id that is not live: {id}")));
                };
                if !matches!(st.live[pos].target, Target::Process { .. }) {
                    return Err((*n, format!("session for a non-process entry: {id}")));
                }
                if st.live[pos].session.is_some() {
                    return Err((*n, format!("a second session for live id {id}")));
                }
                st.live[pos].session = Some(session_id.clone());
            }
            Line::Remove { ticket: _, id, .. } => {
                if st.roots.is_empty() {
                    return Err((*n, "remove before init".to_string()));
                }
                let Some(pos) = st.live.iter().position(|e| e.id == *id) else {
                    return Err((*n, format!("remove of an id that is not live: {id}")));
                };
                st.live.remove(pos);
            }
        }
        if !matches!(l, Line::Root { .. }) {
            seen_op = true;
        }
    }
    Ok(st)
}

/// Parse manifest bytes for `ticket`: every complete line must be a valid line OF that ticket (a differing `ticket` is
/// corruption). A final fragment with no newline is torn and never parsed, even when valid JSON. Corruption wins over a
/// torn tail: only the corrupt line is reported. When the bytes are clean the state is folded in as well; a line that breaks
/// a state invariant (an add before init, a duplicate live id, a remove of a dead id, ...) is reported as corruption.
pub fn parse_manifest(bytes: &[u8], ticket: &str) -> ManifestRead {
    let mut out = ManifestRead { lines: Vec::new(), roots: Vec::new(), live: Vec::new(), torn_tail: None, corrupt: None };
    if bytes.len() > FILE_CAP {
        out.corrupt = Some(LineError { line: 1, msg: format!("the file is {} bytes, over the {}-byte (1 MiB) cap", bytes.len(), FILE_CAP) });
        return out;
    }
    let mut numbered: Vec<(usize, Line)> = Vec::new();
    let mut start = 0usize;
    let mut line_no = 0usize;
    while let Some(off) = bytes[start..].iter().position(|b| *b == b'\n') {
        line_no += 1;
        let raw = &bytes[start..start + off];
        start += off + 1;
        let parsed = match std::str::from_utf8(raw) {
            Ok(s) => Line::decode(s),
            Err(_) => Err("invalid utf-8".to_string()),
        };
        match parsed {
            Ok(l) if l.ticket() == ticket => numbered.push((line_no, l)),
            Ok(l) => {
                out.lines = numbered.iter().map(|(_, l)| l.clone()).collect();
                out.corrupt = Some(LineError { line: line_no, msg: format!("ticket {} differs from the file's {}", l.ticket(), ticket) });
                return out;
            }
            Err(msg) => {
                out.lines = numbered.iter().map(|(_, l)| l.clone()).collect();
                out.corrupt = Some(LineError { line: line_no, msg });
                return out;
            }
        }
    }
    if start < bytes.len() {
        out.torn_tail = Some(TornTail { line: line_no + 1, bytes: bytes.len() - start });
    }
    out.lines = numbered.iter().map(|(_, l)| l.clone()).collect();
    match build_state(&numbered) {
        Ok(st) => {
            // N-a: `roots` and `live` are filled only when the file is clean — a torn tail carries no state,
            // so a later listing cannot print entries from a torn file by mistake.
            if out.torn_tail.is_none() {
                out.roots = st.roots;
                out.live = st.live;
            }
        }
        Err((line, msg)) => {
            out.corrupt = Some(LineError { line, msg });
            out.torn_tail = None; // corruption wins over a torn tail
        }
    }
    out
}

/// The manifest file of `ticket` under `dir`: `<dir>/<ticket>.jsonl`.
pub fn manifest_file(dir: &Path, ticket: &str) -> PathBuf {
    dir.join(format!("{ticket}.jsonl"))
}

/// How long a read waits for the writer's exclusive lock before refusing as busy, reading nothing. std has
/// no timed lock: the reader retries `try_lock_shared` on a short sleep until this limit. Writers keep
/// their unbounded wait for the lock; a limit for writers (and for the supervisor lock) is a later ticket.
const READ_LOCK_WAIT_MS: u64 = 10000;

/// Read a ticket's manifest. A missing or unreadable file is an `Err` (fail closed), never an empty manifest.
/// The file is opened for READING only (a missing file stays missing, a file the user can read but not write
/// still reads) and a shared lock is taken before the read, so a reader cannot meet a line a live writer has
/// not finished. A torn tail or corrupt line still present under the lock is reported exactly as before.
///
/// Calling this while holding a handle from `open_locked` returns busy after `READ_LOCK_WAIT_MS`: the lock
/// is per open handle, so a second handle — even in the same process — cannot get it.
pub fn read_manifest(dir: &Path, ticket: &str) -> Result<ManifestRead, String> {
    read_manifest_wait(dir, ticket, READ_LOCK_WAIT_MS)
}

/// The read itself, with the lock wait as a parameter: release code passes `READ_LOCK_WAIT_MS` and unit
/// tests pass a short one, so no switch exists in a release build.
fn read_manifest_wait(dir: &Path, ticket: &str, wait_ms: u64) -> Result<ManifestRead, String> {
    let file = manifest_file(dir, ticket);
    let mut f = File::open(&file).map_err(|e| format!("cannot read manifest {}: {}", file.display(), e.kind()))?;
    lock_shared_bounded(&f, &file, ticket, wait_ms)?;
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes).map_err(|e| format!("cannot read manifest {}: {}", file.display(), e.kind()))?;
    Ok(parse_manifest(&bytes, ticket))
}

/// Take the shared lock, retrying `try_lock_shared` on a short sleep until `wait_ms` passes. A reader that
/// has no lock when the limit passes reads nothing and returns a busy `Err` naming the ticket; a lock error
/// other than would-block is an `Err` at once, as for an unreadable file.
fn lock_shared_bounded(f: &File, file: &Path, ticket: &str, wait_ms: u64) -> Result<(), String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(wait_ms);
    loop {
        match f.try_lock_shared() {
            Ok(()) => return Ok(()),
            Err(std::fs::TryLockError::WouldBlock) => {
                if std::time::Instant::now() >= deadline {
                    return Err(format!(
                        "manifest of ticket {ticket} is busy: a writer held its lock past {wait_ms} ms; nothing was read"
                    ));
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(std::fs::TryLockError::Error(e)) => {
                return Err(format!("cannot lock manifest {}: {}", file.display(), e.kind()));
            }
        }
    }
}

// ---------------------------------------------------------------- paths and the fence

/// Resolve `p` the way entries are stored: an existing path canonicalizes; a missing one resolves through its nearest
/// existing ancestor (symlinks and `..` resolved on the part that exists), keeping the missing tail as-is.
///
/// The missing tail may hold plain names only. A `..` or `.` there is REFUSED, never dropped or folded: dropping one
/// stores a different path from the one the caller will create (so the caller's folder could land outside every root),
/// and folding it lexically is wrong across symlinks. The raw text is scanned, because `Path` itself hides interior `.`.
///
/// A symlink that does not resolve (its target is missing) is REFUSED, never treated as a missing path: the caller's
/// write would follow it, so what lands on disk is not the path that was checked against the roots. This is the rule
/// `events.rs::check_log_path` already uses: something that is THERE must canonicalize (B7).
pub fn resolve_for_manifest(p: &Path) -> Result<PathBuf, String> {
    // Something AT `p` must fully resolve: a dangling link at `p` itself (or under it) fails here instead of
    // passing as "missing" (B7, `events.rs`'s rule).
    if fs::symlink_metadata(p).is_ok() {
        return p.canonicalize().map_err(|_| format!("path {} does not resolve", p.display()));
    }
    if let Ok(c) = p.canonicalize() {
        return Ok(c);
    }
    let text = p.to_str().ok_or_else(|| format!("path {} is not utf-8", p.display()))?;
    let mut existing = PathBuf::new();
    let mut tail: Vec<&str> = Vec::new();
    for (i, seg) in text.split('/').enumerate() {
        if i == 0 && seg.is_empty() {
            existing.push("/"); // an absolute path starts at the root
            continue;
        }
        if seg.is_empty() {
            continue; // a doubled or trailing '/' names nothing
        }
        if !tail.is_empty() {
            if seg == "." || seg == ".." {
                return Err(format!(
                    "path {text} has a {seg:?} component after a part that does not exist yet; use a plain name (it could not be fenced faithfully)"
                ));
            }
            tail.push(seg);
            continue;
        }
        let next = existing.join(seg);
        if fs::symlink_metadata(&next).is_ok() {
            // something is at this component: it must resolve. A dangling link is refused, never taken into the
            // tail as a plain name — the caller's write would follow it outside every root (B7).
            if !next.exists() {
                return Err(format!("path {text} does not resolve"));
            }
            existing = next;
        } else if seg == "." || seg == ".." {
            // the OS could not resolve this prefix (an earlier part is missing or unreadable): fail closed
            return Err(format!("path {text} does not resolve"));
        } else {
            tail.push(seg);
        }
    }
    if existing.as_os_str().is_empty() {
        return Err(format!("path {text} does not resolve"));
    }
    let mut resolved = existing.canonicalize().map_err(|_| format!("path {text} does not resolve"))?;
    for name in &tail {
        resolved.push(name);
    }
    Ok(resolved)
}

/// The fence: `p` (already resolved) lies inside one of the roots (equal counts as inside).
fn inside_any_root(p: &Path, roots: &[String]) -> bool {
    roots.iter().any(|r| p.starts_with(Path::new(r.as_str())))
}

/// True when `dir` (which may not exist yet) would, once created, resolve inside one of `roots`: its nearest existing
/// ancestor already sits inside a root (a root always exists, so the nearest existing ancestor is at or below any root that
/// contains the final path). Unreadable means refuse: fail closed. A dangling link in the prefix is refused too (B7):
/// walking past it would answer for a different folder than the one that gets created once its target appears.
fn dir_inside_any_root(dir: &Path, roots: &[PathBuf]) -> bool {
    // A relative dir is answered for the current folder, so join it on before walking up; unreadable means refuse.
    let mut cur = if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(dir),
            Err(_) => return true,
        }
    };
    while !cur.exists() {
        // Something there that does not resolve (a dangling link) cannot be walked past either, for the same
        // reason (B7): refuse, fail closed.
        if fs::symlink_metadata(&cur).is_ok() {
            return true;
        }
        // A `..` in the missing part cannot be walked past honestly (`parent()` would drop it, so the answer would be
        // given for a different folder than the one that gets created): refuse, fail closed.
        if cur.file_name().is_none() {
            return true;
        }
        match cur.parent() {
            Some(p) => cur = p.to_path_buf(),
            None => break,
        }
    }
    match cur.canonicalize() {
        Ok(c) => roots.iter().any(|r| c.starts_with(r)),
        Err(_) => true,
    }
}

// ---------------------------------------------------------------- ownership

/// An ownership query. A path is owned when it equals, or lies inside, a live path entry (resolve it first). A pid or port is
/// owned when a live entry lists it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Query<'a> {
    Path(&'a Path),
    Pid(u64),
    Port(u64),
}

/// Answer an ownership query. Path comparison is component-wise on the stored resolved paths. A read that is not
/// clean (torn tail or corruption) owns NOTHING: the query itself fails closed, so a caller cannot forget to.
pub fn owns(read: &ManifestRead, q: Query<'_>) -> bool {
    if !read.is_clean() {
        return false;
    }
    match q {
        Query::Path(p) => read.live.iter().any(|e| match &e.target {
            Target::Path(s) => p.starts_with(Path::new(s.as_str())),
            _ => false,
        }),
        Query::Pid(pid) => read.live.iter().any(|e| matches!(&e.target, Target::Process { pid: p, .. } if *p == pid)),
        Query::Port(port) => read.live.iter().any(|e| matches!(&e.target, Target::Port(p) if *p == port)),
    }
}

// ---------------------------------------------------------------- operations

/// One operation to apply. `init` writes one root line per root; the rest append one line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op<'a> {
    Init { roots: &'a [PathBuf] },
    AddPath { id: &'a str, class: Class, path: &'a Path },
    AddProcess { id: &'a str, pid: u64, pid_start_ms: u64 },
    AddPort { id: &'a str, port: u64 },
    /// Library-only (#207): `harness manifest add` cannot write a limit line; only `process start
    /// --timeout-ms` does, under the supervisor lock, right after the process line.
    Limit {
        id: &'a str,
        timeout_ms: u64,
    },
    /// Library-only (#3706): only `process start --worker` writes a session line, under the supervisor lock.
    Session {
        id: &'a str,
        session_id: &'a str,
    },
    Remove {
        id: &'a str,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestError {
    /// The operation is refused; nothing was written.
    Invalid(String),
    TooLong(usize),
    /// The file is damaged (torn tail or corruption); a write refuses and changes nothing.
    Damaged { line: Option<usize>, msg: String },
    Io(String),
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ManifestError::Invalid(m) => write!(f, "manifest refused: {m}"),
            ManifestError::TooLong(n) => write!(f, "manifest refused: line is {n} bytes, over the {LINE_CAP}-byte cap"),
            ManifestError::Damaged { line: None, msg } => write!(f, "manifest is damaged (torn tail): {msg}; nothing was written"),
            ManifestError::Damaged { line: Some(n), msg } => write!(f, "manifest is corrupt at line {n}: {msg}; nothing was written"),
            ManifestError::Io(m) => write!(f, "manifest write failed: {m}"),
        }
    }
}

impl std::error::Error for ManifestError {}

#[cfg(test)]
thread_local! {
    static SYNC_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
thread_local! {
    /// Test-only fault seam for the durability paths: a short write, a failed file sync, a failed dir
    /// sync and a failed cut back cannot be forced on a real disk without filling it, and two hooks of the
    /// torn tail cut (`cut_manifest_tail`). Thread_local
    /// because unit tests run on parallel threads: a fault armed in one test must not fire in another.
    /// Each fault is one-shot.
    static SEAM: std::cell::RefCell<Seam> = std::cell::RefCell::new(Seam::default());
}

/// The hook run under the lock, between the compare of the park file and the cut; see `Seam::before_cut`.
#[cfg(test)]
type BeforeCut = Box<dyn FnOnce(&Path) + Send>;

/// The seam's state; see `SEAM`.
#[cfg(test)]
#[derive(Default)]
struct Seam {
    /// Make a write put only its first `k` bytes on disk and report `k`.
    short_write: Option<usize>,
    /// How many whole writes pass before `short_write` fires (init writes one line per root).
    short_write_skip: usize,
    /// Make the next file sync fail.
    fail_sync: bool,
    /// Make the next dir sync fail.
    fail_dir_sync: bool,
    /// Make the next cut back fail.
    fail_cut_back: bool,
    /// How many dir syncs have run.
    dir_syncs: usize,
    /// Make the read-back of the park file differ from the tail.
    wrong_readback: bool,
    /// Run under the lock, between the compare of the park file and the cut.
    before_cut: Option<BeforeCut>,
}

/// The test build's hooks of the torn tail cut; they consult `SEAM`.
#[cfg(test)]
struct CutHooks;

#[cfg(test)]
impl CutSeam for CutHooks {
    fn readback(&self, mut bytes: Vec<u8>) -> Vec<u8> {
        if SEAM.with(|s| std::mem::take(&mut s.borrow_mut().wrong_readback)) {
            if let Some(last) = bytes.last_mut() {
                *last ^= 1;
            }
        }
        bytes
    }

    fn before_cut(&self, file: &Path) {
        if let Some(f) = SEAM.with(|s| std::mem::take(&mut s.borrow_mut().before_cut)) {
            f(file);
        }
    }
}

#[cfg(test)]
impl Seam {
    /// The short-write fault of the next write, honouring `short_write_skip`.
    fn take_short_write(&mut self) -> Option<usize> {
        if self.short_write_skip > 0 {
            self.short_write_skip -= 1;
            return None;
        }
        self.short_write.take()
    }
}

fn sync(f: &File) -> std::io::Result<()> {
    #[cfg(test)]
    {
        if SEAM.with(|s| std::mem::take(&mut s.borrow_mut().fail_sync)) {
            return Err(std::io::Error::other("sync failed (test seam)"));
        }
    }
    #[cfg(test)]
    SYNC_CALLS.with(|c| c.set(c.get() + 1));
    f.sync_all()
}

/// Open the folder and sync it, so an entry created inside it (the manifest file, a new folder level)
/// is on disk. A folder that cannot be opened or synced is an `Err`.
fn sync_dir(p: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    {
        let fail = SEAM.with(|s| {
            let mut b = s.borrow_mut();
            b.dir_syncs += 1;
            std::mem::take(&mut b.fail_dir_sync)
        });
        if fail {
            return Err(std::io::Error::other("dir sync failed (test seam)"));
        }
    }
    File::open(p)?.sync_all()
}

/// Which step of `cut_back_locked` failed: the `set_len` itself (`Cut`), or the `sync` after it (`SyncAfterCut`).
enum CutBackError {
    Cut(String),
    SyncAfterCut(String),
}

/// Cut the file back to `keep` bytes: the length it held when this call's lock was taken, before this
/// call wrote. Runs before the lock is released and removes only bytes this call wrote, so when it succeeds what later
/// writers and readers see is either the whole new line or the bytes that were there before.
fn cut_back_locked(f: &mut File, keep: u64) -> Result<(), CutBackError> {
    #[cfg(test)]
    {
        if SEAM.with(|s| std::mem::take(&mut s.borrow_mut().fail_cut_back)) {
            return Err(CutBackError::Cut("cut back failed (test seam)".to_string()));
        }
    }
    f.set_len(keep).map_err(|e| CutBackError::Cut(e.kind().to_string()))?;
    sync(f).map_err(|e| CutBackError::SyncAfterCut(e.kind().to_string()))?;
    Ok(())
}

/// Open the manifest file with the exclusive lock taken FIRST: read, validate and append are ONE critical
/// section, so two writers cannot both validate against the same stale read and both append (B5). `creating`
/// is set only by init, the one operation allowed to make the file; every other op opens an existing file,
/// so a missing manifest is refused having created nothing.
///
/// While a handle from here is held, calling `read_manifest` on the same file returns busy after
/// `READ_LOCK_WAIT_MS`: the lock is per open handle, so a second handle in the same process cannot get it.
fn open_locked(file: &Path, ticket: &str, creating: bool) -> Result<File, ManifestError> {
    let io = |e: std::io::Error| ManifestError::Io(e.kind().to_string());
    let f = OpenOptions::new()
        .read(true)
        .append(true)
        .create(creating)
        .open(file)
        .map_err(|e| match (!creating, e.kind()) {
            (true, std::io::ErrorKind::NotFound) => {
                ManifestError::Invalid(format!("no manifest for ticket {ticket}; run init first"))
            }
            _ => io(e),
        })?;
    f.lock().map_err(|e| ManifestError::Io(e.to_string()))?;
    Ok(f)
}

/// Read the whole file through the locked handle. `parse_manifest`'s final-fragment rule subsumes the old
/// last-byte check: bytes that do not end in `\n` are a torn tail and refuse the write.
fn read_locked(f: &mut File) -> Result<Vec<u8>, ManifestError> {
    let io = |e: std::io::Error| ManifestError::Io(e.kind().to_string());
    let mut bytes = Vec::new();
    f.seek(SeekFrom::Start(0)).map_err(io)?;
    f.read_to_end(&mut bytes).map_err(io)?;
    Ok(bytes)
}

/// The write-side damage rules, applied to bytes read under the lock: a corrupt line or a torn tail refuses
/// the write unchanged, and a clean read with no roots is a file that exists but holds no init (an init that
/// crashed between create and write leaves a 0-byte file): appending would corrupt it for good, so refuse.
fn validate_for_write(bytes: &[u8], ticket: &str) -> Result<ManifestRead, ManifestError> {
    let r = parse_manifest(bytes, ticket);
    if let Some(c) = &r.corrupt {
        return Err(ManifestError::Damaged { line: Some(c.line), msg: c.msg.clone() });
    }
    if let Some(t) = &r.torn_tail {
        return Err(ManifestError::Damaged { line: None, msg: format!("torn tail at line {} ({} bytes)", t.line, t.bytes) });
    }
    if r.roots.is_empty() {
        return Err(ManifestError::Invalid(format!("no manifest for ticket {ticket}; run init first")));
    }
    Ok(r)
}

/// Append one encoded line through the already-locked handle: ONE write of the whole line, then `sync_all`.
/// `keep` is the file's length as read under the lock; a write that fails part way is cut back to it.
/// Success means the line is on disk.
fn append_locked(f: &mut File, line: &Line, keep: u64) -> Result<(), ManifestError> {
    let text = line.encode()?;
    write_text_locked(f, &text, keep)
}

/// Write one already-encoded line and sync it. `keep` is the file's length as read under the lock before
/// this call wrote. A write that fails part way — a short write, a write error, a failed sync after a full
/// write — is cut back to `keep` before the lock is released, so the file is byte-identical to the bytes
/// read under the lock and a later write to the same ticket is not refused for good. A cut back that
/// itself fails says so: after a short write the file may hold a torn tail (the next write refuses as
/// damaged); after a failed sync the whole line may be on disk (it reads as live); both need a check by hand.
fn write_text_locked(f: &mut File, text: &str, keep: u64) -> Result<(), ManifestError> {
    let io = |e: std::io::Error| ManifestError::Io(e.kind().to_string());
    let torn_text = |what: &str| {
        ManifestError::Io(format!(
            "{what}; cutting the bytes this call wrote back failed: the file may hold a torn tail or the whole line and needs a check by hand"
        ))
    };
    #[cfg(test)]
    let short = SEAM.with(|s| s.borrow_mut().take_short_write());
    #[cfg(not(test))]
    let short: Option<usize> = None;
    let attempted: Result<usize, std::io::Error> = match short {
        Some(k) => f.write(&text.as_bytes()[..k.min(text.len())]),
        None => f.write(text.as_bytes()),
    };
    match attempted {
        Ok(n) if n == text.len() => {}
        Ok(_) => {
            return match cut_back_locked(f, keep) {
                Ok(()) => Err(ManifestError::Io("short write".to_string())),
                Err(_) => Err(torn_text("short write")),
            };
        }
        Err(e) => {
            return match cut_back_locked(f, keep) {
                Ok(()) => Err(io(e)),
                Err(_) => Err(torn_text("write error")),
            };
        }
    }
    if let Err(e) = sync(f) {
        return match cut_back_locked(f, keep) {
            Ok(()) => Err(io(e)),
            Err(_) => Err(ManifestError::Io(
                "sync failed, and cutting the line this call wrote back failed: the whole line may be on disk and reads as live; it needs a check by hand".to_string(),
            )),
        };
    }
    Ok(())
}

/// The write half of init, for roots already validated and resolved. Every root line is encoded BEFORE anything is
/// created or written (N-f), so an over-long or invalid later root returns its error with nothing on disk. The dir is
/// resolved before the first write, so a resolve failure cannot land after one. A write or dir sync that fails after
/// the first write was attempted cuts the file back to 0 bytes — what a crash between create and write leaves today —
/// so a fresh init of the same roots then succeeds; a cut back that fails says so. After the lines are synced the
/// manifest dir is synced, and so is the parent of each folder level this init created (create_dir_all can make
/// several levels).
fn write_init(dir: &Path, ticket: &str, resolved: &[PathBuf], ts_ms: u64) -> Result<(), ManifestError> {
    let lines: Vec<String> = resolved
        .iter()
        .map(|r| Line::Root { ticket: ticket.to_string(), path: r.to_string_lossy().into_owned(), ts_ms }.encode())
        .collect::<Result<_, _>>()?;
    // How many levels of `dir` are missing: each level create_dir_all makes is synced in its parent afterwards.
    let missing = missing_levels(dir);
    fs::create_dir_all(dir).map_err(|e| ManifestError::Io(e.kind().to_string()))?;
    // Resolved before the lock and the writes: this failure comes with no line on disk.
    let abs = dir.canonicalize().map_err(|e| ManifestError::Io(e.kind().to_string()))?;
    // ONE critical section (B5): the lock is taken first, then the empty-file check runs on bytes read
    // through the locked handle, so two concurrent inits of one fresh manifest leave exactly one.
    let mut f = open_locked(&manifest_file(dir, ticket), ticket, true)?;
    if !read_locked(&mut f)?.is_empty() {
        return Err(ManifestError::Invalid("second init: the manifest already holds lines".to_string()));
    }
    for text in &lines {
        // init's cut back target is 0: the empty-file check above proved the file held 0 bytes, so only this call's bytes are cut.
        write_text_locked(&mut f, text, 0)?;
    }
    sync_init_dir(&abs, &mut f)?;
    let mut lvl = abs.as_path();
    for _ in 0..missing {
        let Some(parent) = lvl.parent() else { break };
        sync_init_dir(parent, &mut f)?;
        lvl = parent;
    }
    Ok(())
}

/// One init dir sync: a dir that cannot be opened or synced fails init after the file is cut back to 0 bytes;
/// a cut back that also fails says so, keeping the dir sync cause.
fn sync_init_dir(p: &Path, f: &mut File) -> Result<(), ManifestError> {
    sync_dir(p).map_err(|e| {
        let cause = format!("cannot sync dir {}: {}", p.display(), e.kind());
        match cut_back_locked(f, 0) {
            Ok(()) => ManifestError::Io(cause),
            Err(_) => ManifestError::Io(format!(
                "{cause}; cutting the init lines back failed: the file may still hold the init lines and needs a check by hand"
            )),
        }
    })
}

/// How many trailing levels of `dir` do not exist yet (0 when `dir` exists). A relative `dir` is joined
/// onto the current folder first, so the walk stops at the folder create_dir_all counts from.
fn missing_levels(dir: &Path) -> usize {
    let joined = if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(dir),
            Err(_) => dir.to_path_buf(),
        }
    };
    let mut cur = joined.as_path();
    let mut n = 0;
    while !cur.exists() {
        n += 1;
        match cur.parent() {
            Some(p) if p != cur => cur = p,
            _ => return n,
        }
    }
    n
}

/// Validate one root for init: absolute, existing, a directory, not `/`; return it resolved.
fn resolve_root(root: &Path) -> Result<PathBuf, ManifestError> {
    let bad = |m: &str| ManifestError::Invalid(m.to_string());
    if !root.is_absolute() {
        return Err(bad(&format!("root {} is not absolute", root.display())));
    }
    let resolved = root.canonicalize().map_err(|_| bad(&format!("root {} does not resolve", root.display())))?;
    if resolved == Path::new("/") {
        return Err(bad("root may not be /"));
    }
    if !resolved.is_dir() {
        return Err(bad(&format!("root {} is not a directory", root.display())));
    }
    let s = resolved.to_str().ok_or_else(|| bad("root resolves to a path that is not utf-8"))?;
    if !path_ok(s) {
        return Err(bad("root resolves to a path holding a character that would need escaping"));
    }
    Ok(resolved)
}

/// Apply one operation. Every refusal leaves the file byte-identical; success means the line(s) are on disk.
pub fn apply(dir: &Path, ticket: &str, op: &Op, ts_ms: u64) -> Result<(), ManifestError> {
    if !token_ok(ticket) {
        return Err(ManifestError::Invalid("ticket must be a plain token (lowercase letters, digits, '-', '_', '.'; not empty, not '.' or '..')".to_string()));
    }
    match op {
        Op::Init { roots } => {
            if roots.is_empty() {
                return Err(ManifestError::Invalid("init needs at least one --root".to_string()));
            }
            let resolved: Vec<PathBuf> = roots.iter().map(|r| resolve_root(r)).collect::<Result<_, _>>()?;
            // The record must survive removal of the roots, so the manifest file may not live inside one of them.
            if dir_inside_any_root(dir, &resolved) {
                return Err(ManifestError::Invalid(
                    "the manifest dir resolves inside one of the ticket's roots; the record must survive removal of the roots".to_string(),
                ));
            }
            write_init(dir, ticket, &resolved, ts_ms)
        }
        Op::AddPath { id, class, path } => {
            if !token_ok(id) {
                return Err(ManifestError::Invalid("id must be a plain token (lowercase letters, digits, '-', '_', '.')".to_string()));
            }
            if !class.is_path() {
                return Err(ManifestError::Invalid(format!("class {} does not take a path", class.as_str())));
            }
            if !path.is_absolute() {
                return Err(ManifestError::Invalid(format!("path {} is not absolute", path.display())));
            }
            let orig = path.to_str().ok_or_else(|| ManifestError::Invalid("path is not utf-8".to_string()))?;
            if !path_ok(orig) {
                return Err(ManifestError::Invalid("path holds a character that would need escaping, or is not absolute".to_string()));
            }
            let resolved = resolve_for_manifest(path).map_err(ManifestError::Invalid)?;
            let stored = resolved.to_str().ok_or_else(|| ManifestError::Invalid("the resolved path is not utf-8".to_string()))?;
            if !path_ok(stored) {
                return Err(ManifestError::Invalid("the resolved path holds a character that would need escaping".to_string()));
            }
            // every file-state check runs inside the critical section (B5)
            let mut f = open_locked(&manifest_file(dir, ticket), ticket, false)?;
            let bytes = read_locked(&mut f)?;
            let r = validate_for_write(&bytes, ticket)?;
            if r.live.iter().any(|e| e.id == *id) {
                return Err(ManifestError::Invalid(format!("duplicate live id {id:?}")));
            }
            if !inside_any_root(&resolved, &r.roots) {
                return Err(ManifestError::Invalid(format!("path {} resolves outside every root", stored)));
            }
            if r.live.iter().any(|e| matches!(&e.target, Target::Path(p) if p == stored)) {
                return Err(ManifestError::Invalid(format!("the same path is listed twice live: {stored}")));
            }
            append_locked(&mut f, &Line::AddPath {
                ticket: ticket.to_string(),
                id: id.to_string(),
                class: *class,
                path: stored.to_string(),
                ts_ms,
            }, bytes.len() as u64)
        }
        Op::AddProcess { id, pid, pid_start_ms } => {
            if !token_ok(id) {
                return Err(ManifestError::Invalid("id must be a plain token (lowercase letters, digits, '-', '_', '.')".to_string()));
            }
            if *pid <= 1 {
                return Err(ManifestError::Invalid("pid must be an integer > 1 (signalling 0, 1 or a negative would hit a group or init)".to_string()));
            }
            let mut f = open_locked(&manifest_file(dir, ticket), ticket, false)?;
            let bytes = read_locked(&mut f)?;
            let r = validate_for_write(&bytes, ticket)?;
            if r.live.iter().any(|e| e.id == *id) {
                return Err(ManifestError::Invalid(format!("duplicate live id {id:?}")));
            }
            if r.live.iter().any(|e| matches!(&e.target, Target::Process { pid: p, .. } if p == pid)) {
                return Err(ManifestError::Invalid(format!("the same pid is listed twice live: {pid}")));
            }
            append_locked(&mut f, &Line::AddProcess {
                ticket: ticket.to_string(),
                id: id.to_string(),
                pid: *pid,
                pid_start_ms: *pid_start_ms,
                ts_ms,
            }, bytes.len() as u64)
        }
        Op::AddPort { id, port } => {
            if !token_ok(id) {
                return Err(ManifestError::Invalid("id must be a plain token (lowercase letters, digits, '-', '_', '.')".to_string()));
            }
            if *port < 1 || *port > 65535 {
                return Err(ManifestError::Invalid("port must be an integer in 1..65535".to_string()));
            }
            let mut f = open_locked(&manifest_file(dir, ticket), ticket, false)?;
            let bytes = read_locked(&mut f)?;
            let r = validate_for_write(&bytes, ticket)?;
            if r.live.iter().any(|e| e.id == *id) {
                return Err(ManifestError::Invalid(format!("duplicate live id {id:?}")));
            }
            if r.live.iter().any(|e| matches!(&e.target, Target::Port(p) if p == port)) {
                return Err(ManifestError::Invalid(format!("the same port is listed twice live: {port}")));
            }
            append_locked(&mut f, &Line::AddPort {
                ticket: ticket.to_string(),
                id: id.to_string(),
                port: *port,
                ts_ms,
            }, bytes.len() as u64)
        }
        Op::Limit { id, timeout_ms } => {
            if !token_ok(id) {
                return Err(ManifestError::Invalid("id must be a plain token (lowercase letters, digits, '-', '_', '.')".to_string()));
            }
            if *timeout_ms < 1 {
                return Err(ManifestError::Invalid("timeout_ms must be an integer >= 1 (a 0 ms limit is already expired)".to_string()));
            }
            let mut f = open_locked(&manifest_file(dir, ticket), ticket, false)?;
            let bytes = read_locked(&mut f)?;
            let r = validate_for_write(&bytes, ticket)?;
            // The writer mirrors the reader rule, so the sheet it wrote can never read back as corrupt.
            let Some(e) = r.live.iter().find(|e| e.id == *id) else {
                return Err(ManifestError::Invalid(format!("limit of an id that is not live: {id}")));
            };
            if !matches!(e.target, Target::Process { .. }) {
                return Err(ManifestError::Invalid(format!("limit for a non-process entry: {id}")));
            }
            if e.limit.is_some() {
                return Err(ManifestError::Invalid(format!("a second limit for live id {id}")));
            }
            append_locked(&mut f, &Line::Limit {
                ticket: ticket.to_string(),
                id: id.to_string(),
                timeout_ms: *timeout_ms,
                ts_ms,
            }, bytes.len() as u64)
        }
        Op::Session { id, session_id } => {
            if !token_ok(id) {
                return Err(ManifestError::Invalid(
                    "id must be a plain token (lowercase letters, digits, '-', '_', '.')"
                        .to_string(),
                ));
            }
            if !crate::death::uuid_ok(session_id) {
                return Err(ManifestError::Invalid(
                    "session_id must be a lowercase uuid (8-4-4-4-12 hex)".to_string(),
                ));
            }
            let mut f = open_locked(&manifest_file(dir, ticket), ticket, false)?;
            let bytes = read_locked(&mut f)?;
            let r = validate_for_write(&bytes, ticket)?;
            let Some(e) = r.live.iter().find(|e| e.id == *id) else {
                return Err(ManifestError::Invalid(format!(
                    "session of an id that is not live: {id}"
                )));
            };
            if !matches!(e.target, Target::Process { .. }) {
                return Err(ManifestError::Invalid(format!(
                    "session for a non-process entry: {id}"
                )));
            }
            if e.session.is_some() {
                return Err(ManifestError::Invalid(format!(
                    "a second session for live id {id}"
                )));
            }
            append_locked(
                &mut f,
                &Line::Session {
                    ticket: ticket.to_string(),
                    id: id.to_string(),
                    session_id: session_id.to_string(),
                    ts_ms,
                },
                bytes.len() as u64,
            )
        }
        Op::Remove { id } => {
            if !token_ok(id) {
                return Err(ManifestError::Invalid("id must be a plain token (lowercase letters, digits, '-', '_', '.')".to_string()));
            }
            let mut f = open_locked(&manifest_file(dir, ticket), ticket, false)?;
            let bytes = read_locked(&mut f)?;
            let r = validate_for_write(&bytes, ticket)?;
            if !r.live.iter().any(|e| e.id == *id) {
                return Err(ManifestError::Invalid(format!("remove of an id that is not live: {id}")));
            }
            append_locked(&mut f, &Line::Remove { ticket: ticket.to_string(), id: id.to_string(), ts_ms }, bytes.len() as u64)
        }
    }
}

// ---------------------------------------------------------------- the torn tail cut (harness recover --apply)

/// Cut the raw torn tail of the manifest of `ticket` under `dir`: the repair step `harness recover --apply`
/// runs. The tail and its length are not given: the file is read again under the lock. It opens the manifest
/// with no link follow and checks the handle (`events::open_for_cut`), then takes the exclusive lock a
/// writer of this module takes, with a bounded wait (`Busy`: nothing written). Under the lock the file is
/// read and classified again: clean is `Clean`, a complete bad line or a file over the cap is `Corrupt`, a
/// tail that decodes as a whole line of this ticket is `WholeRecord`; the three cut nothing and make no park
/// file. A file that holds a fragment and no complete line is refused (`FragmentOnly`): the cut would leave
/// no root line. A raw tail is copied to `<park folder>/manifest-<ts_ms>.frag` (`events::copy_tail`), the
/// handle's length is read again and, equal to the length read, the tail is cut back (`cut_back_locked`).
pub fn cut_manifest_tail(dir: &Path, ticket: &str, park: &mut TailPark, ts_ms: u64) -> Result<Cut, CutError> {
    cut_manifest_tail_wait(dir, ticket, park, ts_ms, READ_LOCK_WAIT_MS)
}

/// `cut_manifest_tail` with the lock wait as a parameter: the command passes `READ_LOCK_WAIT_MS` and unit
/// tests pass a short one, so no switch exists in a release build.
fn cut_manifest_tail_wait(dir: &Path, ticket: &str, park: &mut TailPark, ts_ms: u64, wait_ms: u64) -> Result<Cut, CutError> {
    if !token_ok(ticket) {
        return Err(CutError::Invalid("ticket must be a plain token (lowercase letters, digits, '-', '_', '.'; not empty, not '.' or '..')".to_string()));
    }
    let io = |what: &str, e: std::io::Error| CutError::Copy(format!("the manifest {what} ({})", e.kind()));
    let file = manifest_file(dir, ticket);
    let mut f = crate::events::open_for_cut(&file, "file")?;
    crate::events::lock_for_cut(&f, wait_ms)?;
    let mut bytes = Vec::new();
    (&mut f).take(FILE_CAP as u64 + 1).read_to_end(&mut bytes).map_err(|e| io("cannot be read under the lock", e))?;
    if bytes.len() > FILE_CAP {
        return Ok(Cut::Corrupt);
    }
    let r = parse_manifest(&bytes, ticket);
    if r.corrupt.is_some() {
        return Ok(Cut::Corrupt);
    }
    let Some(t) = r.torn_tail else { return Ok(Cut::Clean) };
    if t.bytes == bytes.len() {
        return Err(CutError::FragmentOnly);
    }
    let tail = &bytes[bytes.len() - t.bytes..];
    if std::str::from_utf8(tail).ok().and_then(|s| Line::decode(s).ok()).is_some_and(|l| l.ticket() == ticket) {
        return Ok(Cut::WholeRecord);
    }
    let dest = park.file("manifest", ts_ms)?;
    #[cfg(test)]
    let seam: &dyn CutSeam = &CutHooks;
    #[cfg(not(test))]
    let seam: &dyn CutSeam = &crate::events::NoSeam;
    copy_tail(tail, &dest, seam)?;
    seam.before_cut(&file);
    if f.metadata().map_err(|e| io("cannot be measured under the lock", e))?.len() != bytes.len() as u64 {
        return Err(CutError::Copy("the manifest changed length under the lock".to_string()));
    }
    cut_back_locked(&mut f, (bytes.len() - t.bytes) as u64).map_err(|e| match e {
        CutBackError::Cut(m) => CutError::Copy(format!("the manifest could not be cut ({m})")),
        CutBackError::SyncAfterCut(m) => CutError::SyncAfterCut(m),
    })?;
    Ok(Cut::Cut)
}

// ---------------------------------------------------------------- pid identity

/// The OS start time of `pid` in ms since the epoch, read std-only: on Linux from `/proc` (`stat` field 22 plus the boot
/// time in `/proc/stat`; `CLK_TCK` is the userspace default 100); elsewhere from the system `ps` (`etime`, the elapsed
/// time, subtracted from the wall clock). A pid whose start time cannot be read is refused.
pub fn process_start_ms(pid: u64) -> Result<u64, String> {
    if pid <= 1 {
        return Err(format!("pid {pid} is not a process start time that can be read"));
    }

    #[cfg(target_os = "linux")]
    {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).map_err(|_| format!("cannot read /proc/{pid}/stat"))?;
        let after_paren = stat.rsplit_once(')').map(|(_, r)| r).ok_or("stat has no command field")?;
        let fields: Vec<&str> = after_paren.split_whitespace().collect();
        // fields[0] is stat field 3 (state); starttime is field 22, so index 22 - 3 = 19.
        let ticks: u64 = fields.get(19).ok_or("stat has no starttime field")?.parse().map_err(|_| "starttime is not an integer")?;
        let btime = fs::read_to_string("/proc/stat")
            .map_err(|_| "cannot read /proc/stat".to_string())?
            .lines()
            .find_map(|l| l.strip_prefix("btime "))
            .ok_or("no btime in /proc/stat")?
            .trim()
            .parse::<u64>()
            .map_err(|_| "btime is not an integer")?;
        // CLK_TCK is 100 on every mainstream Linux userspace; the value is identity metadata, not a clock.
        Ok(btime * 1000 + ticks * 1000 / 100)
    }

    #[cfg(not(target_os = "linux"))]
    {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| "clock is before the epoch".to_string())?
            .as_millis() as u64;
        let out = std::process::Command::new("/bin/ps")
            .arg("-o")
            .arg("etime=")
            .arg("-p")
            .arg(pid.to_string())
            .output()
            .map_err(|e| format!("cannot run ps: {e}"))?;
        if !out.status.success() {
            return Err(format!("ps does not know pid {pid}"));
        }
        let et = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if et.is_empty() {
            return Err(format!("ps returned no start time for pid {pid}"));
        }
        // `etime` prints [[dd-]hh:]mm:ss, sometimes with a fractional second; only whole seconds are knowable.
        let main = et.split('.').next().unwrap_or(&et);
        let (days, time) = match main.split_once('-') {
            Some((d, r)) => (d.trim().parse::<u64>().map_err(|_| format!("cannot parse ps etime {et:?}"))?, r),
            None => (0, main),
        };
        let parts: Vec<u64> = time
            .split(':')
            .map(|p| p.trim().parse::<u64>().map_err(|_| format!("cannot parse ps etime {et:?}")))
            .collect::<Result<_, _>>()?;
        let secs = match parts.as_slice() {
            [mm, ss] => days * 86400 + mm * 60 + ss,
            [hh, mm, ss] => days * 86400 + hh * 3600 + mm * 60 + ss,
            _ => return Err(format!("cannot parse ps etime {et:?}")),
        };
        now.checked_sub(secs * 1000).ok_or_else(|| "the clock is before the process start".to_string())
    }
}


// ---------------------------------------------------------------- process age (#207)

/// The first field of a `/proc/uptime` text as exact integer ms, with no float. Only the kernel shape is
/// read: ASCII digits, a dot, exactly two ASCII digits. Any other shape, an empty text or an overflow is Err.
/// Same cfg as `boot_age_ms`.
#[cfg(any(target_os = "linux", test))]
fn uptime_ms(text: &str) -> Result<u64, String> {
    let Some(field) = text.split_whitespace().next() else {
        return Err("the uptime text is empty".to_string());
    };
    let bad = || format!("the uptime field {field:?} is not digits, a dot and two digits");
    let (secs, hundredths) = field.split_once('.').ok_or_else(bad)?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(secs) || hundredths.len() != 2 || !digits(hundredths) {
        return Err(bad());
    }
    let secs: u64 = secs.parse().map_err(|_| format!("the uptime field {field:?} does not fit a millisecond clock"))?;
    let hundredths: u64 = hundredths.parse().map_err(|_| bad())?;
    secs.checked_mul(1000)
        .and_then(|ms| ms.checked_add(hundredths * 10))
        .ok_or_else(|| format!("the uptime field {field:?} does not fit a millisecond clock"))
}

/// The boot-relative age of the Linux age read (#207 r1 F2), PURE over integer ms: `up_ms - start_ms`,
/// both boot-relative. An uptime below the pid's own starttime (an impossible clock) is Err, with no
/// margin, not a saturated 0 that would read as "brand new"; the caller refuses on Err (fail closed).
/// Compiled on Linux (the only reader) and under `cfg(test)` everywhere, so the pure tests run on both
/// CI legs; off-Linux non-test builds carry no dead copy of it.
#[cfg(any(target_os = "linux", test))]
fn boot_age_ms(up_ms: u64, start_ms: u64) -> Result<u64, String> {
    up_ms
        .checked_sub(start_ms)
        .ok_or_else(|| format!("the uptime reads {up_ms}ms, before the pid's own start time {start_ms}ms"))
}

/// The AGE of `pid` in ms, read std-only, for the supervisor's timeout decision (#207). On Linux it is
/// `/proc/uptime` (read as exact integer ms; a text of another shape is Err) minus `/proc/<pid>/stat`
/// starttime, both boot-relative, so a wall-clock jump cannot move it; an uptime below the starttime is
/// Err; elsewhere it is the system `ps -o etime=` (whole seconds, wall-based — a forward wall jump can stop
/// a process early, an honest limit named in docs/process-supervisor.md). The `ps` helper path is a
/// parameter (the same shape as the supervisor's liveness probe) so the not-runnable case is testable: an
/// age that cannot be read is Err, and the caller refuses on it, never "not expired".
pub fn process_age_ms_at(ps: &Path, pid: u64) -> Result<u64, String> {
    if pid <= 1 {
        return Err(format!("pid {pid} is not a process whose age can be read"));
    }

    #[cfg(target_os = "linux")]
    {
        let _ = ps;
        let uptime = fs::read_to_string("/proc/uptime").map_err(|_| "cannot read /proc/uptime".to_string())?;
        let up_ms = uptime_ms(&uptime)?;
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).map_err(|_| format!("cannot read /proc/{pid}/stat"))?;
        let after_paren = stat.rsplit_once(')').map(|(_, r)| r).ok_or("stat has no command field")?;
        let fields: Vec<&str> = after_paren.split_whitespace().collect();
        // fields[0] is stat field 3 (state); starttime is field 22, so index 22 - 3 = 19.
        let ticks: u64 = fields.get(19).ok_or("stat has no starttime field")?.parse().map_err(|_| "starttime is not an integer")?;
        // CLK_TCK is 100 on every mainstream Linux userspace; both values are boot-relative.
        let start_ms = ticks * 1000 / 100;
        boot_age_ms(up_ms, start_ms)
    }

    #[cfg(not(target_os = "linux"))]
    {
        let out = std::process::Command::new(ps)
            .arg("-o")
            .arg("etime=")
            .arg("-p")
            .arg(pid.to_string())
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| format!("cannot run ps: {e}"))?;
        if !out.status.success() {
            return Err(format!("ps does not know pid {pid}"));
        }
        let et = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if et.is_empty() {
            return Err(format!("ps returned no age for pid {pid}"));
        }
        // `etime` prints [[dd-]hh:]mm:ss, sometimes with a fractional second; only whole seconds are knowable.
        let main = et.split('.').next().unwrap_or(&et);
        let (days, time) = match main.split_once('-') {
            Some((d, r)) => (d.trim().parse::<u64>().map_err(|_| format!("cannot parse ps etime {et:?}"))?, r),
            None => (0, main),
        };
        let parts: Vec<u64> = time
            .split(':')
            .map(|p| p.trim().parse::<u64>().map_err(|_| format!("cannot parse ps etime {et:?}")))
            .collect::<Result<_, _>>()?;
        let secs = match parts.as_slice() {
            [mm, ss] => days * 86400 + mm * 60 + ss,
            [hh, mm, ss] => days * 86400 + hh * 3600 + mm * 60 + ss,
            _ => return Err(format!("cannot parse ps etime {et:?}")),
        };
        Ok(secs * 1000)
    }
}

/// The age of `pid` through the absolute-path helper (the production call; PATH never decides the age).
pub fn process_age_ms(pid: u64) -> Result<u64, String> {
    process_age_ms_at(Path::new("/bin/ps"), pid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn evidence_is_not_exportable() {
        assert!(!Class::Evidence.exportable());
        for c in Class::ALL.iter().filter(|c| **c != Class::Evidence) {
            assert!(c.exportable(), "{} is exportable", c.as_str());
        }
    }

    /// #207 r1 F2 (pure table), in integer ms: normal, exact-now and zero readings answer uptime minus
    /// starttime; an uptime below the starttime is Err. The odd texts (nan, inf, negative, too large) are
    /// refused by `uptime_ms`, see `an_uptime_text_of_another_shape_is_refused`.
    #[test]
    fn boot_age_ms_fails_closed_on_odd_clocks() {
        assert_eq!(boot_age_ms(12_500, 2_500).unwrap(), 10_000, "a normal reading is uptime minus starttime");
        assert_eq!(boot_age_ms(2_500, 2_500).unwrap(), 0, "a pid started exactly now is age 0");
        assert_eq!(boot_age_ms(0, 0).unwrap(), 0, "a fresh boot with no pid read yet is age 0");
        assert!(boot_age_ms(2_400, 2_500).is_err(), "an uptime below the starttime is an impossible clock, not age 0");
        let why = boot_age_ms(2_400, 2_500).unwrap_err();
        assert!(why.contains("uptime"), "the refusal names the uptime: {why}");
    }

    /// The readings of the failed CI run: a pid in the same tick as the read is age 0.
    #[test]
    fn the_ci_reading_is_read_exactly() {
        assert_eq!(uptime_ms("129.45 300.12\n"), Ok(129_450));
        assert_eq!(uptime_ms(" 129.45"), Ok(129_450));
        assert_eq!(uptime_ms("129.45"), Ok(129_450));
        assert_eq!(uptime_ms("0129.45"), Ok(129_450));
        assert_eq!(boot_age_ms(uptime_ms("129.45").unwrap(), 12945 * 1000 / 100), Ok(0));
    }

    #[test]
    fn each_hundredth_is_read_exactly() {
        for c in 0..1_000_000u64 {
            let text = format!("{}.{:02}", c / 100, c % 100);
            assert_eq!(uptime_ms(&text), Ok(c * 10), "{text}");
        }
    }

    #[test]
    fn a_later_tick_gives_the_tick_gap() {
        assert_eq!(boot_age_ms(129_460, 129_450), Ok(10));
    }

    #[test]
    fn an_uptime_text_of_another_shape_is_refused() {
        let texts = [
            "", "\n", "129", "129.", "129.4", "129.456", ".45", "-1.00", "+1.00", "1e3", "nan", "inf", "NaN",
            "129.4x", "12a.45", "129,45", "\u{0661}2.45", "99999999999999999999.00", "18446744073709552.00",
            "18446744073709551.99",
        ];
        for t in texts {
            let why = uptime_ms(t).expect_err(t);
            assert!(why.contains("uptime"), "{t:?}: {why}");
        }
        assert!(uptime_ms("129.4").unwrap_err().contains("\"129.4\""));
        assert_eq!(uptime_ms("18446744073709551.61"), Ok(18_446_744_073_709_551_610));
    }

    #[test]
    fn a_start_after_the_uptime_is_refused() {
        for (up, start) in [(129_440u64, 129_450u64), (1_000, 129_450)] {
            let why = boot_age_ms(up, start).unwrap_err();
            assert!(why.contains(&up.to_string()) && why.contains(&start.to_string()), "{why}");
        }
    }

    /// N-f: a later root whose line is over the cap makes init refuse with `TooLong` and leaves NOTHING on disk (no
    /// manifest dir, no file, no earlier root line). The roots here are synthetic: `write_init` takes roots already
    /// validated, so no real folder 4 KiB deep is needed.
    #[test]
    fn an_over_long_later_root_line_refuses_init_with_nothing_written() {
        let base = std::env::temp_dir().join(format!("manifest-nf-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let dir = base.join("man");
        let long = PathBuf::from(format!("/{}", "r".repeat(LINE_CAP)));
        let roots = [PathBuf::from("/short-a"), long, PathBuf::from("/short-b")];
        let err = write_init(&dir, "t-1", &roots, 1).unwrap_err();
        assert!(matches!(err, ManifestError::TooLong(_)), "{err}");
        assert!(!dir.exists(), "nothing was created");
        // twin: three short roots write all three lines
        write_init(&dir, "t-1", &[PathBuf::from("/short-a"), PathBuf::from("/short-b"), PathBuf::from("/short-c")], 1).unwrap();
        let text = fs::read_to_string(manifest_file(&dir, "t-1")).unwrap();
        assert_eq!(text.lines().count(), 3);
        let _ = fs::remove_dir_all(&base);
    }

    const SID: &str = "0b9f1c2e-3d4a-4b5c-8d6e-7f8091a2b3c4";

    /// #3706 AC7: a `session` line round-trips; a missing key, an extra key and a short id are refused by the
    /// strict loader, each naming the problem.
    #[test]
    fn session_line_is_strict() {
        let line = Line::Session {
            ticket: "t-1".into(),
            id: "w".into(),
            session_id: SID.into(),
            ts_ms: 5,
        };
        let text = line.encode().unwrap();
        assert_eq!(Line::decode(text.trim_end()).unwrap(), line);
        let missing = "{\"v\":1,\"op\":\"session\",\"ticket\":\"t-1\",\"id\":\"w\",\"ts_ms\":5}".to_string();
        assert!(Line::decode(&missing)
            .unwrap_err()
            .contains("session_id missing"));
        let extra = format!("{{\"v\":1,\"op\":\"session\",\"ticket\":\"t-1\",\"id\":\"w\",\"session_id\":\"{SID}\",\"ts_ms\":5,\"x\":1}}");
        assert!(Line::decode(&extra).unwrap_err().contains("unexpected key"));
        let short = "{\"v\":1,\"op\":\"session\",\"ticket\":\"t-1\",\"id\":\"w\",\"session_id\":\"abc\",\"ts_ms\":5}".to_string();
        assert!(Line::decode(&short).unwrap_err().contains("session_id"));
        let upper = text.replace(SID, &SID.to_uppercase());
        assert!(Line::decode(upper.trim_end()).is_err());
    }

    /// #3706 AC7: the writer mirrors the reader rule — a session for an id that is not a live process entry (or a
    /// second session, or a bad uuid) is refused and the file is byte-identical; a live process entry accepts one.
    #[test]
    fn session_write_needs_a_live_process_entry() {
        let base = std::env::temp_dir().join(format!("manifest-session-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let dir = base.join("man");
        write_init(&dir, "t-1", &[PathBuf::from("/short-a")], 1).unwrap();
        let file = manifest_file(&dir, "t-1");
        let before = fs::read(&file).unwrap();
        let err = apply(
            &dir,
            "t-1",
            &Op::Session {
                id: "ghost",
                session_id: SID,
            },
            2,
        )
        .unwrap_err();
        assert!(matches!(err, ManifestError::Invalid(_)), "{err}");
        assert_eq!(
            fs::read(&file).unwrap(),
            before,
            "a refused session changed the file"
        );
        let add = Line::AddProcess {
            ticket: "t-1".into(),
            id: "w".into(),
            pid: 4242,
            pid_start_ms: 7,
            ts_ms: 2,
        }
        .encode()
        .unwrap();
        let mut bytes = before.clone();
        bytes.extend_from_slice(add.as_bytes());
        fs::write(&file, &bytes).unwrap();
        assert!(apply(
            &dir,
            "t-1",
            &Op::Session {
                id: "w",
                session_id: "abc"
            },
            3
        )
        .is_err());
        assert_eq!(
            fs::read(&file).unwrap(),
            bytes,
            "a short id changed the file"
        );
        apply(
            &dir,
            "t-1",
            &Op::Session {
                id: "w",
                session_id: SID,
            },
            3,
        )
        .unwrap();
        let after = fs::read(&file).unwrap();
        assert!(apply(
            &dir,
            "t-1",
            &Op::Session {
                id: "w",
                session_id: SID
            },
            4
        )
        .is_err());
        assert_eq!(
            fs::read(&file).unwrap(),
            after,
            "a second session changed the file"
        );
        let r = read_manifest(&dir, "t-1").unwrap();
        assert_eq!(r.live[0].session.as_deref(), Some(SID));
        let _ = fs::remove_dir_all(&base);
    }

    // ---------------------------------------------------------------- manifest-writer-fix: durability

    /// A scratch layout for the write-fault tests: a real root, a real manifest dir, one init.
    fn fault_base(tag: &str) -> (PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("manifest-fault-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let root = base.join("roots/r");
        fs::create_dir_all(&root).unwrap();
        let dir = base.join("man");
        write_init(&dir, "t-1", &[root.canonicalize().unwrap()], 1).unwrap();
        (base, dir)
    }

    #[test]
    fn a_short_write_on_add_leaves_the_file_byte_identical() {
        let (base, dir) = fault_base("add");
        let root = base.join("roots/r");
        let file = manifest_file(&dir, "t-1");
        let before = fs::read(&file).unwrap();
        SEAM.with(|s| s.borrow_mut().short_write = Some(10));
        let err = apply(&dir, "t-1", &Op::AddPath { id: "a", class: Class::TempDir, path: &root.join("x") }, 2).unwrap_err();
        assert!(err.to_string().contains("short write"), "{err}");
        assert_eq!(fs::read(&file).unwrap(), before, "the failed write was cut back to the bytes read under the lock");
        // twin: the same add with no fault succeeds and the read is clean with that entry live
        apply(&dir, "t-1", &Op::AddPath { id: "a", class: Class::TempDir, path: &root.join("x") }, 2).unwrap();
        let r = read_manifest(&dir, "t-1").unwrap();
        assert!(r.is_clean());
        assert!(r.live.iter().any(|e| e.id == "a"), "the retried add is live: {:?}", r.live);
        let _ = fs::remove_dir_all(&base);
    }

    // ---------------------------------------------------------------- harness recover --apply: the torn tail cut

    const RAW: &[u8] = b"{\"v\":1,\"op\":\"add\"";

    /// A scratch layout for the cut tests: the fault layout, a quarantine folder, and the manifest with a
    /// 17-byte raw tail appended by hand. Gives the base folder, the manifest dir and the park.
    fn cut_base(tag: &str) -> (PathBuf, PathBuf, TailPark) {
        let (base, dir) = fault_base(tag);
        fs::create_dir_all(base.join("q")).unwrap();
        let mut f = OpenOptions::new().append(true).open(manifest_file(&dir, "t-1")).unwrap();
        f.write_all(RAW).unwrap();
        let park = TailPark::new(base.join("q"), "t-1");
        (base, dir, park)
    }

    /// `@recover/t-1` under the quarantine folder of `base`.
    fn park_dir(base: &Path) -> PathBuf {
        base.join("q").join("@recover").join("t-1")
    }

    #[test]
    fn cut_manifest_tail_parks_the_raw_tail_then_cuts_it() {
        let (base, dir, mut park) = cut_base("cut-ok");
        let file = manifest_file(&dir, "t-1");
        let planted = fs::read(&file).unwrap();
        let ahead = planted[..planted.len() - RAW.len()].to_vec();
        assert_eq!(cut_manifest_tail(&dir, "t-1", &mut park, 1000).unwrap(), Cut::Cut);
        let frag = park_dir(&base).join("manifest-1000.frag");
        assert_eq!(fs::read(&frag).unwrap(), RAW, "the park file holds the tail");
        assert_eq!(fs::metadata(&frag).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::read(&file).unwrap(), ahead, "the manifest is its bytes ahead of the tail");
        assert!(read_manifest(&dir, "t-1").unwrap().is_clean());
        // The twin of the torn state: a writer appends again.
        apply(&dir, "t-1", &Op::AddPort { id: "n", port: 8080 }, 5).unwrap();
        assert_eq!(read_manifest(&dir, "t-1").unwrap().live.len(), 1);
        let _ = fs::remove_dir_all(&base);
    }

    /// (a) The read-back of the park file differs from the tail: nothing is cut, the refusal is the one the
    /// command maps to exit 2.
    #[test]
    fn cut_refuses_wrong_readback() {
        let (base, dir, mut park) = cut_base("cut-readback");
        let file = manifest_file(&dir, "t-1");
        let planted = fs::read(&file).unwrap();
        SEAM.with(|s| s.borrow_mut().wrong_readback = true);
        let e = cut_manifest_tail(&dir, "t-1", &mut park, 1000).unwrap_err();
        assert!(matches!(e, CutError::Copy(ref m) if m.contains("read back")), "{e}");
        assert_eq!(fs::read(&file).unwrap(), planted, "the manifest is not shortened");
        let _ = fs::remove_dir_all(&base);
    }

    /// (b) The lock is held to the cut: a second handle opened between the compare and the cut gets
    /// would-block, and the step took the lock once (a step that lets it go and takes it again in that
    /// gap counts two).
    #[test]
    fn cut_holds_lock_to_the_cut() {
        let (base, dir, mut park) = cut_base("cut-lock");
        SEAM.with(|s| {
            s.borrow_mut().before_cut = Some(Box::new(|file: &Path| {
                let second = OpenOptions::new().read(true).write(true).open(file).unwrap();
                assert!(matches!(second.try_lock(), Err(std::fs::TryLockError::WouldBlock)), "the lock was let go ahead of the cut");
            }))
        });
        let takes = crate::events::cut_lock_takes();
        let r = cut_manifest_tail(&dir, "t-1", &mut park, 1000);
        assert!(SEAM.with(|s| s.borrow().before_cut.is_none()), "the hook ran");
        assert_eq!(crate::events::cut_lock_takes(), takes + 1, "the step took the lock once");
        assert_eq!(r.unwrap(), Cut::Cut);
        let _ = fs::remove_dir_all(&base);
    }

    /// The manifest is read under the writer lock: while another handle holds the lock with an in-flight
    /// half line, `cut_manifest_tail` waits on the lock and reads after the writer finishes the line and
    /// drops the lock, seeing a clean manifest. Moving the read ahead of `lock_for_cut` reads the half
    /// line and fails.
    #[test]
    fn cut_reads_under_the_writer_lock() {
        let (base, dir) = fault_base("cut-read-lock");
        fs::create_dir_all(base.join("q")).unwrap();
        let file = manifest_file(&dir, "t-1");
        let ahead = fs::read(&file).unwrap();
        let full = Line::AddPort { ticket: "t-1".to_string(), id: "n".to_string(), port: 8080, ts_ms: 5 }.encode().unwrap();
        let (head, rest) = full.as_bytes().split_at(full.len() / 2);
        let mut holder = OpenOptions::new().append(true).open(&file).unwrap();
        holder.lock().unwrap();
        holder.write_all(head).unwrap();
        let rest_owned = rest.to_vec();
        crate::events::set_on_lock_wait(Box::new(move || {
            holder.write_all(&rest_owned).unwrap();
            drop(holder);
        }));
        let mut park = TailPark::new(base.join("q"), "t-1");
        let r = cut_manifest_tail(&dir, "t-1", &mut park, 1000);
        assert!(!crate::events::on_lock_wait_pending(), "the lock-wait hook ran");
        assert_eq!(r.unwrap(), Cut::Clean);
        let want = [ahead.as_slice(), full.as_bytes()].concat();
        assert_eq!(fs::read(&file).unwrap(), want, "the completed line stayed intact");
        assert!(!base.join("q").join("@recover").exists(), "no park folder was made");
        let _ = fs::remove_dir_all(&base);
    }

    /// (c) A clean manifest and one whose tail decodes as a whole line of the ticket: no park file, the bytes unchanged.
    #[test]
    fn cut_leaves_clean_and_whole_record_tails() {
        let (base, dir) = fault_base("cut-keep");
        fs::create_dir_all(base.join("q")).unwrap();
        let mut park = TailPark::new(base.join("q"), "t-1");
        let file = manifest_file(&dir, "t-1");
        apply(&dir, "t-1", &Op::AddPort { id: "n", port: 8080 }, 5).unwrap();
        let clean = fs::read(&file).unwrap();
        assert_eq!(cut_manifest_tail(&dir, "t-1", &mut park, 1000).unwrap(), Cut::Clean);
        assert_eq!(fs::read(&file).unwrap(), clean);
        assert!(!base.join("q").join("@recover").exists(), "a clean file makes no park folder");

        let whole = Line::Remove { ticket: "t-1".to_string(), id: "n".to_string(), ts_ms: 9 }.encode().unwrap().trim_end().to_string();
        let mut with_tail = clean.clone();
        with_tail.extend_from_slice(whole.as_bytes());
        fs::write(&file, &with_tail).unwrap();
        assert_eq!(cut_manifest_tail(&dir, "t-1", &mut park, 1000).unwrap(), Cut::WholeRecord);
        assert_eq!(fs::read(&file).unwrap(), with_tail, "a whole-record tail is kept");
        assert!(!base.join("q").join("@recover").exists(), "a whole-record tail makes no park folder");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn cut_refuses_a_manifest_that_changed_length_under_the_lock() {
        let (base, dir, mut park) = cut_base("cut-grown");
        let file = manifest_file(&dir, "t-1");
        let planted = fs::read(&file).unwrap();
        SEAM.with(|s| {
            s.borrow_mut().before_cut = Some(Box::new(|file: &Path| {
                OpenOptions::new().append(true).open(file).unwrap().write_all(b"x").unwrap();
            }))
        });
        let e = cut_manifest_tail(&dir, "t-1", &mut park, 1000).unwrap_err();
        assert!(matches!(e, CutError::Copy(ref m) if m.contains("length")), "{e}");
        let mut want = planted;
        want.push(b'x');
        assert_eq!(fs::read(&file).unwrap(), want, "nothing was cut");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn cut_refuses_a_manifest_that_holds_nothing_but_a_fragment() {
        let (base, dir, mut park) = cut_base("cut-fragment");
        let file = manifest_file(&dir, "t-1");
        fs::write(&file, RAW).unwrap();
        assert_eq!(cut_manifest_tail(&dir, "t-1", &mut park, 1000).unwrap_err(), CutError::FragmentOnly);
        assert_eq!(fs::read(&file).unwrap(), RAW, "the fragment is kept");
        assert!(!base.join("q").join("@recover").exists(), "no park folder was made");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn cut_refuses_to_overwrite_a_park_file() {
        let (base, dir, mut park) = cut_base("cut-taken");
        let file = manifest_file(&dir, "t-1");
        let planted = fs::read(&file).unwrap();
        fs::create_dir_all(park_dir(&base)).unwrap();
        fs::write(park_dir(&base).join("manifest-1000.frag"), b"planted").unwrap();
        assert_eq!(cut_manifest_tail(&dir, "t-1", &mut park, 1000).unwrap_err(), CutError::Taken);
        assert_eq!(fs::read(park_dir(&base).join("manifest-1000.frag")).unwrap(), b"planted", "the planted park file keeps its bytes");
        assert_eq!(fs::read(&file).unwrap(), planted, "the manifest is not cut");
        // The twin: a free name parks and cuts.
        assert_eq!(cut_manifest_tail(&dir, "t-1", &mut park, 1001).unwrap(), Cut::Cut);
        assert_eq!(fs::read(park_dir(&base).join("manifest-1001.frag")).unwrap(), RAW);
        assert_eq!(fs::read(&file).unwrap(), &planted[..planted.len() - RAW.len()]);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn cut_answers_busy_while_a_writer_holds_the_lock() {
        let (base, dir, mut park) = cut_base("cut-busy");
        let file = manifest_file(&dir, "t-1");
        let planted = fs::read(&file).unwrap();
        let path = file.clone();
        let (held_tx, held_rx) = std::sync::mpsc::channel::<()>();
        let (free_tx, free_rx) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            let f = OpenOptions::new().read(true).write(true).open(&path).unwrap();
            f.lock().unwrap();
            held_tx.send(()).unwrap();
            free_rx.recv().unwrap();
        });
        held_rx.recv().unwrap();
        let e = cut_manifest_tail_wait(&dir, "t-1", &mut park, 1000, 40).unwrap_err();
        free_tx.send(()).unwrap();
        holder.join().unwrap();
        assert_eq!(e, CutError::Busy);
        assert_eq!(fs::read(&file).unwrap(), planted, "a busy manifest is not cut");
        assert!(!base.join("q").join("@recover").exists(), "a busy manifest makes no park folder");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn cut_answers_corrupt_for_a_complete_bad_line() {
        let (base, dir, mut park) = cut_base("cut-corrupt");
        let file = manifest_file(&dir, "t-1");
        let clean = fs::read(&file).unwrap();
        let planted = [clean, b"{\"v\":1,\"op\":\"nope\"}\n".to_vec(), RAW.to_vec()].concat();
        fs::write(&file, &planted).unwrap();
        assert_eq!(cut_manifest_tail(&dir, "t-1", &mut park, 1000).unwrap(), Cut::Corrupt);
        assert_eq!(fs::read(&file).unwrap(), planted, "corruption is reported, not repaired");
        assert!(!base.join("q").join("@recover").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn cut_refuses_a_manifest_that_is_a_link() {
        let (base, dir, mut park) = cut_base("cut-link");
        let file = manifest_file(&dir, "t-1");
        let planted = fs::read(&file).unwrap();
        let real = base.join("elsewhere.jsonl");
        fs::rename(&file, &real).unwrap();
        std::os::unix::fs::symlink(&real, &file).unwrap();
        let e = cut_manifest_tail(&dir, "t-1", &mut park, 1000).unwrap_err();
        assert!(matches!(e, CutError::Copy(ref m) if m.contains("symbolic link")), "{e}");
        assert_eq!(fs::read(&real).unwrap(), planted, "the link target is not cut");
        let _ = fs::remove_dir_all(&base);
    }

    /// A failed sync after `set_len` answers `CutError::SyncAfterCut` and prints that the manifest was
    /// cut and its sync failed; a failed `set_len` leaves the file uncut and answers `CutError::Copy`.
    #[test]
    fn cut_reports_sync_failure_after_cut() {
        let (base, dir, mut park) = cut_base("cut-sync");
        let file = manifest_file(&dir, "t-1");
        let planted = fs::read(&file).unwrap();
        let ahead = planted[..planted.len() - RAW.len()].to_vec();
        SEAM.with(|s| s.borrow_mut().fail_sync = true);
        let e = cut_manifest_tail(&dir, "t-1", &mut park, 1000).unwrap_err();
        assert!(SEAM.with(|s| !s.borrow().fail_sync), "the sync fault fired");
        assert_eq!(e, CutError::SyncAfterCut("other error".to_string()));
        assert_eq!(fs::read(&file).unwrap(), ahead, "the manifest is cut");
        assert_eq!(fs::read(park_dir(&base).join("manifest-1000.frag")).unwrap(), RAW, "the park file holds the tail");

        #[cfg(unix)]
        {
            fs::write(&file, &planted).unwrap();
            let base_c = base.canonicalize().unwrap();
            let cfg = base_c.join("config.yaml");
            fs::write(&cfg, "repos:\nbudgets:\n  s_wall_seconds: 1\n  s_tokens: 1\n  m_wall_seconds: 1\n  m_tokens: 1\n  l_wall_seconds: 1\n  l_tokens: 1\nshadow:\n  p1a_cap: 1\n  p4a_cap: 1\n  d2a_cap: 1\n  p7_cap: 1\n  p1a_token_budget: 1\n  p4a_token_budget: 1\n  d2a_token_budget: 1\n  p7_token_budget: 1\nlanes:\n  count: 2\nfriction:\n  inbox: /placeholder/friction-inbox.jsonl\nfactory:\n  design_tier: T3\n").unwrap();
            SEAM.with(|s| s.borrow_mut().fail_sync = true);
            let got = crate::recover::recover_apply_at(
                "t-1",
                &base_c.join("man"),
                &base_c.join("lanes"),
                cfg.to_str().unwrap(),
                &base_c.join("events.jsonl"),
                Path::new("/bin/kill"),
                crate::recover::ApplyOptions { quarantine_dir: &base_c.join("q"), ts_ms: 1001 },
            )
            .unwrap();
            assert_eq!(got.line, None);
            assert_eq!(got.code, 2);
            assert_eq!(got.reason, "recover: the manifest was cut, but its sync failed (other error)");
            assert_eq!(fs::read(&file).unwrap(), ahead, "the manifest is cut");

            // Twin: a failed `set_len` leaves the file uncut and prints `manifest not cut`.
            fs::write(&file, &planted).unwrap();
            SEAM.with(|s| s.borrow_mut().fail_cut_back = true);
            let got = crate::recover::recover_apply_at(
                "t-1",
                &base_c.join("man"),
                &base_c.join("lanes"),
                cfg.to_str().unwrap(),
                &base_c.join("events.jsonl"),
                Path::new("/bin/kill"),
                crate::recover::ApplyOptions { quarantine_dir: &base_c.join("q"), ts_ms: 1002 },
            )
            .unwrap();
            assert_eq!(got.line, None);
            assert_eq!(got.code, 2);
            assert!(got.reason.starts_with("recover: manifest not cut: "), "{}", got.reason);
            assert_eq!(fs::read(&file).unwrap(), planted, "the manifest is not cut");
        }
        let _ = fs::remove_dir_all(&base);
    }

    /// One case each for limit, session and remove through `apply`: the short write leaves the file byte-identical.
    #[test]
    fn a_short_write_on_limit_session_and_remove_leaves_the_file_byte_identical() {
        let (base, dir) = fault_base("ops");
        let file = manifest_file(&dir, "t-1");
        apply(&dir, "t-1", &Op::AddProcess { id: "w", pid: 4242, pid_start_ms: 7 }, 2).unwrap();
        for (name, op, redo) in [
            ("limit", Op::Limit { id: "w", timeout_ms: 60000 }, 3),
            ("session", Op::Session { id: "w", session_id: SID }, 4),
            ("remove", Op::Remove { id: "w" }, 5),
        ] {
            let before = fs::read(&file).unwrap();
            SEAM.with(|s| s.borrow_mut().short_write = Some(10));
            let err = apply(&dir, "t-1", &op, redo).unwrap_err();
            assert!(err.to_string().contains("short write"), "{name}: {err}");
            assert_eq!(fs::read(&file).unwrap(), before, "{name}: the file is byte-identical");
            // advance the sheet with no fault, so the next op has its live target
            apply(&dir, "t-1", &op, redo).unwrap();
        }
        assert!(read_manifest(&dir, "t-1").unwrap().live.is_empty(), "the remove landed");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_short_write_on_the_second_root_line_leaves_init_empty() {
        let base = std::env::temp_dir().join(format!("manifest-fault-init2-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let dir = base.join("man");
        let roots = [PathBuf::from("/short-a"), PathBuf::from("/short-b"), PathBuf::from("/short-c")];
        SEAM.with(|s| {
            let mut b = s.borrow_mut();
            b.short_write = Some(10);
            b.short_write_skip = 1; // the first root line lands whole; the second is cut short
        });
        let err = write_init(&dir, "t-1", &roots, 1).unwrap_err();
        assert!(err.to_string().contains("short write"), "{err}");
        assert_eq!(fs::read(manifest_file(&dir, "t-1")).unwrap(), Vec::<u8>::new(), "init is cut back to a 0-byte file");
        // twin: a fresh init of the same roots succeeds and the read holds three roots
        write_init(&dir, "t-1", &roots, 1).unwrap();
        let r = read_manifest(&dir, "t-1").unwrap();
        assert!(r.is_clean());
        assert_eq!(r.roots.len(), 3);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_failed_sync_after_a_full_write_leaves_the_file_byte_identical() {
        let (base, dir) = fault_base("sync");
        let root = base.join("roots/r");
        let file = manifest_file(&dir, "t-1");
        let before = fs::read(&file).unwrap();
        SEAM.with(|s| s.borrow_mut().fail_sync = true);
        let err = apply(&dir, "t-1", &Op::AddPath { id: "a", class: Class::TempDir, path: &root.join("x") }, 2).unwrap_err();
        assert!(err.to_string().contains("manifest write failed"), "{err}");
        assert_eq!(fs::read(&file).unwrap(), before, "the whole line was cut back after the failed sync");
        apply(&dir, "t-1", &Op::AddPath { id: "a", class: Class::TempDir, path: &root.join("x") }, 2).unwrap();
        assert!(read_manifest(&dir, "t-1").unwrap().live.iter().any(|e| e.id == "a"));
        let _ = fs::remove_dir_all(&base);
    }

    /// Two cases: a short write then a failed cut back leaves a torn tail (the next write refuses as
    /// Damaged); a failed sync then a failed cut back leaves the whole line, which reads as live.
    #[test]
    fn a_failed_cut_back_says_the_file_may_be_torn() {
        let (base, dir) = fault_base("cutback-a");
        let root = base.join("roots/r");
        SEAM.with(|s| {
            let mut b = s.borrow_mut();
            b.short_write = Some(10);
            b.fail_cut_back = true;
        });
        let err = apply(&dir, "t-1", &Op::AddPath { id: "a", class: Class::TempDir, path: &root.join("x") }, 2).unwrap_err();
        assert!(err.to_string().contains("torn tail") && err.to_string().contains("check by hand"), "{err}");
        let err = apply(&dir, "t-1", &Op::AddPath { id: "b", class: Class::TempDir, path: &root.join("y") }, 3).unwrap_err();
        assert!(matches!(err, ManifestError::Damaged { .. }), "the torn tail the failed cut back left refuses the next write: {err}");
        let _ = fs::remove_dir_all(&base);

        let (base, dir) = fault_base("cutback-b");
        let root = base.join("roots/r");
        SEAM.with(|s| {
            let mut b = s.borrow_mut();
            b.fail_sync = true;
            b.fail_cut_back = true;
        });
        let err = apply(&dir, "t-1", &Op::AddPath { id: "a", class: Class::TempDir, path: &root.join("x") }, 2).unwrap_err();
        assert!(err.to_string().contains("the whole line may be on disk"), "{err}");
        let r = read_manifest(&dir, "t-1").unwrap();
        assert!(r.is_clean(), "the uncut line reads as live: {:?}", r.torn_tail);
        assert!(r.live.iter().any(|e| e.id == "a"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn init_syncs_the_manifest_dir_and_the_parent_of_each_new_dir() {
        let base = std::env::temp_dir().join(format!("manifest-fault-dirs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let root = PathBuf::from("/short-a");
        // the dir already existed: one sync, of the manifest dir itself
        fs::create_dir_all(base.join("man0")).unwrap();
        write_init(&base.join("man0"), "t-1", std::slice::from_ref(&root), 1).unwrap();
        assert_eq!(SEAM.with(|s| s.borrow().dir_syncs), 1, "an existing dir syncs only the manifest dir");
        // one level created: the manifest dir and its parent
        write_init(&base.join("one"), "t-2", std::slice::from_ref(&root), 1).unwrap();
        assert_eq!(SEAM.with(|s| s.borrow().dir_syncs), 3, "one created level adds its parent");
        // two levels created: the manifest dir and both parents
        write_init(&base.join("two/deep"), "t-3", &[root], 1).unwrap();
        assert_eq!(SEAM.with(|s| s.borrow().dir_syncs), 6, "two created levels add two parents");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_failed_dir_sync_fails_init_with_the_file_empty() {
        let base = std::env::temp_dir().join(format!("manifest-fault-dirfail-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let dir = base.join("man");
        SEAM.with(|s| s.borrow_mut().fail_dir_sync = true);
        let err = write_init(&dir, "t-1", &[PathBuf::from("/short-a")], 1).unwrap_err();
        assert!(err.to_string().contains("cannot sync dir"), "{err}");
        assert_eq!(fs::read(manifest_file(&dir, "t-1")).unwrap(), Vec::<u8>::new(), "the file is left at 0 bytes");
        let _ = fs::remove_dir_all(&base);
    }

    /// A failed dir sync whose cut back to 0 also fails is reported: the error keeps the dir sync cause and
    /// says the file may still hold the init lines and needs a check by hand (the lines stay on disk).
    #[test]
    fn a_failed_cut_back_after_a_failed_dir_sync_says_check_by_hand() {
        let base = std::env::temp_dir().join(format!("manifest-fault-dircut-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let dir = base.join("man");
        SEAM.with(|s| {
            let mut b = s.borrow_mut();
            b.fail_dir_sync = true;
            b.fail_cut_back = true;
        });
        let err = write_init(&dir, "t-1", &[PathBuf::from("/short-a")], 1).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("cannot sync dir"), "the dir sync cause stays: {text}");
        assert!(text.contains("check by hand") && text.contains("init lines"), "{text}");
        assert!(!fs::read(manifest_file(&dir, "t-1")).unwrap().is_empty(), "the failed cut back left the init line on disk");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_reader_behind_a_held_lock_returns_busy_within_the_bound() {
        let (base, dir) = fault_base("busy");
        let file = manifest_file(&dir, "t-1");
        let hold = File::open(&file).unwrap();
        hold.lock().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let d2 = dir.clone();
        let t0 = std::time::Instant::now();
        std::thread::spawn(move || {
            let _ = tx.send(read_manifest_wait(&d2, "t-1", 200));
        });
        let got = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("the reader answers within 5 s, not a hang");
        let took = t0.elapsed();
        let err = got.expect_err("a reader behind a held lock is a busy Err");
        assert!(err.contains("busy") && err.contains("t-1"), "{err}");
        assert!(took.as_millis() >= 200, "the refusal came no sooner than the 200 ms bound: {took:?}");
        drop(hold);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_reader_whose_lock_frees_in_time_reads_clean() {
        let (base, dir) = fault_base("freed");
        let file = manifest_file(&dir, "t-1");
        let hold = File::open(&file).unwrap();
        hold.lock().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let d2 = dir.clone();
        std::thread::spawn(move || {
            let _ = tx.send(read_manifest_wait(&d2, "t-1", 2000));
        });
        std::thread::sleep(std::time::Duration::from_millis(100));
        drop(hold);
        let got = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("the reader answers within 5 s, not a hang");
        let r = got.expect("the lock freed inside the bound");
        assert!(r.is_clean());
        let _ = fs::remove_dir_all(&base);
    }
}
