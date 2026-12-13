//! `harness recover <ticket>` (unix only, std only; `docs/recover.md` is the contract): the state line of a
//! ticket read back after a crash. It reads three engine records and the pid liveness and prints ONE stdout line:
//! the per-ticket resource manifest (`manifest.rs`), the lanes dir (`lane.rs`, read under the lanes dir lock
//! through `state_locked`, as `lane list` reads it) and the event log (`events.rs`), then on a clean manifest
//! one liveness (and if alive, identity) probe per live `process` entry, the supervisor's own probes
//! (`supervisor.rs`).
//!
//! Without `--apply` it WRITES NOTHING: no file is created, cut, appended or removed, no supervisor lock
//! file is made (the supervisor lock opens with create, so `recover` takes it at no time), and no process
//! is signalled. The locks it takes are the shared lock of the manifest read and the lanes dir lock, both
//! held on handles opened for reading and released when the read ends. A torn tail is reported here. A
//! corrupt file is reported (`state=unknown`, exit 2) with or without `--apply`, and is not repaired.
//!
//! With `--apply` (`recover_apply_at`), a raw torn tail may be cut (`manifest::cut_manifest_tail`, then
//! `events::cut_log_tail`): read under the writer lock, copied to `<quarantine-dir>/@recover/<ticket>/`,
//! read back and compared, then cut (see `docs/recover.md`).
//!
//! The state rule, in order: a corrupt manifest or log gives `unknown` and exit 2; a torn manifest or log
//! gives `unknown` and exit 3; an entry whose probe proves nothing (the helper could not run or failed
//! without naming `no such process` or a permission error, the pid is not ours to signal, the start time
//! could not be read) gives `unknown` and exit 3; a live process entry gives
//! `active`; a live lane record of the ticket gives `held`; a parked record gives `parked`; else `inactive`.
//! The last four exit 0. A missing log is `log=missing` and does not change the state. Everything that
//! keeps the line from being printed (a missing manifest, a symbolic link where a file is expected, a lanes
//! dir that cannot be read, a bad command line) is exit 2 with no stdout line.

use crate::events::{self, Cut, CutError};
use crate::lane::{self, Record};
use crate::manifest::{self, Target};
use crate::supervisor::{probe_alive_at, probe_identity, Identity, Liveness};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const USAGE: &str = "usage: harness recover <ticket> --manifest-dir <absolute-dir> --lanes-dir <absolute-dir> --config <file> --log <absolute-file> [--quarantine-dir <absolute-dir> [--apply]] [--ts-ms <n>]";

/// The absolute-path kill helper the supervisor's probes use (never through PATH).
pub const KILL_HELPER: &str = "/bin/kill";

/// The options of `harness recover` that take a value, in the order `USAGE` prints them:
/// - `--manifest-dir <absolute-dir>`: the folder holding `<ticket>.jsonl`.
/// - `--lanes-dir <absolute-dir>`: the lanes dir `harness lane` reads and writes.
/// - `--config <file>`: the config source, read the way the lane verbs read it.
/// - `--log <absolute-file>`: the event log of the ticket.
/// - `--quarantine-dir <absolute-dir>`: the quarantine dir a cut parks the tails in (with `--apply`).
/// - `--ts-ms <n>`: a non-negative integer that names the park files; the wall clock in ms when not given.
const OPTIONS: [&str; 6] = ["manifest-dir", "lanes-dir", "config", "log", "quarantine-dir", "ts-ms"];

/// The options of `harness recover` that take no value:
/// - `--apply`: cut a raw torn tail of the manifest, then of the log (`docs/recover.md`).
const FLAGS: [&str; 1] = ["apply"];

// ---------------------------------------------------------------- the answer

/// How a manifest or a log read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// Every complete line is valid and no bytes follow the last newline (an empty or missing log is clean here).
    Clean,
    /// A final fragment with no newline. `parsable` says whether the fragment, read again at the same length,
    /// decodes as a whole valid line (of this ticket, for the manifest); it is reported and never folded into
    /// the state.
    Torn { parsable: bool },
    /// A complete line that is not valid or that breaks a state rule, a manifest over its 1 MiB cap, or a
    /// manifest with no torn tail that holds no root line.
    Corrupt,
}

impl Shape {
    /// The `manifest=` / `log=` field.
    pub fn as_str(self) -> &'static str {
        match self {
            Shape::Clean => "clean",
            Shape::Torn { .. } => "torn",
            Shape::Corrupt => "corrupt",
        }
    }

    /// The `frag=` / `logfrag=` field: the kind of torn fragment, `none` when the file is not torn.
    pub fn frag(self) -> &'static str {
        match self {
            Shape::Clean | Shape::Corrupt => "none",
            Shape::Torn { parsable: true } => "parsable",
            Shape::Torn { parsable: false } => "raw",
        }
    }
}

/// The run state of the ticket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Active,
    Held,
    Parked,
    Inactive,
    Unknown,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Active => "active",
            State::Held => "held",
            State::Parked => "parked",
            State::Inactive => "inactive",
            State::Unknown => "unknown",
        }
    }
}

