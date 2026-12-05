//! `harness goal status` (std only, Unix; `docs/goal.md` is the contract): the state of each open goal of
//! the goal store at `--at`, read from proof and never from a typed note (A72, ticket `a72-goal-status`). One
//! of four states per open goal, the first that holds: PAUSED, BLOCKED, RUNNING, IDLE. "Running" is a live
//! lane whose ticket names the goal, a done record just finished, a launch record, a change in the goal's
//! evidence folder, or a run of getting a ticket ready (prep); each proof goes stale after 30 minutes, and
//! prep counts for at most 2 hours in a row. The overlay names each goal's evidence and prep folders (the
//! groups file); no path of it is in this repo. Exit 0 when no goal is IDLE, 1 when one or more is (every
//! line is printed and stderr is empty), 2 when an input cannot be trusted: nothing is printed on stdout, so
//! no broken path can hide behind a RUNNING line. An unknown or stale proof never makes a goal RUNNING. A
//! goal is RUNNING only on a fresh proof: with none it reads IDLE, PAUSED or BLOCKED.
//! No stdout line holds a path or a ticket id.

use crate::goal::{self, Event, Goal, MarkRow};
use crate::lane;
use crate::open_flags::OPEN_NOFOLLOW_NONBLOCK;
use crate::ticket::Ticket;
use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

/// The flags of the verb, in usage order: each exactly once, each required.
const FLAGS: [&str; 7] = ["store", "lanes-dir", "config", "tickets-dir", "done-dir", "groups", "at"];
/// Every time of this file is nanoseconds since the epoch, in this type. An `i64` of nanoseconds ends on
/// 2262-04-11T23:47:16Z, and two of the times here are written, not read from a clock: a done record may
/// hold a `finalized_at` of 12 digits and `--at` may name the year 9999. Times 1e9 in an `i64` such a value
/// wrapped, and in a release build the wrapped time of `20243208573` fell 301 seconds before an `--at` of
/// 2026-12-05T10:00:00Z, so a record of the far future read RUNNING. Nothing of this file can wrap an
/// `i128`: the largest product is a 12-digit `finalized_at` times 1e9, 1e21, and the largest file time is
/// under 2^95, so no sum or difference is near the bound either. A written time that lies after `--at` is
/// no proof, whatever its size.
type Nanos = i128;
const NANOS: Nanos = 1_000_000_000;
/// A proof is fresh from 0 to 30 minutes before `--at` (exactly 30 minutes counts).
const FRESH: Nanos = 30 * 60 * NANOS;
/// Prep times with no gap over 30 minutes form one run (a gap of exactly 30 minutes joins the run).
const PREP_GAP: Nanos = 30 * 60 * NANOS;
/// A run of prep counts while it is at most 2 hours old (exactly 2 hours counts).
const PREP_RUN_MAX: Nanos = 2 * 60 * 60 * NANOS;
/// At most this many bytes of the groups file and of one done record are read.
const SMALL_CAP: u64 = 64 * 1024;
/// The folder of the launch records, in the first evidence folder of a goal.
const LAUNCH_DIR: &str = "launch";

/// A goal id: the token rule of `goal.rs`.
fn goal_id_ok(s: &str) -> bool {
    crate::events::token_ok(s) && s.len() <= 64
}

/// A ticket id or a done record stem: the id rule of `plan.rs`, no leading dot, no `..`.
fn name_ok(s: &str) -> bool {
    crate::plan_index::id_ok(s) && !s.starts_with('.') && !s.contains("..")
}

/// An absolute path with no `..` part (the `plan.rs` rule of its three inputs).
fn abs_ok(s: &str) -> bool {
    let p = Path::new(s);
    p.is_absolute() && !p.components().any(|c| c == Component::ParentDir)
}

/// Nanoseconds since the epoch of `--at`. `--at` is any real instant of the form, so the product is taken
/// in `Nanos`: the first whole second whose nanoseconds do not fit an `i64` is 2262-04-11T23:47:17Z.
fn at_nanos(at: &str) -> Nanos {
    Nanos::from(goal::epoch(at)) * NANOS
}