/// Where the live `process` entries of a clean manifest went: one count per entry, the three add up to the
/// number of live `process` entries.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    /// The pid answers the probe and its start time equals the recorded one.
    pub live: u64,
    /// The probe proved no such pid exists, or the pid lives but its start time differs (a reused number).
    pub dead: u64,
    /// The probe proved nothing: the helper could not run or failed without naming `no such process` or a
    /// permission error, the pid belongs to another user, or the start time could not be read.
    pub unknown: u64,
}

/// What one `recover` run answers: the stdout line, the exit code, and the one stderr line that goes with
/// a non-zero code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub line: String,
    pub code: i32,
    pub reason: Option<String>,
    /// The run state, the value the `state=` field of `line` prints.
    pub state: State,
}

// ---------------------------------------------------------------- pid liveness

/// The bucket of one entry from its two probe answers, pure: every answer has exactly one bucket, and an
/// inconclusive answer is never turned into a live or a dead one. `identity` is read only for a pid that
/// answered the probe.
fn classify(alive: Liveness, identity: Option<Identity>) -> Counts {
    let mut c = Counts::default();
    match (alive, identity) {
        (Liveness::Alive, Some(Identity::Same)) => c.live += 1,
        (Liveness::Alive, Some(Identity::Reused)) => c.dead += 1,
        (Liveness::Alive, Some(Identity::Unknown(_))) | (Liveness::Alive, None) => c.unknown += 1,
        (Liveness::Denied | Liveness::Unknown(_), _) => c.unknown += 1,
        (Liveness::NoSuch, _) => c.dead += 1,
    }
    c
}

/// Probe one live `process` entry and count it: `live` when its pid answers the probe and its start time
/// equals the recorded `pid_start_ms`; `dead` when the probe proves no such pid exists or the start time
/// differs; `unknown` for every other answer (a probe that could not run or whose failure names neither
/// `no such process` nor a permission error, a pid of another user, a start time that could not be read).
/// `helper` is the ABSOLUTE path of the kill helper (`/bin/kill` in the command); a path where nothing
/// exists answers Unknown, so that case needs no flag.
pub fn count_pid(helper: &Path, pid: u64, recorded: u64) -> Counts {
    match probe_alive_at(helper, pid) {
        Liveness::Alive => classify(Liveness::Alive, Some(probe_identity(pid, recorded))),
        other => classify(other, None),
    }
}

// ---------------------------------------------------------------- reads

/// The metadata of `path` when it is a regular file and no link (the path's own metadata: the last part is
/// not followed). `Err(None)` when nothing is there; `Err(Some(..))` names what is wrong, never a path.
fn regular_file(path: &Path, what: &str) -> Result<std::fs::Metadata, Option<String>> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => Err(Some(format!("{what} is a symbolic link"))),
        Ok(m) if m.is_file() => Ok(m),
        Ok(_) => Err(Some(format!("{what} is not a regular file"))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(None),
        Err(_) => Err(Some(format!("{what} cannot be inspected"))),
    }
}

/// Is the opened handle the regular file whose metadata was just read? (A swap between the two calls.)
fn same_file(handle: &std::fs::Metadata, seen: &std::fs::Metadata) -> bool {
    handle.is_file() && (handle.dev(), handle.ino()) == (seen.dev(), seen.ino())
}

/// Read at most `cap` bytes of a regular file without following a link and without blocking (a swapped-in
/// fifo or link fails the open or the handle check). `Err` names nothing but the kind of problem.
fn read_bounded(path: &Path, seen: &std::fs::Metadata, cap: u64) -> Result<Vec<u8>, String> {
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(crate::open_flags::OPEN_NOFOLLOW_NONBLOCK)
        .open(path)
        .map_err(|_| "the file cannot be opened".to_string())?;
    let md = f.metadata().map_err(|_| "the file cannot be read".to_string())?;
    if !same_file(&md, seen) {
        return Err("the file changed between the check and the open".to_string());
    }
    let mut bytes = Vec::new();
    (&mut f).take(cap + 1).read_to_end(&mut bytes).map_err(|_| "the file cannot be read".to_string())?;
    if bytes.len() as u64 > cap {
        return Err("the file is over its read cap".to_string());
    }
    Ok(bytes)
}

/// The bytes after the last newline of a file (its torn tail), read again. A manifest writer refuses to
/// append onto a torn tail, so a manifest tail seen torn under the shared lock is still the tail now
/// unless something else changed the file. The log read takes no lock, so its tail may have moved. A tail
/// whose length differs from the first read is reported `raw`. `None` when it cannot be read as a tail.
fn tail_bytes(path: &Path, cap: u64) -> Option<Vec<u8>> {
    let seen = regular_file(path, "the file").ok()?;
    let bytes = read_bounded(path, &seen, cap).ok()?;
    // A file with no newline at all is one fragment from its first byte.
    let start = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    Some(bytes[start..].to_vec())
}