/// The modification time of a file as nanoseconds since the epoch; `None` when the file system gives none
/// (a time before the epoch gives no proof).
fn file_nanos(m: &fs::Metadata) -> Option<Nanos> {
    let d = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Nanos::try_from(d.as_nanos()).ok()
}

fn fail(m: &str) -> i32 {
    eprintln!("harness: error: {m}");
    2
}

// ---------------------------------------------------------------- flags

/// `--flag` must be absolute: `--store` keeps the rule of the goal verbs.
fn abs_flag(v: &str, flag: &str) -> Result<PathBuf, String> {
    let p = PathBuf::from(v);
    if !p.is_absolute() {
        return Err(format!("--{flag} must be an absolute path"));
    }
    Ok(p)
}

/// `--flag` must be absolute and, as the lane verbs spell their folders, must not end with `/` or hold a
/// `.` or `..` part (such a spelling can resolve through a link at the end of the path).
fn strict_flag(v: &str, flag: &str) -> Result<PathBuf, String> {
    let p = abs_flag(v, flag)?;
    if !lane::path_spelling_ok(v) {
        return Err(format!("--{flag} must not end with a slash or hold a . or .. part"));
    }
    Ok(p)
}

struct Flags {
    store: PathBuf,
    lanes_dir: PathBuf,
    config: String,
    tickets_dir: PathBuf,
    done_dir: PathBuf,
    groups: PathBuf,
    at: String,
}

/// The flags, each failure exit 2: flag form (`take_value_flags`), the required flags in usage order, the
/// `--at` form, then the path rules in usage order.
fn take_flags(rest: &[String]) -> Result<Flags, String> {
    let o = goal::take_value_flags(rest, &FLAGS)?;
    for k in FLAGS {
        if !o.contains_key(k) {
            return Err(format!("--{k} is required"));
        }
    }
    let at = o["at"].clone();
    if !crate::friction::at_ok(&at) {
        return Err("at must be a UTC time written YYYY-MM-DDTHH:MM:SSZ".to_string());
    }
    Ok(Flags {
        store: abs_flag(&o["store"], "store")?,
        lanes_dir: strict_flag(&o["lanes-dir"], "lanes-dir")?,
        config: o["config"].clone(),
        tickets_dir: strict_flag(&o["tickets-dir"], "tickets-dir")?,
        done_dir: strict_flag(&o["done-dir"], "done-dir")?,
        groups: strict_flag(&o["groups"], "groups")?,
        at,
    })
}

// ---------------------------------------------------------------- small readers

/// A file opened without following a link and without blocking, checked through the handle to be a regular
/// file, then read whole up to `cap` bytes (one byte more is read, to tell). `Err` is the message after
/// `harness: error: `.
fn read_small(path: &Path, cap: u64, not_regular: &str, unreadable: &str) -> Result<Vec<u8>, String> {
    let mut f = fs::OpenOptions::new().read(true).custom_flags(OPEN_NOFOLLOW_NONBLOCK).open(path).map_err(|_| unreadable.to_string())?;
    if !f.metadata().map(|m| m.is_file()).unwrap_or(false) {
        return Err(not_regular.to_string());
    }
    let mut b = Vec::new();
    (&mut f).take(cap + 1).read_to_end(&mut b).map_err(|_| unreadable.to_string())?;
    Ok(b)
}

/// A folder that must be there and be a real directory that can be listed: missing, unreadable or a link is
/// exit 2. `kind` names it (`tickets`, `done`).
fn real_dir(dir: &Path, kind: &str) -> Result<(), String> {
    let missing = || format!("the {kind} folder is missing or cannot be read");
    match fs::symlink_metadata(dir) {
        Ok(m) if m.file_type().is_dir() => {}
        Ok(_) => return Err(format!("the {kind} folder must be a real directory, not a link")),
        Err(_) => return Err(missing()),
    }
    fs::read_dir(dir).map_err(|_| missing())?;
    Ok(())
}

/// One refusal text of a ticket or done record reader, in the form of `plan.rs`: the id is shown only when
/// it follows the id rule.
fn refusal(kind: &str, stem: &str, what: &str) -> String {
    if name_ok(stem) {
        format!("{kind} {stem}: {what}")
    } else {
        format!("a {kind} file: {what}")
    }
}

/// The ticket file `<dir>/<id>.json`, read for a live lane or a fresh done record only. A regular file, not
/// a link; its `id` must equal its file name. `Err` is the message after `harness: error: `.
fn read_ticket(dir: &Path, id: &str) -> Result<Ticket, String> {
    let path = dir.join(format!("{id}.json"));
    match fs::symlink_metadata(&path) {
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => return Err(refusal("ticket", id, "the ticket file is missing")),
        Err(_) => return Err(refusal("ticket", id, "cannot be read")),
        Ok(m) if !m.file_type().is_file() => return Err(refusal("ticket", id, "is not a regular file")),
        Ok(_) => {}
    }
    let bytes = read_small(&path, 1024 * 1024, &refusal("ticket", id, "is not a regular file"), &refusal("ticket", id, "cannot be read"))?;
    let t = Ticket::parse_bytes(&bytes).map_err(|_| refusal("ticket", id, "does not parse"))?;
    if t.id != id {
        return Err(refusal("ticket", id, "its id differs from its file name"));
    }
    Ok(t)
}

/// One done record: the ticket id (its file stem) and the time its one usable `finalized_at=` line gives,
/// in nanoseconds, else `None` (no proof; the file's own time is never used).
struct DoneRec {
    ticket: String,
    at: Option<Nanos>,
}

/// The `.done` names among the entry names of the done folder, in byte order of the name. Each name is
/// read lossily, as `plan.rs` lists the same folder: a name that is not utf-8 keeps its `.done` end, so
/// it is judged with the rest by `read_done` and refused, never skipped. Read with `to_str` it was
/// dropped in silence, and a fresh record of the goal gave neither proof nor refusal.
fn done_names(names: impl IntoIterator<Item = OsString>) -> Vec<String> {
    let mut out: Vec<String> = names.into_iter().map(|n| n.to_string_lossy().into_owned()).filter(|n| n.ends_with(".done")).collect();
    out.sort();
    out
}

/// Every `.done` in `dir`, at any age, in byte order of the name, each read whole up to 64 KiB. Only names
/// ending `.done` are read; the stem must follow the id rule, and a name that is not utf-8 fails that rule
/// and is refused like any other, never skipped; each is a regular file, not a link; its first line must be
/// `ticket=<stem>`. Exactly one `finalized_at=` line whose value is 1 to 12 ASCII digits gives its time; no
/// such line, two or more, or another value (a carriage return included) gives no proof: the record counts
/// for no goal, and the state of the goal is left to its other proofs. `Err` is the message after
/// `harness: error: `.
fn read_done(dir: &Path) -> Result<Vec<DoneRec>, String> {
    let mut entries: Vec<OsString> = Vec::new();
    for e in fs::read_dir(dir).map_err(|_| "the done folder is missing or cannot be read".to_string())? {
        entries.push(e.map_err(|_| "the done folder is missing or cannot be read".to_string())?.file_name());
    }
    let mut out = Vec::new();
    for name in done_names(entries) {
        let stem = name.strip_suffix(".done").unwrap_or("");
        if !name_ok(stem) {
            return Err("a done record file name is outside the id rule".to_string());
        }
        let path = dir.join(&name);
        match fs::symlink_metadata(&path) {
            Ok(m) if m.file_type().is_file() => {}
            _ => return Err(refusal("done record", stem, "is not a regular file")),
        }
        // Opened without following a link and without blocking, as the ticket files are, so a path swapped
        // for a link or a fifo between the stat and the open fails the open or the handle check.
        let bytes = read_small(&path, SMALL_CAP, &refusal("done record", stem, "is not a regular file"), &refusal("done record", stem, "cannot be read"))?;
        if bytes.len() as u64 > SMALL_CAP {
            return Err(format!("done record {stem}: is over 64 KiB"));
        }
        let first = bytes.split(|b| *b == b'\n').next().unwrap_or(&[]);
        if first != format!("ticket={stem}").as_bytes() {
            return Err(refusal("done record", stem, "its first line is not ticket=<id>"));
        }
        let text = String::from_utf8(bytes).map_err(|_| refusal("done record", stem, "cannot be read"))?;
        // Lines are split at `\n` alone, as the first line is above: `str::lines` would also strip a
        // carriage return, and take `finalized_at=<digits>\r` for a stamp.
        let stamps: Vec<&str> = text.split('\n').skip(1).filter_map(|l| l.strip_prefix("finalized_at=")).collect();
        let at = match stamps.as_slice() {
            [v] if (1..=12).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_digit()) => v.parse::<i64>().ok().map(|s| Nanos::from(s) * NANOS),
            _ => None,
        };
        out.push(DoneRec { ticket: stem.to_string(), at });
    }
    Ok(out)
}