/// The shape of the manifest bytes: the manifest reader's verdict (corruption wins over a torn tail), plus
/// the kind of the torn fragment. A file with no corruption and no torn tail that holds no root line is
/// corrupt here: init writes a root line first, so a file without one is an init that did not land.
fn manifest_shape(read: &manifest::ManifestRead, dir: &Path, ticket: &str) -> Shape {
    if read.corrupt.is_some() {
        return Shape::Corrupt;
    }
    if let Some(t) = &read.torn_tail {
        let parsable = match tail_bytes(&manifest::manifest_file(dir, ticket), manifest::FILE_CAP as u64) {
            Some(tail) if tail.len() == t.bytes => {
                std::str::from_utf8(&tail).ok().and_then(|s| manifest::Line::decode(s).ok()).is_some_and(|l| l.ticket() == ticket)
            }
            _ => false,
        };
        return Shape::Torn { parsable };
    }
    if read.roots.is_empty() {
        return Shape::Corrupt;
    }
    Shape::Clean
}

/// The shape of the log bytes: the event log reader's verdict, plus the kind of the torn fragment.
fn log_shape(read: &events::LogRead, path: &Path) -> Shape {
    if read.corrupt.is_some() {
        return Shape::Corrupt;
    }
    if let Some(t) = &read.torn_tail {
        let parsable = match tail_bytes(path, events::LOG_READ_CAP) {
            Some(tail) if tail.len() == t.bytes => {
                std::str::from_utf8(&tail).ok().and_then(|s| events::Record::decode(s).ok()).is_some()
            }
            _ => false,
        };
        return Shape::Torn { parsable };
    }
    Shape::Clean
}

/// The `lane=` field: the lane number of the ticket's live record, `parked` for a parked record, `none`
/// when the ticket holds neither. A ticket that is live and parked at once (the lanes reader accepts it)
/// prints its lane.
fn lane_field(live: &[Record], parked: &[Record], ticket: &str) -> String {
    if let Some(r) = live.iter().find(|r| r.ticket == ticket) {
        return r.lane.to_string();
    }
    if parked.iter().any(|p| p.ticket == ticket) {
        return "parked".to_string();
    }
    "none".to_string()
}

/// The state and the exit code once both files are clean (or the log is missing): an entry the probes could
/// not classify makes the state unknown (3); a live process entry makes the ticket active; then the lane
/// records decide.
fn state_of(counts: Counts, lane: &str) -> (State, i32) {
    if counts.unknown > 0 {
        (State::Unknown, 3)
    } else if counts.live > 0 {
        (State::Active, 0)
    } else if lane != "none" {
        (if lane == "parked" { State::Parked } else { State::Held }, 0)
    } else {
        (State::Inactive, 0)
    }
}

/// The state and the exit code from the two file shapes, the probes and the lane: corruption first (2),
/// then a torn tail (3), then the state rule on clean files.
fn decide(mshape: Shape, lshape: Shape, counts: Counts, lane: &str) -> (State, i32) {
    if mshape == Shape::Corrupt || lshape == Shape::Corrupt {
        (State::Unknown, 2)
    } else if mshape != Shape::Clean || lshape != Shape::Clean {
        (State::Unknown, 3)
    } else {
        state_of(counts, lane)
    }
}

/// Why the state is unknown: one stderr line, in the order `decide` applies.
fn reason_of(manifest: &manifest::ManifestRead, mshape: Shape, log: &events::LogRead, counts: Counts) -> String {
    let torn = |what: &str, t: &events::TornTail| format!("recover: {what} has a torn tail at line {} ({} bytes, no newline); not read as a line", t.line, t.bytes);
    if let Some(c) = &manifest.corrupt {
        return format!("recover: manifest is corrupt at line {}: {}", c.line, c.msg);
    }
    if mshape == Shape::Corrupt {
        return "recover: manifest holds no root line (corrupt)".to_string();
    }
    if let Some(c) = &log.corrupt {
        return format!("recover: log is corrupt at line {}: {}", c.line, c.msg);
    }
    if let Some(t) = &manifest.torn_tail {
        return torn("manifest", t);
    }
    if let Some(t) = &log.torn_tail {
        return torn("log", t);
    }
    format!("recover: {} process entries could not be classified", counts.unknown)
}