// ---------------------------------------------------------------- the groups file

/// One block of the groups file: a goal id and its evidence and prep folders, in file order.
struct Block {
    line: usize,
    id: String,
    evidence: Vec<PathBuf>,
    prep: Vec<PathBuf>,
}

/// The groups file read whole: a regular file, not a link and not a folder, at most 64 KiB, utf-8, not
/// empty. `Err` is the message after `harness: error: `.
fn read_groups(path: &Path) -> Result<String, String> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_file() => {}
        Ok(_) => return Err("the groups file must be a regular file, not a link".to_string()),
        Err(_) => return Err("the groups file is missing or cannot be read".to_string()),
    }
    let bytes = read_small(path, SMALL_CAP, "the groups file must be a regular file, not a link", "the groups file is missing or cannot be read")?;
    if bytes.len() as u64 > SMALL_CAP {
        return Err("the groups file is over 64 KiB".to_string());
    }
    let text = String::from_utf8(bytes).map_err(|_| "the groups file is not utf-8".to_string())?;
    if text.is_empty() {
        return Err("the groups file is empty".to_string());
    }
    Ok(text)
}

/// The blocks of the groups file. Blank lines and lines starting `#` are skipped. One block per goal id:
/// a `goal <id>` line, then `evidence=<path>` and `prep=<path>` lines, each repeatable. A bad line is a key
/// line before any `goal` line, an unknown key, a relative path or one with a `..` part, a bad id, a second
/// `goal` line for an id that already has a block, or a path whose text an earlier line of any block already
/// names. That comparison is byte for byte on the text as written: two spellings of one folder (`<R>/ev-a`
/// and `<R>/ev-a/`, a `.` part, or a folder and one nested in it) are not told apart, and one file under it
/// can prove both goals. Every line is checked, the blocks of closed goals included. `Err` is the message
/// after `harness: error: `.
fn parse_groups(text: &str) -> Result<Vec<Block>, String> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for (i, line) in text.split('\n').enumerate() {
        let n = i + 1;
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let bad = || format!("the groups file has a bad line at line {n}");
        let path = if let Some(id) = line.strip_prefix("goal ") {
            if !goal_id_ok(id) || blocks.iter().any(|b| b.id == id) {
                return Err(bad());
            }
            blocks.push(Block { line: n, id: id.to_string(), evidence: Vec::new(), prep: Vec::new() });
            None
        } else if let Some(p) = line.strip_prefix("evidence=") {
            if !abs_ok(p) || seen.contains(&p) {
                return Err(bad());
            }
            match blocks.last_mut() {
                None => return Err(bad()),
                Some(b) => b.evidence.push(PathBuf::from(p)),
            }
            Some(p)
        } else if let Some(p) = line.strip_prefix("prep=") {
            if !abs_ok(p) || seen.contains(&p) {
                return Err(bad());
            }
            match blocks.last_mut() {
                None => return Err(bad()),
                Some(b) => b.prep.push(PathBuf::from(p)),
            }
            Some(p)
        } else {
            return Err(bad());
        };
        if let Some(p) = path {
            seen.push(p);
        }
    }
    Ok(blocks)
}

// ---------------------------------------------------------------- evidence, prep and launch times

/// The modification times, at or before `--at`, of the regular files under the top path `path`, links
/// skipped and never followed. A path that is not there gives no proof (`None`); any other stat error is
/// exit 2; a path that is there must be a real folder; a folder that cannot be read is exit 2. With
/// `skip_launch` the top `launch` folder is not walked (the evidence walk; the launch reader looks at it).
/// `k` names the kind (`an evidence`, `a prep`). `Err` is the message after `harness: error: `.
fn folder_times(path: &Path, k: &str, at: Nanos, skip_launch: bool) -> Result<Option<Vec<Nanos>>, String> {
    match fs::symlink_metadata(path) {
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => return Ok(None),
        Err(_) => return Err(format!("{k} path cannot be inspected")),
        Ok(m) if !m.file_type().is_dir() => return Err(format!("{k} path is not a real folder")),
        Ok(_) => {}
    }
    let unreadable = || format!("{k} folder cannot be read");
    let mut times = Vec::new();
    let mut stack: Vec<(PathBuf, bool)> = vec![(path.to_path_buf(), true)];
    while let Some((dir, top)) = stack.pop() {
        let rd = fs::read_dir(&dir).map_err(|_| unreadable())?;
        for ent in rd {
            let ent = ent.map_err(|_| unreadable())?;
            let meta = ent.metadata().map_err(|_| unreadable())?;
            let ft = meta.file_type();
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                if top && skip_launch && ent.file_name() == LAUNCH_DIR {
                    continue;
                }
                stack.push((ent.path(), false));
            } else if ft.is_file() {
                if let Some(t) = file_nanos(&meta) {
                    if before_at(at, t) {
                        times.push(t);
                    }
                }
            }
        }
    }
    Ok(Some(times))
}

/// The modification times, at or before `--at`, of the regular `*.start` files in the `launch` folder of
/// the goal's first evidence folder (a `.start` that is a link is skipped; the time line inside is not
/// read). A folder that is not there gives no proof; a link or not a folder is exit 2; one that cannot be
/// read is exit 2. The caller has already found the first evidence path to be a readable real folder.
fn launch_times(first: &Path, at: Nanos) -> Result<Vec<Nanos>, String> {
    let cannot_be_read = "a launch folder cannot be read".to_string();
    let dir = first.join(LAUNCH_DIR);
    match fs::symlink_metadata(&dir) {
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => return Ok(Vec::new()),
        Err(_) => return Err(cannot_be_read),
        Ok(m) if !m.file_type().is_dir() => return Err("a launch folder is not a real folder".to_string()),
        Ok(_) => {}
    }
    let mut times = Vec::new();
    for ent in fs::read_dir(&dir).map_err(|_| cannot_be_read.clone())? {
        let ent = ent.map_err(|_| cannot_be_read.clone())?;
        let is_start = ent.file_name().to_str().is_some_and(|n| n.ends_with(".start"));
        let meta = ent.metadata().map_err(|_| cannot_be_read.clone())?;
        if is_start && meta.file_type().is_file() {
            if let Some(t) = file_nanos(&meta) {
                if before_at(at, t) {
                    times.push(t);
                }
            }
        }
    }
    Ok(times)
}

/// Is the file time `t` at or before `--at`? A time after `--at` gives no proof.
fn before_at(at: Nanos, t: Nanos) -> bool {
    t <= at
}

/// Is the time `t` 0 to 30 minutes before `--at` (exactly 30 minutes counts)? The one age test of every
/// proof: done, launch, evidence and prep.
fn is_fresh(at: Nanos, t: Nanos) -> bool {
    before_at(at, t) && at - t <= FRESH
}