/// Read the state of `ticket`, build its line and give the two file shapes with it (`recover_apply_at`
/// decides on them). `helper` is the ABSOLUTE path of the kill helper the probes run.
/// `Err` is the message after `harness: error: `: nothing is printed on stdout and the exit is 2.
fn read_state(ticket: &str, manifest_dir: &Path, lanes_dir: &Path, config: &str, log: &Path, helper: &Path) -> Result<(Verdict, Shape, Shape), String> {
    if !lane::ticket_id_ok(ticket) {
        return Err("the ticket id must be 1 to 128 plain characters (letters, digits, '.', '_', '-'), not starting with '.'".to_string());
    }
    // The lanes dir is read first: a bad one is a refusal (2) whatever the files say.
    let cfg = lane::load_config(&std::collections::HashMap::from([("config".to_string(), config.to_string())]))?;
    let (live_lanes, parked) = lane::state_locked(lanes_dir, lane::name_cap(&cfg))?;
    let lane = lane_field(&live_lanes, &parked, ticket);

    // The manifest: it must be there, and be a regular file that is no link.
    let mfile = manifest::manifest_file(manifest_dir, ticket);
    let seen = regular_file(&mfile, "the manifest file").map_err(|e| e.unwrap_or_else(|| "no manifest for the ticket under the manifest dir".to_string()))?;
    let read = manifest::read_manifest(manifest_dir, ticket)?;
    // The read opened the path a second time: the path must still name the file that passed the check (a
    // swap and a swap back inside the read is not seen).
    let after = regular_file(&mfile, "the manifest file").map_err(|e| e.unwrap_or_else(|| "the manifest file changed while it was read".to_string()))?;
    if !same_file(&after, &seen) {
        return Err("the manifest file changed while it was read".to_string());
    }
    let mshape = manifest_shape(&read, manifest_dir, ticket);

    // The log: missing is reported and changes nothing else.
    let (log_read, lshape, missing_log) = match regular_file(log, "the log file") {
        Err(None) => (events::LogRead { events: Vec::new(), torn_tail: None, corrupt: None }, Shape::Clean, true),
        Err(Some(m)) => return Err(m),
        Ok(_) => {
            let r = events::read_log(log)?;
            let shape = log_shape(&r, log);
            (r, shape, false)
        }
    };

    // The probes run only on a clean manifest: a damaged read carries no live entries.
    let mut counts = Counts::default();
    if mshape == Shape::Clean {
        for e in &read.live {
            if let Target::Process { pid, pid_start_ms } = e.target {
                let c = count_pid(helper, pid, pid_start_ms);
                counts.live += c.live;
                counts.dead += c.dead;
                counts.unknown += c.unknown;
            }
        }
    }
    let (state, code) = decide(mshape, lshape, counts, &lane);
    let reason = (code != 0).then(|| reason_of(&read, mshape, &log_read, counts));
    let log_field = if missing_log { "missing" } else { lshape.as_str() };
    let line = format!(
        "recover ticket={ticket} lane={lane} manifest={} frag={} log={log_field} logfrag={} live={} dead={} unknown={} state={}",
        mshape.as_str(),
        mshape.frag(),
        lshape.frag(),
        counts.live,
        counts.dead,
        counts.unknown,
        state.as_str()
    );
    Ok((Verdict { line, code, reason, state }, mshape, lshape))
}

/// Read the state of `ticket` and build its line, writing nothing. `helper` is the ABSOLUTE path of the kill
/// helper the probes run (the command passes `/bin/kill`; a test passes a path where nothing exists).
/// `Err` is the message after `harness: error: `: nothing is printed on stdout and the exit is 2.
pub fn recover_at(ticket: &str, manifest_dir: &Path, lanes_dir: &Path, config: &str, log: &Path, helper: &Path) -> Result<Verdict, String> {
    read_state(ticket, manifest_dir, lanes_dir, config, log, helper).map(|(v, _, _)| v)
}

/// The stderr line of `--apply` when a torn tail decodes as a whole line of its file.
const WHOLE_RECORD: &str = "recover: a whole-record tail is not cut; see docs/recover.md";

/// What one `--apply` run answers: the stdout line (`None` when the run stops with no line), the exit code
/// and the stderr line (empty when the run prints none).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub line: Option<String>,
    pub code: i32,
    pub reason: String,
}

impl From<Verdict> for Applied {
    fn from(v: Verdict) -> Applied {
        Applied { line: Some(v.line), code: v.code, reason: v.reason.unwrap_or_default() }
    }
}

/// `--quarantine-dir`: an existing real folder. One that is missing or unreadable, a link or a file is `Err`
/// naming the option and no path. The answer is the canonical folder, which is not `/`.
fn real_dir(flag: &str, arg: &Path) -> Result<PathBuf, String> {
    let meta = std::fs::symlink_metadata(arg).map_err(|_| format!("{flag} is missing or unreadable"))?;
    if meta.file_type().is_symlink() {
        return Err(format!("{flag} must be a real directory (a link is refused)"));
    }
    if !meta.is_dir() {
        return Err(format!("{flag} must be a real directory (a file is refused)"));
    }
    let canon = arg.canonicalize().map_err(|_| format!("{flag} cannot be resolved"))?;
    if canon == Path::new("/") {
        return Err(format!("{flag} may not be the filesystem root"));
    }
    Ok(canon)
}

/// The two options of `--apply`: `quarantine_dir` is the quarantine dir the tails are parked in
/// (`<quarantine-dir>/@recover/<ticket>/`), and `ts_ms` names the park files (`manifest-<ts_ms>.frag`,
/// `log-<ts_ms>.frag`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApplyOptions<'a> {
    pub quarantine_dir: &'a Path,
    pub ts_ms: u64,
}

/// One cut step of `recover_apply_at`: the file's name in its stderr lines, whether its tail was raw when the
/// state was read, and the cut itself.
type CutStep<'a> = (&'a str, bool, &'a dyn Fn(&mut events::TailPark) -> Result<Cut, CutError>);

/// `harness recover <ticket> --apply`: the state read as `recover_at` reads it, then the cut of a raw torn
/// tail (the manifest's, then the log's), then the state read again. `options` are the two options of the cut;
/// `helper` is as for `recover_at`.
///
/// Order of a run:
/// 1. `options.quarantine_dir` must be an existing real folder: else `Err` (exit 2, no stdout line).
/// 2. The state is read. A corrupt manifest or log answers that read's line, code 2 and stderr line. A torn
///    tail that decodes as a whole line of its file answers the line, code 3 and `WHOLE_RECORD`; nothing
///    is cut.
/// 3. A raw torn manifest tail is cut, then a raw torn log tail. A file that is not torn is not opened for
///    a cut.
/// 4. The state is read again and answers.
///
/// `CutError::Busy` with nothing cut is code 3 with no stdout line (`recover: the manifest is busy; nothing
/// cut`, `recover: the log is busy; nothing cut`). Other `CutError`s are code 2 with no stdout line. When the
/// log step fails the manifest stays cut with its park file, and a busy log is then code 2
/// (`recover: log not cut: a writer holds the lock`). A file that reads corrupt under the lock answers the
/// state read again.
pub fn recover_apply_at(
    ticket: &str,
    manifest_dir: &Path,
    lanes_dir: &Path,
    config: &str,
    log: &Path,
    helper: &Path,
    options: ApplyOptions<'_>,
) -> Result<Applied, String> {
    let ApplyOptions { quarantine_dir, ts_ms } = options;
    let quarantine = real_dir("--quarantine-dir", quarantine_dir)?;
    let (seen, mshape, lshape) = read_state(ticket, manifest_dir, lanes_dir, config, log, helper)?;
    let again = || read_state(ticket, manifest_dir, lanes_dir, config, log, helper).map(|(v, _, _)| Applied::from(v));
    if seen.code == 2 {
        return Ok(Applied::from(seen));
    }
    let (whole, raw) = (Shape::Torn { parsable: true }, Shape::Torn { parsable: false });
    if mshape == whole || lshape == whole {
        return Ok(Applied { line: Some(seen.line), code: 3, reason: WHOLE_RECORD.to_string() });
    }
    let log_folder = log.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("/")).to_path_buf();
    let cuts: [CutStep<'_>; 2] = [
        ("manifest", mshape == raw, &|park| manifest::cut_manifest_tail(manifest_dir, ticket, park, ts_ms)),
        ("log", lshape == raw, &|park| events::cut_log_tail(&log_folder, log, park, ts_ms)),
    ];
    let mut park = events::TailPark::new(quarantine, ticket);
    // Set when the manifest step has cut: a failed log step then says `log not cut:` at code 2.
    let mut after_cut = false;
    // The read that answers a log or manifest found corrupt or whole under the lock.
    let reread = |after_cut: bool| {
        again().or_else(|e| if after_cut { Ok(Applied { line: None, code: 2, reason: format!("recover: log not cut: {e}") }) } else { Err(e) })
    };
    for (what, torn, cut) in cuts {
        if !torn {
            continue;
        }
        let answer = cut(&mut park);
        let cut_now = answer == Ok(Cut::Cut);
        match next_of(what, answer, after_cut) {
            Next::GoOn => {}
            Next::Again => return reread(after_cut),
            Next::WholeRecord => {
                return reread(after_cut).map(|a| if a.line.is_some() { Applied { code: 3, reason: WHOLE_RECORD.to_string(), ..a } } else { a });
            }
            Next::Stop(code, reason) => return Ok(Applied { line: None, code, reason }),
        }
        after_cut |= cut_now;
    }
    again()
}

/// What one cut step's answer makes an `--apply` run do next.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Next {
    /// On to the next step (the tail was cut, or the file read clean under the lock).
    GoOn,
    /// The file reads corrupt under the lock: the state is read again and answers.
    Again,
    /// The tail decodes as a whole line of its file under the lock: the state read again, code 3, `WHOLE_RECORD`.
    WholeRecord,
    /// The run stops with no stdout line.
    Stop(i32, String),
}

/// The step after one cut step of `--apply` (`what` is `manifest` or `log`): a cut or a clean file goes on;
/// a file corrupt under the lock answers the state read again; a whole-record tail is code 3; busy is code 3,
/// or code 2 (`log not cut:`) when `after_cut` says the manifest step has cut; other `CutError`s are code 2.
fn next_of(what: &str, r: Result<Cut, CutError>, after_cut: bool) -> Next {
    match r {
        Ok(Cut::Cut) | Ok(Cut::Clean) => Next::GoOn,
        Ok(Cut::Corrupt) => Next::Again,
        Ok(Cut::WholeRecord) => Next::WholeRecord,
        Err(CutError::Busy) if !after_cut => Next::Stop(3, format!("recover: the {what} is busy; nothing cut")),
        Err(CutError::FragmentOnly) => Next::Stop(2, format!("recover: the {what} holds nothing but a fragment; not cut")),
        Err(CutError::SyncAfterCut(m)) => Next::Stop(2, format!("recover: the {what} was cut, but its sync failed ({m})")),
        Err(e) => Next::Stop(2, format!("recover: {what} not cut: {e}")),
    }
}