/// The newest time of `times` that is fresh.
fn fresh(at: Nanos, times: &[Nanos]) -> Option<Nanos> {
    times.iter().copied().filter(|t| is_fresh(at, *t)).max()
}

/// The newest time of the prep run that reaches `--at`: times with no gap over 30 minutes form one run, its
/// newest time must be fresh, and `--at` minus the start of the run must be at most 2 hours.
fn prep_run(at: Nanos, times: &[Nanos]) -> Option<Nanos> {
    let mut ts = times.to_vec();
    ts.sort_unstable();
    ts.dedup();
    let newest = fresh(at, &ts)?;
    let mut i = ts.iter().rposition(|t| *t == newest)?;
    while i > 0 && ts[i] - ts[i - 1] <= PREP_GAP {
        i -= 1;
    }
    (at - ts[i] <= PREP_RUN_MAX).then_some(newest)
}

// ---------------------------------------------------------------- the state of one goal

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Running,
    Blocked,
    Paused,
    Idle,
}

impl State {
    fn word(self) -> &'static str {
        match self {
            State::Running => "RUNNING",
            State::Blocked => "BLOCKED",
            State::Paused => "PAUSED",
            State::Idle => "IDLE",
        }
    }
}

/// One live lane whose ticket names an open goal: the lowest such lane counts for the goal.
struct LaneGoal {
    lane: u32,
    goal: String,
}

/// The `at` of a reword, mark or unmark row.
fn event_at(e: &Event) -> &str {
    match e {
        Event::Reword(r) => &r.at,
        Event::Mark(m) => &m.at,
        Event::Unmark(u) => &u.at,
    }
}

/// The marks of the goal as they stand at `--at`: the public event rows are replayed up to `--at`, so a
/// mark or an unmark row dated after `--at` is not yet in effect. Returns (paused, the last block mark no
/// block unmark ended).
fn marks_at<'a>(g: &'a Goal, at: &str) -> (bool, Option<&'a MarkRow>) {
    let mut paused = false;
    let mut block: Option<&MarkRow> = None;
    for e in g.events.iter().filter(|e| event_at(e) <= at) {
        match e {
            Event::Reword(_) => {}
            Event::Mark(m) if m.kind == "block" => block = Some(m),
            Event::Mark(_) => paused = true,
            Event::Unmark(u) if u.kind == "block" => block = None,
            Event::Unmark(_) => paused = false,
        }
    }
    (paused, block)
}

struct Verdict {
    state: State,
    line: String,
}