// ---------------------------------------------------------------- command entry

/// One parsed `harness recover` command line. `Err` names the bad option, or says the ticket is missing or
/// repeated.
struct Args {
    ticket: String,
    /// The options that take a value, by name, kept as the raw strings.
    options: std::collections::HashMap<String, String>,
    /// The flags that were given.
    flags: Vec<String>,
}

/// Parse a `harness recover` command line: the ticket, the six options that take a value and the one flag,
/// at most once apiece. `Err` names the bad option, or says the ticket is missing or repeated.
fn parse_args(a: &[String]) -> Result<Args, String> {
    let mut pos: Option<String> = None;
    let mut options = std::collections::HashMap::new();
    let mut flags: Vec<String> = Vec::new();
    let mut it = a.iter();
    while let Some(arg) = it.next() {
        if let Some(name) = arg.strip_prefix("--") {
            if !OPTIONS.contains(&name) && !FLAGS.contains(&name) {
                return Err(format!("unknown option {arg}"));
            }
            if FLAGS.contains(&name) {
                if flags.iter().any(|f| f == name) {
                    return Err(format!("{arg} was given twice"));
                }
                flags.push(name.to_string());
            } else {
                let value = it.next().ok_or_else(|| format!("{arg} is missing its value"))?;
                if options.insert(name.to_string(), value.clone()).is_some() {
                    return Err(format!("{arg} was given twice"));
                }
            }
        } else if pos.replace(arg.clone()).is_some() {
            return Err("more than one ticket given".to_string());
        }
    }
    Ok(Args { ticket: pos.ok_or("a ticket is required")?, options, flags })
}

/// An absolute path option (`--manifest-dir`, `--lanes-dir`, `--log`, `--quarantine-dir`): not empty, absolute, and not spelled
/// with a trailing `/` or a `.` or `..` part, which can resolve through a symbolic link at the end of the
/// path (the rule `harness lane` applies to `--lanes-dir`).
fn path_option(m: &std::collections::HashMap<String, String>, k: &str) -> Result<PathBuf, String> {
    let v = m.get(k).ok_or_else(|| format!("--{k} is required"))?;
    if v.is_empty() {
        return Err(format!("--{k} must not be empty"));
    }
    let p = PathBuf::from(v);
    if !p.is_absolute() {
        return Err(format!("--{k} must be an absolute path"));
    }
    if !lane::path_spelling_ok(v) {
        return Err(format!("--{k} must not end with a slash or hold a . or .. part"));
    }
    Ok(p)
}

/// `--ts-ms`: digits, at most 20 of them (the length of `u64::MAX`); a value that does not fit is out of
/// range. The wall clock in ms when not given.
fn ts_ms(m: &std::collections::HashMap<String, String>) -> Result<u64, String> {
    match m.get("ts-ms") {
        None => SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).map_err(|_| "the clock is before the epoch".to_string()),
        Some(s) if s.is_empty() || s.len() > 20 || !s.bytes().all(|b| b.is_ascii_digit()) => Err("--ts-ms must be a non-negative integer".to_string()),
        Some(s) => s.parse::<u64>().map_err(|_| "--ts-ms is out of range".to_string()),
    }
}

/// `harness recover <ticket> --manifest-dir <absolute-dir> --lanes-dir <absolute-dir> --config <file> --log <absolute-file>
/// [--quarantine-dir <absolute-dir> [--apply]] [--ts-ms <n>]`.
/// Exit 0 for `active`, `held`, `parked` and `inactive`. Writes nothing without `--apply`.
pub fn recover_cmd(a: &[String]) -> i32 {
    let fail = |m: &str| {
        eprintln!("harness: error: {m}");
        2
    };
    let Args { ticket, options: m, flags } = match parse_args(a) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{USAGE}");
            return fail(&e);
        }
    };
    // Every option is checked before anything is read.
    let manifest_dir = match path_option(&m, "manifest-dir") {
        Ok(p) => p,
        Err(e) => return fail(&e),
    };
    let lanes_dir = match path_option(&m, "lanes-dir") {
        Ok(p) => p,
        Err(e) => return fail(&e),
    };
    let log = match path_option(&m, "log") {
        Ok(p) => p,
        Err(e) => return fail(&e),
    };
    let config = match m.get("config") {
        Some(c) if c.is_empty() => return fail("--config must not be empty"),
        Some(c) => c,
        None => return fail("--config is required"),
    };
    let apply = flags.iter().any(|f| f == "apply");
    let quarantine_dir = match (m.get("quarantine-dir"), apply) {
        (Some(_), _) => match path_option(&m, "quarantine-dir") {
            Ok(p) => Some(p),
            Err(e) => return fail(&e),
        },
        (None, true) => return fail("--quarantine-dir is required with --apply"),
        (None, false) => None,
    };
    let ts_ms = match ts_ms(&m) {
        Ok(t) => t,
        Err(e) => return fail(&e),
    };
    let helper = Path::new(KILL_HELPER);
    // The cut runs on the `--apply` flag alone: `--quarantine-dir` or `--ts-ms` without it changes nothing.
    let answer = match (apply, quarantine_dir) {
        (true, Some(q)) => recover_apply_at(&ticket, &manifest_dir, &lanes_dir, config, &log, helper, ApplyOptions { quarantine_dir: &q, ts_ms }),
        _ => recover_at(&ticket, &manifest_dir, &lanes_dir, config, &log, helper).map(Applied::from),
    };
    match answer {
        Ok(a) => {
            if let Some(line) = a.line {
                println!("{line}");
            }
            if !a.reason.is_empty() {
                eprintln!("{}", a.reason);
            }
            a.code
        }
        Err(e) => fail(&e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(c: Counts) -> &'static str {
        assert_eq!(c.live + c.dead + c.unknown, 1, "one entry lands in exactly one bucket: {c:?}");
        if c.live == 1 {
            "live"
        } else if c.dead == 1 {
            "dead"
        } else {
            "unknown"
        }
    }

    /// Probe combinations: one bucket each; only a proven-gone pid (`NoSuch`) and a differing start time (`Reused`) count as dead.
    #[test]
    fn every_probe_answer_has_one_bucket() {
        assert_eq!(one(classify(Liveness::Alive, Some(Identity::Same))), "live");
        assert_eq!(one(classify(Liveness::Alive, Some(Identity::Reused))), "dead");
        assert_eq!(one(classify(Liveness::Alive, Some(Identity::Unknown("ps does not know pid".into())))), "unknown");
        assert_eq!(one(classify(Liveness::Alive, None)), "unknown");
        assert_eq!(one(classify(Liveness::NoSuch, None)), "dead");
        assert_eq!(one(classify(Liveness::NoSuch, Some(Identity::Reused))), "dead", "a proven-gone pid is dead whatever a later read would say");
        assert_eq!(one(classify(Liveness::Denied, None)), "unknown");
        assert_eq!(one(classify(Liveness::Denied, Some(Identity::Same))), "unknown", "a pid of another user is never ours, live or dead");
        assert_eq!(one(classify(Liveness::Unknown("cannot run".into()), None)), "unknown");
    }

    /// A helper that is not there proves nothing: unknown, never dead.
    #[test]
    fn a_helper_that_cannot_run_counts_unknown() {
        let missing = Path::new("/nonexistent-kill-helper-for-the-recover-test");
        assert_eq!(count_pid(missing, 4242, 7), Counts { live: 0, dead: 0, unknown: 1 });
    }

    /// Rule order: an unknown entry beats a live one and a held or parked lane.
    #[test]
    fn unknown_entry_wins_over_live_and_lane() {
        assert_eq!(state_of(Counts { live: 1, dead: 0, unknown: 1 }, "1"), (State::Unknown, 3));
        assert_eq!(state_of(Counts { live: 1, dead: 0, unknown: 1 }, "parked"), (State::Unknown, 3));
        assert_eq!(state_of(Counts { live: 1, dead: 0, unknown: 1 }, "none"), (State::Unknown, 3));
    }

    /// Rule order: a live entry beats a held or parked lane.
    #[test]
    fn live_entry_wins_over_lane() {
        assert_eq!(state_of(Counts { live: 1, dead: 0, unknown: 0 }, "1"), (State::Active, 0));
        assert_eq!(state_of(Counts { live: 1, dead: 0, unknown: 0 }, "parked"), (State::Active, 0));
    }

    /// Rule order: corruption on either file beats a torn tail on the other.
    #[test]
    fn corrupt_wins_over_torn_across_both_files() {
        assert_eq!(decide(Shape::Torn { parsable: false }, Shape::Corrupt, Counts::default(), "none"), (State::Unknown, 2));
        assert_eq!(decide(Shape::Torn { parsable: true }, Shape::Corrupt, Counts { live: 1, dead: 0, unknown: 1 }, "1"), (State::Unknown, 2));
        assert_eq!(decide(Shape::Corrupt, Shape::Torn { parsable: false }, Counts::default(), "none"), (State::Unknown, 2));
        assert_eq!(decide(Shape::Corrupt, Shape::Torn { parsable: true }, Counts { live: 1, dead: 0, unknown: 1 }, "1"), (State::Unknown, 2));
    }

    /// One cut step's answer and what the run does with it: the code and the one stderr line of a stopped run.
    #[test]
    fn a_cut_step_answer_maps_to_its_next_step() {
        let stop = |code: i32, reason: &str| Next::Stop(code, reason.to_string());
        let park = |m: &str| Err(CutError::Park(m.to_string()));
        let copy = |m: &str| Err(CutError::Copy(m.to_string()));
        // The manifest step names the manifest.
        for (r, want) in [
            (Ok(Cut::Cut), Next::GoOn),
            (Ok(Cut::Clean), Next::GoOn),
            (Ok(Cut::Corrupt), Next::Again),
            (Ok(Cut::WholeRecord), Next::WholeRecord),
            (Err(CutError::Busy), stop(3, "recover: the manifest is busy; nothing cut")),
            (Err(CutError::FragmentOnly), stop(2, "recover: the manifest holds nothing but a fragment; not cut")),
            (Err(CutError::Taken), stop(2, "recover: manifest not cut: a park file of that name is there and is not overwritten")),
            (park("@recover is a link"), stop(2, "recover: manifest not cut: @recover is a link")),
            (park("@recover/<ticket> is not a folder"), stop(2, "recover: manifest not cut: @recover/<ticket> is not a folder")),
            (copy("the manifest changed length under the lock"), stop(2, "recover: manifest not cut: the manifest changed length under the lock")),
            (copy("the copy read back different from the tail"), stop(2, "recover: manifest not cut: the copy read back different from the tail")),
            (Err(CutError::Invalid("ticket".to_string())), stop(2, "recover: manifest not cut: ticket")),
        ] {
            assert_eq!(next_of("manifest", r.clone(), false), want, "{r:?}");
        }
        // The log step names the log: busy with nothing cut is code 3, a failed step is code 2.
        for (r, want) in [
            (Ok(Cut::Cut), Next::GoOn),
            (Ok(Cut::Clean), Next::GoOn),
            (Ok(Cut::Corrupt), Next::Again),
            (Ok(Cut::WholeRecord), Next::WholeRecord),
            (Err(CutError::Busy), stop(3, "recover: the log is busy; nothing cut")),
            (Err(CutError::Taken), stop(2, "recover: log not cut: a park file of that name is there and is not overwritten")),
            (Err(CutError::SyncAfterCut("other".to_string())), stop(2, "recover: the log was cut, but its sync failed (other)")),
            (copy("the log changed length under the lock"), stop(2, "recover: log not cut: the log changed length under the lock")),
        ] {
            assert_eq!(next_of("log", r.clone(), false), want, "{r:?}");
        }
        // A busy log after a manifest cut: "nothing cut" would not be true, so code 2 and `log not cut:`.
        assert_eq!(next_of("log", Err(CutError::Busy), true), stop(2, "recover: log not cut: a writer holds the lock"));
        // Busy with nothing cut is the one refusal of a cut step at code 3; the lines above put the rest at code 2.
        assert!(matches!(next_of("manifest", Err(CutError::Busy), false), Next::Stop(3, _)), "busy is at code 3");
        // The fixed stderr line of a whole-record tail names the doc that holds the hand fix.
        assert!(WHOLE_RECORD.starts_with("recover: a whole-record tail is not cut; ") && WHOLE_RECORD.ends_with("see docs/recover.md"));
        // The park file name is built from the kind, the stamp and the `.frag` suffix.
        let mut p = events::TailPark::new(PathBuf::from("/placeholder/q"), "t-1");
        assert!(
            matches!(p.file("manifest", 1000).unwrap_err(), CutError::Park(ref m) if m.starts_with("@recover could not be made (") && m.ends_with(')')),
            "a missing quarantine folder makes no park folder"
        );
    }

    /// `--ts-ms`: digits are read up to `u64::MAX`, a value past it and anything but digits are refused naming the option.
    #[test]
    fn ts_ms_reads_digits_and_refuses_the_rest() {
        let m = |v: &str| std::collections::HashMap::from([("ts-ms".to_string(), v.to_string())]);
        assert_eq!(ts_ms(&m("1000")).unwrap(), 1000);
        assert_eq!(ts_ms(&m("0")).unwrap(), 0);
        assert_eq!(ts_ms(&m("18446744073709551615")).unwrap(), u64::MAX, "u64::MAX has 20 digits and is read");
        assert_eq!(ts_ms(&m("18446744073709551616")).unwrap_err(), "--ts-ms is out of range");
        for (bad, why) in [
            ("", "--ts-ms must be a non-negative integer"),
            ("-1", "--ts-ms must be a non-negative integer"),
            ("soon", "--ts-ms must be a non-negative integer"),
            ("1_000", "--ts-ms must be a non-negative integer"),
            (" 1", "--ts-ms must be a non-negative integer"),
            ("1 ", "--ts-ms must be a non-negative integer"),
            ("+1", "--ts-ms must be a non-negative integer"),
            ("\u{0661}\u{0662}\u{0663}", "--ts-ms must be a non-negative integer"),
            ("184467440737095516150", "--ts-ms must be a non-negative integer"),
        ] {
            assert_eq!(ts_ms(&m(bad)).unwrap_err(), why, "{bad:?}");
        }
        assert!(ts_ms(&std::collections::HashMap::new()).unwrap() > 1_600_000_000_000, "not given: the wall clock");
    }
}