/// The state of one open goal at `--at`, the first that holds: PAUSED (a pause mark in effect), BLOCKED
/// (a block mark in effect and `--at` before its `until`; exactly at `until` is not BLOCKED), RUNNING by
/// the first proof in this order: a live lane, a done record, a launch record, evidence, prep; else IDLE.
/// Whatever the state, the evidence, prep and launch paths of the goal's block are stat'ed, read and walked
/// first, so a broken path is exit 2 at once and is never hidden by a PAUSED, BLOCKED or RUNNING state.
fn verdict(
    g: &Goal,
    f: &Flags,
    lanes: &[LaneGoal],
    done: &[(String, Nanos)],
    block: Option<&Block>,
) -> Result<Verdict, String> {
    let at = at_nanos(&f.at);
    let mut launch = Vec::new();
    let mut evidence = Vec::new();
    let mut prep = Vec::new();
    if let Some(b) = block {
        for (i, p) in b.evidence.iter().enumerate() {
            if let Some(ts) = folder_times(p, "an evidence", at, true)? {
                evidence.extend(ts);
                if i == 0 {
                    launch.extend(launch_times(p, at)?);
                }
            }
        }
        for p in &b.prep {
            if let Some(ts) = folder_times(p, "a prep", at, false)? {
                prep.extend(ts);
            }
        }
    }
    let (paused, mark) = marks_at(g, &f.at);
    let running = |proof: &str, t: Nanos| Verdict {
        state: State::Running,
        line: format!("goal id={} state=RUNNING proof={proof} age_min={}", g.id, (at - t) / (60 * NANOS)),
    };
    // The RUNNING proofs, in order: a live lane whose ticket names the goal (age_min is 0: a lane is in use
    // and has no time), the newest fresh done record of the goal, a launch record, a file of the evidence
    // walk, a run of prep. A lane and a done record count for the open goal their ticket's `goal` key
    // names; launch, evidence and prep count for the goal whose block names the path.
    let by_lane = lanes.iter().find(|l| l.goal == g.id).map(|l| running(&format!("lane-{}", l.lane), at));
    let by_done = done.iter().filter(|(id, _)| id == &g.id).map(|(_, t)| *t).max().map(|t| running("done", t));
    let by_time = |times: &[Nanos], proof: &str| fresh(at, times).map(|t| running(proof, t));
    let by_launch = by_time(&launch, "launch");
    let by_evidence = by_time(&evidence, "evidence");
    let by_prep = prep_run(at, &prep).map(|t| running("prep", t));
    // The state, the first that holds.
    let paused_line = Verdict { state: State::Paused, line: format!("goal id={} state=PAUSED proof=pause", g.id) };
    let blocked_line = mark.filter(|m| f.at.as_str() < m.until.as_str()).map(|m| Verdict { state: State::Blocked, line: format!("goal id={} state=BLOCKED proof=block waits_on={} until={}", g.id, m.waiting, m.until) });
    let running_line = [by_lane, by_done, by_launch, by_evidence, by_prep].into_iter().flatten().next();
    let v = if paused {
        paused_line
    } else if let Some(v) = blocked_line {
        v
    } else if let Some(v) = running_line {
        v
    } else {
        Verdict { state: State::Idle, line: format!("goal id={} state=IDLE proof=none", g.id) }
    };
    Ok(v)
}

// ---------------------------------------------------------------- the verb

/// `harness goal status`: every input is read and judged before the first line is printed, so an exit 2
/// prints nothing on stdout. `Ok` is (the lines, whether one or more goals are IDLE); `Err` is the message
/// after `harness: error: `.
fn status(f: &Flags, testmode: bool) -> Result<(Vec<String>, bool), String> {
    // The privacy list, before any store byte is read: an unscanned store is never read.
    let Ok(list) = crate::overlay::load() else {
        return Err("no privacy list configured: an unscanned store is never read".to_string());
    };
    let ctx = crate::scan::Ctx { list: &list, testmode };
    // The store under its shared lock, with the store lint, as `check` reads it.
    let goals = goal::intake_store(&f.store, &ctx)?;
    // The lanes dir under the lanes lock, as `list` reads it; a missing dir holds no lane.
    let live = lane::live_records_locked(&f.lanes_dir, &f.config)?;
    real_dir(&f.tickets_dir, "tickets")?;
    real_dir(&f.done_dir, "done")?;
    // A ticket file is read for a live lane only: its goal decides whether the lane counts.
    let mut lanes: Vec<LaneGoal> = Vec::new();
    let mut lane_lines: Vec<(u32, String)> = Vec::new();
    for r in &live {
        let line = match read_ticket(&f.tickets_dir, &r.ticket)?.goal.as_deref() {
            // a missing key is not unreadable data: the lane counts for no goal and says so
            None => Some(format!("lane={} goal=none", r.lane)),
            // a value the store lint never scanned is not printed: only the store ids are
            Some(g) => match goals.iter().find(|x| x.id == g) {
                None => Some(format!("lane={} counted=no reason=not-in-store", r.lane)),
                Some(x) if x.status != "open" => Some(format!("lane={} goal={} counted=no reason=closed", r.lane, x.id)),
                Some(_) => {
                    lanes.push(LaneGoal { lane: r.lane, goal: g.to_string() });
                    None
                }
            },
        };
        if let Some(line) = line {
            lane_lines.push((r.lane, line));
        }
    }
    lane_lines.sort_by_key(|(n, _)| *n);
    // Every done record is read at any age; the ticket of a fresh one alone is read, since only its goal
    // decides anything. A done ticket with no goal key, or with a closed or unknown one, counts for none
    // and prints nothing.
    let at = at_nanos(&f.at);
    let mut done: Vec<(String, Nanos)> = Vec::new();
    for d in read_done(&f.done_dir)? {
        // A record is fresh while its time is 0 to 30 minutes before `--at` (one without a usable time is never fresh).
        if let Some(t) = d.at.filter(|t| is_fresh(at, *t)) {
            if let Some(g) = read_ticket(&f.tickets_dir, &d.ticket)?.goal {
                done.push((g, t));
            }
        }
    }
    // The groups file: every line is checked, then a block for an id not in the store is exit 2; a block
    // for a closed goal is kept out of the walk (its paths are not stat'ed).
    let blocks = parse_groups(&read_groups(&f.groups)?)?;
    if let Some(b) = blocks.iter().find(|b| !goals.iter().any(|g| g.id == b.id)) {
        return Err(format!("the groups file names a goal not in the store at line {}", b.line));
    }
    // One line per open goal in add-row order.
    let mut lines = Vec::new();
    let mut groups_line = String::from("GROUPS:");
    let mut idle = false;
    for g in goals.iter().filter(|g| g.status == "open") {
        let v = verdict(g, f, &lanes, &done, blocks.iter().find(|b| b.id == g.id))?;
        lines.push(v.line);
        groups_line.push_str(&format!(" {}={}", g.id, v.state.word()));
        idle = idle || v.state == State::Idle;
    }
    lines.extend(lane_lines.into_iter().map(|(_, l)| l));
    lines.push(groups_line);
    Ok((lines, idle))
}

/// `harness goal status --store <absolute-file> --lanes-dir <absolute-dir> --config <file>
/// --tickets-dir <absolute-dir> --done-dir <absolute-dir> --groups <absolute-file>
/// --at <YYYY-MM-DDTHH:MM:SSZ>`: the entry point, after the global `--testmode` was taken. Exit 0 when no
/// open goal is IDLE; exit 1 when one or more is, with every line on stdout and stderr empty (the one
/// stated exception to the family rule that a non-zero exit prints nothing on stdout); exit 2 with stdout
/// empty and one stderr line `harness: error: <reason>` (no `GROUPS:` line then, so a turn-end bullet has
/// no line to count and the miss is counted: it fails closed).
pub fn status_cmd(rest: &[String], testmode: bool) -> i32 {
    let f = match take_flags(rest) {
        Ok(f) => f,
        Err(m) => return fail(&m),
    };
    match status(&f, testmode) {
        Ok((lines, idle)) => {
            for l in &lines {
                println!("{l}");
            }
            i32::from(idle)
        }
        Err(m) => fail(&m),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    /// A `.done` name that is not utf-8 is listed, so `read_done` refuses it: read lossily its stem holds
    /// U+FFFD, which is outside the id rule. No verb can show this where the file system refuses such a
    /// name (APFS answers EILSEQ, and the process test of `tests/goal_status_cli.rs` skips there), so the
    /// listing is called alone on raw bytes. With the names read through `to_str`, as the first build did,
    /// the name is dropped in silence and this test is red.
    #[test]
    fn a_done_name_that_is_not_utf8_is_listed_and_fails_the_id_rule() {
        let names = done_names([OsString::from_vec(b"t-\xff.done".to_vec()), OsString::from("t-ok.done"), OsString::from("t-ok.done.part"), OsString::from("note.txt")]);
        // the `.done` names alone, in byte order (U+FFFD sorts above every ASCII letter)
        assert_eq!(names, ["t-ok.done", "t-\u{FFFD}.done"]);
        let refused: Vec<String> = names.iter().filter_map(|n| n.strip_suffix(".done")).filter(|s| !name_ok(s)).map(str::to_string).collect();
        assert_eq!(refused, ["t-\u{FFFD}"]);
    }
}
