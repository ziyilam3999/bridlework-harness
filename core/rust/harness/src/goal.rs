//! `harness goal add | list | show | close | reword | check | mark | unmark` and `status` (`goal_status.rs`) (std only, Unix; `docs/goal.md` is the contract). A goal is
//! the parent of tickets with its own finish line, one per focus group (WAITING-232 A): goals that span tickets
//! had no record and no finish line (WAITING-228), because the ticket schema and the plan index hold no goal or
//! parent field. This module is the small store of goals, modelled on the owed store (`owed.rs`). The store file
//! sits in the private overlay, named by `--store <absolute-file>`, created once by hand as an empty file; no
//! verb creates it, so a wrong path cannot start a second store. No clock runs here: times arrive by `--at`.
//! A refusal names a field and a reason, no field value, except the id in the stdout
//! `goal refused id=<id> reason=<reason>` line of `check` and `show` (the id is scanned against the privacy
//! list first).
//! Exit codes: 0 ok; 1 a refused input; 2 usage, setup or a damaged store.

use crate::events::token_ok;
use crate::friction::{at_ok, jstr, proof_problem, P};
use crate::open_flags::OPEN_NOFOLLOW_NONBLOCK;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

pub const GOAL_USAGE: &str = "usage: harness goal add --store <absolute-file> --id <id> --at <YYYY-MM-DDTHH:MM:SSZ> --by <tag> --title <text> --done-when <line> --source <pointers> | goal list --store <absolute-file> [--open] | goal show --store <absolute-file> --id <id> | goal close --store <absolute-file> --id <id> --at <YYYY-MM-DDTHH:MM:SSZ> --by <tag> --status <met|dropped> (--ref <pointers> | --reason <text>) | goal reword --store <absolute-file> --id <id> --at <YYYY-MM-DDTHH:MM:SSZ> --by <tag> --done-when <line> --reason <line> | goal check --store <absolute-file> --id <id> | goal mark --store <absolute-file> --id <id> --at <YYYY-MM-DDTHH:MM:SSZ> --by <tag> --kind block --waiting <WAITING-n> --until <YYYY-MM-DDTHH:MM:SSZ> | goal mark --store <absolute-file> --id <id> --at <YYYY-MM-DDTHH:MM:SSZ> --by <tag> --kind pause --ref <pointers> | goal unmark --store <absolute-file> --id <id> --at <YYYY-MM-DDTHH:MM:SSZ> --by <tag> --kind <block|pause> | goal status --store <absolute-file> --lanes-dir <absolute-dir> --config <file> --tickets-dir <absolute-dir> --done-dir <absolute-dir> --groups <absolute-file> --at <YYYY-MM-DDTHH:MM:SSZ>";

/// At most this many bytes plus one are read; a store over this is a damaged store (exit 2).
const STORE_CAP: u64 = 4 * 1024 * 1024;
/// `id` and `by` are at most this many bytes.
const TOKEN_CAP: usize = 64;
/// `title`, `done_when` and `reason` are at most this many bytes.
const LINE_CAP: usize = 500;
/// A block mark ends at most this many seconds after it is written (WAITING-337 A).
const BLOCK_MAX_SECS: i64 = 4 * 60 * 60;
/// At most this many goals are active: `add` of one more and the unmark of a pause are refused (WAITING-335 A).
const ACTIVE_CAP: usize = 3;

/// One add row: `{"op":"add","id":..,"at":..,"by":..,"title":..,"done_when":..,"source":..}`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AddRow {
    pub id: String,
    pub at: String,
    pub by: String,
    pub title: String,
    pub done_when: String,
    pub source: String,
}

/// One close row: `{"op":"close","id":..,"at":..,"by":..,"status":..,"ref":..,"reason":..}`; `ref` and
/// `reason` are both present, the one that does not apply is empty.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CloseRow {
    pub id: String,
    pub at: String,
    pub by: String,
    pub status: String,
    pub reference: String,
    pub reason: String,
}

/// One reword row: `{"op":"reword","id":..,"at":..,"by":..,"done_when":..,"reason":..}`. It moves the finish
/// line of a goal (WAITING-229 Q4 A: reword, keep history): the line before it stays in the add row or in the
/// reword row before, with its time and reason.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RewordRow {
    pub id: String,
    pub at: String,
    pub by: String,
    pub done_when: String,
    pub reason: String,
}

/// One mark row (WAITING-343 A): a block mark is `{"op":"mark","id":..,"at":..,"by":..,"kind":"block",
/// "waiting":..,"until":..}`, a pause mark `{"op":"mark","id":..,"at":..,"by":..,"kind":"pause","ref":..}`. The
/// keys of the other kind are absent, so `waiting`, `until` and `reference` are empty where they do not apply.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MarkRow {
    pub id: String,
    pub at: String,
    pub by: String,
    /// `block` or `pause`.
    pub kind: String,
    /// A block mark: its WAITING number, `WAITING-` then 1 to 9 digits with no leading zero.
    pub waiting: String,
    /// A block mark: its end time, later than `at` and at most 4 hours after it.
    pub until: String,
    /// A pause mark: its proof pointers.
    pub reference: String,
}

/// One unmark row: `{"op":"unmark","id":..,"at":..,"by":..,"kind":..}` ends the open mark of that kind.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UnmarkRow {
    pub id: String,
    pub at: String,
    pub by: String,
    /// `block` or `pause`.
    pub kind: String,
}

/// A row of an open goal after its add row: the three rows `show` prints between the `added` line and the
/// closed line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Reword(RewordRow),
    Mark(MarkRow),
    Unmark(UnmarkRow),
}

/// One goal as the store holds it: added once, `open` until its close row sets `met` or `dropped`. `done_when`
/// is the line of the add row; the current finish line is the one of the last reword row, else that one. A
/// paused or blocked goal stays `open`: a pause mark hides it from the active count only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Goal {
    pub id: String,
    pub title: String,
    pub done_when: String,
    pub added_by: String,
    pub add_at: String,
    pub source: String,
    pub status: String,
    /// The reword, mark and unmark rows of the id, in store order.
    pub events: Vec<Event>,
    /// The close row, once the goal is `met` or `dropped`.
    pub close: Option<CloseRow>,
    /// The last block mark that no block unmark has ended; whether it is still open depends on the time asked of it.
    block: Option<MarkRow>,
    /// A pause mark was written and no pause unmark has ended it.
    paused: bool,
}

impl Goal {
    /// The reword rows of the id, in store order.
    fn rewords(&self) -> impl Iterator<Item = &RewordRow> {
        self.events.iter().filter_map(|e| match e {
            Event::Reword(r) => Some(r),
            _ => None,
        })
    }

    /// The current finish line: the `done_when` of the last reword row, else of the add row.
    fn current_done_when(&self) -> &str {
        self.rewords().last().map(|r| r.done_when.as_str()).unwrap_or(&self.done_when)
    }

    /// The `at` of the last row of the id: its last reword, mark or unmark row, else its add row. Every row
    /// is written at or after it, so it is the last row in store order. A close, a reword, a mark and an
    /// unmark compare their `at` with it.
    fn last_at(&self) -> &str {
        match self.events.last() {
            Some(Event::Reword(r)) => &r.at,
            Some(Event::Mark(m)) => &m.at,
            Some(Event::Unmark(u)) => &u.at,
            None => &self.add_at,
        }
    }

    /// True when a pause mark was written on the id and not unmarked; callers check the goal's status first,
    /// since closing a goal leaves this flag unchanged.
    fn is_paused(&self) -> bool {
        self.paused
    }

    /// A block mark of the id is open at `at`: one was written, no block unmark ended it, and `at` is before
    /// its `until` (both have one fixed format, so a string compare is a time compare). One past its `until`
    /// is ended, and may be renewed by a new mark.
    fn block_open_at(&self, at: &str) -> bool {
        self.block.as_ref().is_some_and(|b| at < b.until.as_str())
    }
}

enum Row {
    Add(AddRow),
    Close(CloseRow),
    Reword(RewordRow),
    Mark(MarkRow),
    Unmark(UnmarkRow),
}

// ---------------------------------------------------------------- field rules (one message each)

fn token_problem(s: &str, field: &str) -> Option<String> {
    if token_ok(s) && s.len() <= TOKEN_CAP {
        None
    } else {
        Some(format!("{field} must be a plain token: lowercase letters, digits, dash, underscore or dot, at most 64 bytes, not . or .."))
    }
}

fn at_problem(s: &str) -> Option<String> {
    if at_ok(s) {
        None
    } else {
        Some("at must be a UTC time written YYYY-MM-DDTHH:MM:SSZ".to_string())
    }
}

fn line_problem(s: &str, field: &str) -> Option<String> {
    if s.trim().is_empty() || s.len() > LINE_CAP || s.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')) {
        Some(format!("{field} must be one non-blank line of at most 500 bytes"))
    } else {
        None
    }
}

/// A finish line is a real line: blank, or only a dash, `tbd` or `?` (any case, after trimming), is none.
fn done_when_problem(s: &str) -> Option<String> {
    const BAD: &str = "done_when must be one non-blank line of at most 500 bytes, not only -, tbd or ?";
    if let Some(m) = line_problem(s, "done_when") {
        return Some(m);
    }
    let t = s.trim().to_ascii_lowercase();
    if matches!(t.as_str(), "-" | "tbd" | "?") { Some(BAD.to_string()) } else { None }
}

/// `source` holds `; `-separated proof pointers (the inbox proof grammar, checked by the one implementation).
fn source_problem(s: &str) -> Option<String> {
    proof_problem(s).map(|_| "source is not a valid pointer list".to_string())
}

fn status_problem(s: &str) -> Option<String> {
    if s == "met" || s == "dropped" {
        None
    } else {
        Some("status must be met or dropped".to_string())
    }
}

/// `ref` holds `; `-separated proof pointers (the inbox proof grammar, checked by the one implementation).
fn ref_problem(s: &str) -> Option<String> {
    proof_problem(s).map(|_| "ref is not a valid pointer list".to_string())
}

/// `waiting` is `WAITING-` then 1 to 9 digits with no leading zero (so `WAITING-0` and `WAITING-007` are none).
fn waiting_problem(s: &str) -> Option<String> {
    const BAD: &str = "waiting must be WAITING- then 1 to 9 digits with no leading zero";
    let ok = s.strip_prefix("WAITING-").is_some_and(|d| (1..=9).contains(&d.len()) && d.bytes().all(|c| c.is_ascii_digit()) && !d.starts_with('0'));
    if ok { None } else { Some(BAD.to_string()) }
}

/// The days since the epoch of a time that passed `at_ok` (Howard Hinnant's `days_from_civil`).
fn days(t: &str) -> i64 {
    let n = |r: std::ops::Range<usize>| t[r].parse::<i64>().unwrap_or(0);
    let (y, m, d) = (n(0..4), n(5..7), n(8..10));
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Seconds since the epoch of a time that passed `at_ok`.
pub(crate) fn epoch(t: &str) -> i64 {
    let n = |r: std::ops::Range<usize>| t[r].parse::<i64>().unwrap_or(0);
    days(t) * 86400 + n(11..13) * 3600 + n(14..16) * 60 + n(17..19)
}

/// `until` is a UTC time in the `at` form, later than `at` and at most 4 hours after it (exactly 4 hours is
/// accepted).
fn until_problem(at: &str, until: &str) -> Option<String> {
    if !at_ok(until) {
        Some("until must be a UTC time written YYYY-MM-DDTHH:MM:SSZ".to_string())
    } else if epoch(until) <= epoch(at) || epoch(until) - epoch(at) > BLOCK_MAX_SECS {
        Some("until must be later than at and at most 4 hours after it".to_string())
    } else {
        None
    }
}

fn kind_problem(s: &str) -> Option<String> {
    if s == "block" || s == "pause" { None } else { Some("kind must be block or pause".to_string()) }
}

/// Pairing, judged on values: an empty `ref` or `reason` counts as not given.
fn pairing_problem(status: &str, r: &str, reason: &str) -> Option<String> {
    match status {
        "met" if r.is_empty() || !reason.is_empty() => Some("status met needs --ref and takes no --reason".to_string()),
        "dropped" if reason.is_empty() || !r.is_empty() => Some("status dropped needs --reason and takes no --ref".to_string()),
        _ => None,
    }
}

/// The add-row rules, in the order they are checked.
fn add_row_problem(r: &AddRow) -> Option<String> {
    token_problem(&r.id, "id")
        .or_else(|| at_problem(&r.at))
        .or_else(|| token_problem(&r.by, "by"))
        .or_else(|| line_problem(&r.title, "title"))
        .or_else(|| done_when_problem(&r.done_when))
        .or_else(|| source_problem(&r.source))
}

/// The close-row rules, in the order they are checked: id, at, by, status, pairing, then ref (met) or reason
/// (dropped).
fn close_row_problem(r: &CloseRow) -> Option<String> {
    token_problem(&r.id, "id")
        .or_else(|| at_problem(&r.at))
        .or_else(|| token_problem(&r.by, "by"))
        .or_else(|| status_problem(&r.status))
        .or_else(|| pairing_problem(&r.status, &r.reference, &r.reason))
        .or_else(|| if r.status == "met" { ref_problem(&r.reference) } else { line_problem(&r.reason, "reason") })
}

/// The reword-row rules, in the order they are checked: id, at, by, done_when (the add rule), reason.
fn reword_row_problem(r: &RewordRow) -> Option<String> {
    token_problem(&r.id, "id")
        .or_else(|| at_problem(&r.at))
        .or_else(|| token_problem(&r.by, "by"))
        .or_else(|| done_when_problem(&r.done_when))
        .or_else(|| line_problem(&r.reason, "reason"))
}

/// The mark-row rules, in the order they are checked: id, at, by, then waiting and until (block) or ref (pause).
fn mark_row_problem(r: &MarkRow) -> Option<String> {
    token_problem(&r.id, "id")
        .or_else(|| at_problem(&r.at))
        .or_else(|| token_problem(&r.by, "by"))
        .or_else(|| if r.kind == "block" { waiting_problem(&r.waiting).or_else(|| until_problem(&r.at, &r.until)) } else { ref_problem(&r.reference) })
}

/// The unmark-row rules, in the order they are checked: id, at, by, kind.
fn unmark_row_problem(r: &UnmarkRow) -> Option<String> {
    token_problem(&r.id, "id").or_else(|| at_problem(&r.at)).or_else(|| token_problem(&r.by, "by")).or_else(|| kind_problem(&r.kind))
}

// ---------------------------------------------------------------- encode and parse

/// The add row as one line without its newline, keys in the order this module writes.
fn encode_add(r: &AddRow) -> String {
    format!(
        "{{\"op\":\"add\",\"id\":{},\"at\":{},\"by\":{},\"title\":{},\"done_when\":{},\"source\":{}}}",
        jstr(&r.id),
        jstr(&r.at),
        jstr(&r.by),
        jstr(&r.title),
        jstr(&r.done_when),
        jstr(&r.source)
    )
}

/// The close row as one line without its newline, keys in the order this module writes.
fn encode_close(r: &CloseRow) -> String {
    format!(
        "{{\"op\":\"close\",\"id\":{},\"at\":{},\"by\":{},\"status\":{},\"ref\":{},\"reason\":{}}}",
        jstr(&r.id),
        jstr(&r.at),
        jstr(&r.by),
        jstr(&r.status),
        jstr(&r.reference),
        jstr(&r.reason)
    )
}

/// The reword row as one line without its newline, keys in the order this module writes.
fn encode_reword(r: &RewordRow) -> String {
    format!("{{\"op\":\"reword\",\"id\":{},\"at\":{},\"by\":{},\"done_when\":{},\"reason\":{}}}", jstr(&r.id), jstr(&r.at), jstr(&r.by), jstr(&r.done_when), jstr(&r.reason))
}

/// The mark row as one line without its newline, keys in the order this module writes: the keys of its kind only.
fn encode_mark(r: &MarkRow) -> String {
    if r.kind == "block" {
        format!("{{\"op\":\"mark\",\"id\":{},\"at\":{},\"by\":{},\"kind\":\"block\",\"waiting\":{},\"until\":{}}}", jstr(&r.id), jstr(&r.at), jstr(&r.by), jstr(&r.waiting), jstr(&r.until))
    } else {
        format!("{{\"op\":\"mark\",\"id\":{},\"at\":{},\"by\":{},\"kind\":\"pause\",\"ref\":{}}}", jstr(&r.id), jstr(&r.at), jstr(&r.by), jstr(&r.reference))
    }
}

/// The unmark row as one line without its newline, keys in the order this module writes.
fn encode_unmark(r: &UnmarkRow) -> String {
    format!("{{\"op\":\"unmark\",\"id\":{},\"at\":{},\"by\":{},\"kind\":{}}}", jstr(&r.id), jstr(&r.at), jstr(&r.by), jstr(&r.kind))
}

/// Strict decode of one stored line without its newline. The reason is one of the store lint's literal
/// strings; it names no value.
fn parse_row(line: &str) -> Result<Row, String> {
    let mut p = P { b: line.as_bytes(), i: 0 };
    let pairs = p.object().map_err(|_| "not one JSON object of strings".to_string())?;
    p.ws();
    if p.i != p.b.len() {
        return Err("not one JSON object of strings".to_string());
    }
    let get = |k: &str| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    let mut keys: Vec<&str> = pairs.iter().map(|(n, _)| n.as_str()).collect();
    keys.sort_unstable();
    let same_set = |want: &mut Vec<&str>| {
        want.sort_unstable();
        keys == *want
    };
    match get("op").as_deref() {
        Some("add") => {
            if !same_set(&mut vec!["op", "id", "at", "by", "title", "done_when", "source"]) {
                return Err("the keys are not the key set of its op".to_string());
            }
            let row = AddRow {
                id: get("id").unwrap(),
                at: get("at").unwrap(),
                by: get("by").unwrap(),
                title: get("title").unwrap(),
                done_when: get("done_when").unwrap(),
                source: get("source").unwrap(),
            };
            if let Some(m) = add_row_problem(&row) {
                return Err(m);
            }
            Ok(Row::Add(row))
        }
        Some("close") => {
            if !same_set(&mut vec!["op", "id", "at", "by", "status", "ref", "reason"]) {
                return Err("the keys are not the key set of its op".to_string());
            }
            let row = CloseRow { id: get("id").unwrap(), at: get("at").unwrap(), by: get("by").unwrap(), status: get("status").unwrap(), reference: get("ref").unwrap(), reason: get("reason").unwrap() };
            if let Some(m) = close_row_problem(&row) {
                return Err(m);
            }
            Ok(Row::Close(row))
        }
        Some("reword") => {
            if !same_set(&mut vec!["op", "id", "at", "by", "done_when", "reason"]) {
                return Err("the keys are not the key set of its op".to_string());
            }
            let row = RewordRow { id: get("id").unwrap(), at: get("at").unwrap(), by: get("by").unwrap(), done_when: get("done_when").unwrap(), reason: get("reason").unwrap() };
            if let Some(m) = reword_row_problem(&row) {
                return Err(m);
            }
            Ok(Row::Reword(row))
        }
        Some("mark") => {
            // The key set is the one of the kind; a mark of another kind has no key set to be.
            let mut want = match get("kind").as_deref() {
                Some("block") => vec!["op", "id", "at", "by", "kind", "waiting", "until"],
                Some("pause") => vec!["op", "id", "at", "by", "kind", "ref"],
                _ => return Err("kind must be block or pause".to_string()),
            };
            if !same_set(&mut want) {
                return Err("the keys are not the key set of its op".to_string());
            }
            let row = MarkRow {
                id: get("id").unwrap(),
                at: get("at").unwrap(),
                by: get("by").unwrap(),
                kind: get("kind").unwrap(),
                waiting: get("waiting").unwrap_or_default(),
                until: get("until").unwrap_or_default(),
                reference: get("ref").unwrap_or_default(),
            };
            if let Some(m) = mark_row_problem(&row) {
                return Err(m);
            }
            Ok(Row::Mark(row))
        }
        Some("unmark") => {
            if !same_set(&mut vec!["op", "id", "at", "by", "kind"]) {
                return Err("the keys are not the key set of its op".to_string());
            }
            let row = UnmarkRow { id: get("id").unwrap(), at: get("at").unwrap(), by: get("by").unwrap(), kind: get("kind").unwrap() };
            if let Some(m) = unmark_row_problem(&row) {
                return Err(m);
            }
            Ok(Row::Unmark(row))
        }
        _ => Err("op must be add, close, reword, mark or unmark".to_string()),
    }
}

/// The first privacy hit of one stored row as (field, classes), in key order.
fn row_hit(ctx: &crate::scan::Ctx, row: &Row) -> Option<(&'static str, String)> {
    let fields: Vec<(&'static str, &str)> = match row {
        Row::Add(r) => vec![("id", r.id.as_str()), ("at", r.at.as_str()), ("by", r.by.as_str()), ("title", r.title.as_str()), ("done_when", r.done_when.as_str()), ("source", r.source.as_str())],
        Row::Close(r) => vec![("id", r.id.as_str()), ("at", r.at.as_str()), ("by", r.by.as_str()), ("status", r.status.as_str()), ("ref", r.reference.as_str()), ("reason", r.reason.as_str())],
        Row::Reword(r) => vec![("id", r.id.as_str()), ("at", r.at.as_str()), ("by", r.by.as_str()), ("done_when", r.done_when.as_str()), ("reason", r.reason.as_str())],
        Row::Mark(r) => vec![("id", r.id.as_str()), ("at", r.at.as_str()), ("by", r.by.as_str()), ("kind", r.kind.as_str()), ("waiting", r.waiting.as_str()), ("until", r.until.as_str()), ("ref", r.reference.as_str())],
        Row::Unmark(r) => vec![("id", r.id.as_str()), ("at", r.at.as_str()), ("by", r.by.as_str()), ("kind", r.kind.as_str())],
    };
    fields.iter().find_map(|(name, value)| {
        let hits = crate::scan::scan_text(ctx, "goal.store", value);
        if hits.is_empty() {
            None
        } else {
            Some((*name, hits.iter().map(|h| h.class).collect::<Vec<&str>>().join(", ")))
        }
    })
}

// ---------------------------------------------------------------- the store lint

/// The one store criterion for every verb: cap, utf-8, a torn last line, the first bad row, then the first
/// privacy hit, over the bytes of the locked handle. `Err` is the message after `harness: error: `; `Ok` is
/// the goals in add-row order.
fn read_store_locked(f: &fs::File, ctx: &crate::scan::Ctx) -> Result<Vec<Goal>, String> {
    let mut buf = Vec::new();
    f.take(STORE_CAP + 1).read_to_end(&mut buf).map_err(|_| "the goal store cannot be opened".to_string())?;
    if buf.len() as u64 > STORE_CAP {
        return Err(format!("the goal store is over {STORE_CAP} bytes"));
    }
    let text = String::from_utf8(buf).map_err(|_| "the goal store is not utf-8".to_string())?;
    if !text.is_empty() && !text.ends_with('\n') {
        let n = text.bytes().filter(|b| *b == b'\n').count() + 1;
        return Err(format!("the goal store has a torn last line at line {n}"));
    }
    let mut rows: Vec<(usize, Row)> = Vec::new();
    let mut problems: Vec<(usize, String)> = Vec::new();
    let mut line_no = 0;
    let mut start = 0;
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' {
            line_no += 1;
            match parse_row(&text[start..i]) {
                Ok(r) => rows.push((line_no, r)),
                Err(e) => problems.push((line_no, e)),
            }
            start = i + 1;
        }
    }
    // The cross rules, row by row in file order (every row after an add names an earlier add row). A row with
    // a cross problem is not applied: the goal keeps the state its good rows gave it.
    let mut goals: Vec<Goal> = Vec::new();
    for (line, row) in &rows {
        match row {
            Row::Add(a) => {
                if goals.iter().any(|g| g.id == a.id) {
                    problems.push((*line, "id is added twice".to_string()));
                } else {
                    goals.push(Goal {
                        id: a.id.clone(),
                        title: a.title.clone(),
                        done_when: a.done_when.clone(),
                        added_by: a.by.clone(),
                        add_at: a.at.clone(),
                        source: a.source.clone(),
                        status: "open".to_string(),
                        events: Vec::new(),
                        close: None,
                        block: None,
                        paused: false,
                    });
                }
            }
            Row::Reword(r) => {
                let Some(pos) = goals.iter().position(|g| g.id == r.id) else {
                    problems.push((*line, "reword names no earlier added id".to_string()));
                    continue;
                };
                if goals[pos].status != "open" {
                    problems.push((*line, "reword follows the close of its id".to_string()));
                } else if r.at.as_str() < goals[pos].last_at() {
                    problems.push((*line, "reword is before the last row of its id".to_string()));
                } else {
                    goals[pos].events.push(Event::Reword(r.clone()));
                }
            }
            Row::Mark(m) => {
                let Some(pos) = goals.iter().position(|g| g.id == m.id) else {
                    problems.push((*line, "mark names no earlier added id".to_string()));
                    continue;
                };
                let g = &mut goals[pos];
                if g.status != "open" {
                    problems.push((*line, "mark follows the close of its id".to_string()));
                } else if m.at.as_str() < g.last_at() {
                    problems.push((*line, "mark is before the last row of its id".to_string()));
                } else if m.kind == "block" && g.block_open_at(&m.at) {
                    problems.push((*line, "a block mark while another block mark of its id is open".to_string()));
                } else if m.kind == "pause" && g.paused {
                    problems.push((*line, "a pause mark while its id is paused".to_string()));
                } else {
                    if m.kind == "block" {
                        // a block past its until is renewed: the new mark is the open one
                        g.block = Some(m.clone());
                    } else {
                        g.paused = true;
                    }
                    g.events.push(Event::Mark(m.clone()));
                }
            }
            Row::Unmark(u) => {
                // Each case of an unmark that ends nothing is one reason: an unknown id, a closed id, a time
                // before the last row, and a mark of its kind that is not open (never written, ended, or a
                // block past its until).
                let Some(pos) = goals.iter().position(|g| g.id == u.id) else {
                    problems.push((*line, "unmark names no open mark of its kind".to_string()));
                    continue;
                };
                let g = &mut goals[pos];
                let open = g.status == "open" && u.at.as_str() >= g.last_at() && if u.kind == "block" { g.block_open_at(&u.at) } else { g.paused };
                if !open {
                    problems.push((*line, "unmark names no open mark of its kind".to_string()));
                    continue;
                }
                if u.kind == "block" {
                    g.block = None;
                } else {
                    g.paused = false;
                }
                g.events.push(Event::Unmark(u.clone()));
            }
            Row::Close(c) => {
                let Some(pos) = goals.iter().position(|g| g.id == c.id) else {
                    problems.push((*line, "close names no earlier added id".to_string()));
                    continue;
                };
                if goals[pos].status != "open" {
                    problems.push((*line, "id is closed twice".to_string()));
                } else if c.at.as_str() < goals[pos].last_at() {
                    problems.push((*line, "close is before the last row of its id".to_string()));
                } else {
                    goals[pos].status = c.status.clone();
                    goals[pos].close = Some(c.clone());
                }
            }
        }
    }
    // The first bad line wins; a line with a field problem holds no cross problem (it is not a row).
    problems.sort_by_key(|(n, _)| *n);
    if let Some((n, m)) = problems.first() {
        return Err(format!("the goal store has a bad row at line {n}: {m}"));
    }
    for (n, row) in &rows {
        if let Some((name, classes)) = row_hit(ctx, row) {
            return Err(format!("the goal store has a privacy hit at line {n} in field {name} ({classes})"));
        }
    }
    Ok(goals)
}

// ---------------------------------------------------------------- the store file

/// Steps (6) and (7) of add: a no-follow stat of the store path (a linked parent folder is accepted, only
/// the last part must not be a link), then `open_store_handle`. The stat refuses a link, a folder or a fifo
/// as `not a regular file`; a link swapped in after the stat fails the open itself. `Err` is the message
/// after `harness: error: `.
fn open_store(path: &Path, write: bool) -> Result<fs::File, String> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err("the goal store does not exist".to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotADirectory => return Err("the goal store does not exist".to_string()),
        Err(_) => return Err("the goal store cannot be opened".to_string()),
        Ok(m) if !m.file_type().is_file() => return Err("the goal store is not a regular file".to_string()),
        Ok(_) => {}
    }
    open_store_handle(path, write)
}

/// The open alone (step 7): O_NOFOLLOW and O_NONBLOCK, read-only for the reads, read and append for add,
/// close and reword, no create. O_NOFOLLOW makes a link at the path fail the open itself, for a read as for
/// a write, so nothing is ever written through a link. O_NONBLOCK makes the open of a fifo return at once
/// instead of blocking, and the handle is re-checked to be a regular file, so a path swapped for a fifo or
/// a folder after the stat is still refused. `Err` is the message after `harness: error: `.
fn open_store_handle(path: &Path, write: bool) -> Result<fs::File, String> {
    let mut o = fs::OpenOptions::new();
    o.read(true);
    if write {
        o.append(true);
    }
    let f = o.custom_flags(OPEN_NOFOLLOW_NONBLOCK).open(path).map_err(|_| "the goal store cannot be opened".to_string())?;
    if !f.metadata().map(|m| m.is_file()).unwrap_or(false) {
        return Err("the goal store is not a regular file".to_string());
    }
    Ok(f)
}

/// One whole line plus newline, then sync; on a write or sync error the file is cut back to its old length
/// before the caller reports the failure.
fn append_line(f: &mut fs::File, line: &str) -> Result<(), ()> {
    let Ok(old_len) = f.metadata().map(|m| m.len()) else {
        return Err(());
    };
    let mut buf = line.as_bytes().to_vec();
    buf.push(b'\n');
    if f.write_all(&buf).and_then(|()| f.sync_all()).is_err() {
        let _ = f.set_len(old_len);
        return Err(());
    }
    Ok(())
}

// ---------------------------------------------------------------- flags

/// The `--flag value` parser of add, close, reword, show, check, mark and unmark: each listed flag at most
/// once, one value
/// (a value that starts with `--` is taken as the value; a first `--testmode` and its word were taken by the
/// global parser). `status` (`goal_status.rs`) parses its flags with it too.
pub(crate) fn take_value_flags(a: &[String], allowed: &[&str]) -> Result<std::collections::HashMap<String, String>, String> {
    let mut m = std::collections::HashMap::new();
    let mut it = a.iter();
    while let Some(arg) = it.next() {
        let Some(name) = arg.strip_prefix("--") else {
            return Err("an unexpected argument".to_string());
        };
        if !allowed.contains(&name) {
            return Err("unknown option".to_string());
        }
        let Some(v) = it.next() else {
            return Err("a flag is missing its value".to_string());
        };
        if m.insert(name.to_string(), v.clone()).is_some() {
            return Err("a flag was given twice".to_string());
        }
    }
    Ok(m)
}

/// The list parser: `--store <file>` and the valueless `--open`.
fn take_list_flags(a: &[String]) -> Result<(Option<String>, bool), String> {
    let mut store: Option<String> = None;
    let mut open = false;
    let mut it = a.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--open" => {
                if open {
                    return Err("a flag was given twice".to_string());
                }
                open = true;
            }
            "--store" => {
                let Some(v) = it.next() else {
                    return Err("a flag is missing its value".to_string());
                };
                if store.replace(v.clone()).is_some() {
                    return Err("a flag was given twice".to_string());
                }
            }
            s if s.starts_with("--") => return Err("unknown option".to_string()),
            _ => return Err("an unexpected argument".to_string()),
        }
    }
    Ok((store, open))
}

fn store_path(v: &str) -> Result<PathBuf, String> {
    let p = PathBuf::from(v);
    if !p.is_absolute() {
        return Err("--store must be an absolute path".to_string());
    }
    Ok(p)
}

/// The privacy scan of a new row's fields, in the stated order: a hit names the field and the classes.
fn scan_hit(ctx: &crate::scan::Ctx, surface: &str, fields: &[(&str, &str)]) -> Option<String> {
    for (name, value) in fields {
        let hits = crate::scan::scan_text(ctx, surface, value);
        if !hits.is_empty() {
            let classes: Vec<&str> = hits.iter().map(|h| h.class).collect();
            return Some(format!("field {name} has a privacy hit ({})", classes.join(", ")));
        }
    }
    None
}

/// The privacy list, before any row is scanned or any store byte is read: without it the verb fails closed.
fn privacy_list(read: bool) -> Result<crate::overlay::List, i32> {
    crate::overlay::load().map_err(|_| {
        fail(if read { "no privacy list configured: an unscanned store is never read" } else { "no privacy list configured: an unscanned row is never stored" })
    })
}

/// The store opened and locked, exclusive for a write and shared for a read. `Err` is the message after `harness: error: `.
fn open_locked(store: &Path, write: bool) -> Result<fs::File, String> {
    let file = open_store(store, write)?;
    // One critical section from the read to the write: the id checks below cannot race another writer.
    let locked = if write { file.lock() } else { file.lock_shared() };
    locked.map_err(|_| "the goal store cannot be locked".to_string())?;
    Ok(file)
}

/// The store opened and locked (exclusive for a write, shared for a read), then linted. `Err` is the exit
/// code already reported.
fn locked_goals(store: &Path, write: bool, ctx: &crate::scan::Ctx) -> Result<(fs::File, Vec<Goal>), i32> {
    let file = match open_locked(store, write) {
        Ok(f) => f,
        Err(m) => return Err(fail(&m)),
    };
    match read_store_locked(&file, ctx) {
        Ok(v) => Ok((file, v)),
        Err(m) => Err(fail(&m)),
    }
}

/// For the goal step of `harness ticket intake --goal-store` (`intake.rs`): the store read as `check` reads
/// it, without the verdict. The caller loads the privacy list first, as every verb does; then the stat, the
/// read-only open, the shared lock and the store lint over the bytes of the locked handle, so a close in
/// flight is either wholly before or wholly after this read. The handle, and with it the lock, is dropped at
/// the return. `Err` is the message after `harness: error: `.
pub(crate) fn intake_store(store: &Path, ctx: &crate::scan::Ctx) -> Result<Vec<Goal>, String> {
    let file = open_locked(store, false)?;
    read_store_locked(&file, ctx)
}

// ---------------------------------------------------------------- the verbs

fn fail(m: &str) -> i32 {
    eprintln!("harness: error: {m}");
    2
}

fn refuse(m: &str) -> i32 {
    eprintln!("harness: goal refused: {m}");
    1
}

const TOKEN_RULE: &str = "id must be a plain token: lowercase letters, digits, dash, underscore or dot, at most 64 bytes, not . or ..";

/// The cap over the given goals (WAITING-335 A): a goal is active when it is open and not paused, a
/// block-marked goal is active. With 3 or more of them active, the answer is the refusal, naming every
/// active id in add-row order.
fn at_cap<'a>(goals: impl Iterator<Item = &'a Goal>) -> Option<String> {
    let ids: Vec<&str> = goals.filter(|g| g.status == "open" && !g.paused).map(|g| g.id.as_str()).collect();
    (ids.len() >= ACTIVE_CAP).then(|| format!("{} goals are active: {}", ids.len(), ids.join(", ")))
}

/// `harness goal add --store <absolute-file> --id <id> --at <t> --by <tag> --title <text> --done-when <line>
/// --source <pointers>`: flags (2), store path (2), the field rules (1), the privacy list (2), the scan of
/// the new row (1), the store stat and open (2), the exclusive lock (2), the store lint (2), the repeated-id
/// check (1), the cap (1: 3 or more goals active), then one appended, synced line. A refusal in any step
/// before the write leaves the store byte-identical and creates no file.
fn add_cmd(rest: &[String], testmode: bool) -> i32 {
    let o = match take_value_flags(rest, &["store", "id", "at", "by", "title", "done-when", "source"]) {
        Ok(o) => o,
        Err(m) => return fail(&m),
    };
    for k in ["store", "id", "at", "by", "title", "done-when", "source"] {
        if !o.contains_key(k) {
            return fail(&format!("--{k} is required"));
        }
    }
    let store = match store_path(&o["store"]) {
        Ok(p) => p,
        Err(m) => return fail(&m),
    };
    let row = AddRow { id: o["id"].clone(), at: o["at"].clone(), by: o["by"].clone(), title: o["title"].clone(), done_when: o["done-when"].clone(), source: o["source"].clone() };
    if let Some(m) = add_row_problem(&row) {
        return refuse(&m);
    }
    let list = match privacy_list(false) {
        Ok(l) => l,
        Err(c) => return c,
    };
    let ctx = crate::scan::Ctx { list: &list, testmode };
    if let Some(m) = scan_hit(&ctx, "goal.add", &[("id", &row.id), ("at", &row.at), ("by", &row.by), ("title", &row.title), ("done_when", &row.done_when), ("source", &row.source)]) {
        return refuse(&m);
    }
    let (mut file, goals) = match locked_goals(&store, true, &ctx) {
        Ok(v) => v,
        Err(c) => return c,
    };
    if goals.iter().any(|g| g.id == row.id) {
        return refuse("id is already in the store");
    }
    if let Some(m) = at_cap(goals.iter()) {
        return refuse(&m);
    }
    match append_line(&mut file, &encode_add(&row)) {
        Ok(()) => {
            println!("goal added id={} state=open", row.id);
            0
        }
        Err(()) => fail("the goal store cannot be written"),
    }
}

/// `harness goal list --store <absolute-file> [--open]`: flags and store path (2), the privacy list (2), the
/// stat, the read-only open and the shared lock (2), the store lint (2), then the listing: one line per goal
/// in the order of its add row, then one count line. Ids, state words and counts only: no title, done_when,
/// source, ref or reason text is printed, and a reword row changes nothing here. list writes nothing.
fn list_cmd(rest: &[String], testmode: bool) -> i32 {
    let (store_flag, open_only) = match take_list_flags(rest) {
        Ok(v) => v,
        Err(m) => return fail(&m),
    };
    let Some(store_s) = store_flag else {
        return fail("--store is required");
    };
    let store = match store_path(&store_s) {
        Ok(p) => p,
        Err(m) => return fail(&m),
    };
    let list = match privacy_list(true) {
        Ok(l) => l,
        Err(c) => return c,
    };
    let ctx = crate::scan::Ctx { list: &list, testmode };
    let (_, goals) = match locked_goals(&store, false, &ctx) {
        Ok(v) => v,
        Err(c) => return c,
    };
    let count = |s: &str| goals.iter().filter(|g| g.status == s).count();
    if open_only {
        for g in goals.iter().filter(|g| g.status == "open") {
            println!("goal id={} state=open", g.id);
        }
        println!("goal open={}", count("open"));
    } else {
        for g in &goals {
            println!("goal id={} state={}", g.id, g.status);
        }
        println!("goal open={} met={} dropped={}", count("open"), count("met"), count("dropped"));
    }
    0
}

/// `harness goal show --store <absolute-file> --id <id>`: flags (2), store path (2), the id rule (1), the
/// privacy list (2), the scan of the id (1: it is printed), the stat, the read-only open and the shared lock
/// (2), the store lint (2), then the goal's lines. Unlike `owed list`, `show` prints the stored text; the
/// rows were scanned on write and are scanned again on this read. A goal with no reword and no mark row
/// prints as it always did; with n reword rows the current line is the `done_when`, a `done_when_changes:
/// <n>` line follows it, and after the `added` line come the reword, mark and unmark lines in store order,
/// then the closed line.
fn show_cmd(rest: &[String], testmode: bool) -> i32 {
    let o = match take_value_flags(rest, &["store", "id"]) {
        Ok(o) => o,
        Err(m) => return fail(&m),
    };
    for k in ["store", "id"] {
        if !o.contains_key(k) {
            return fail(&format!("--{k} is required"));
        }
    }
    let store = match store_path(&o["store"]) {
        Ok(p) => p,
        Err(m) => return fail(&m),
    };
    let id = o["id"].clone();
    if token_problem(&id, "id").is_some() {
        return refuse(TOKEN_RULE);
    }
    let list = match privacy_list(true) {
        Ok(l) => l,
        Err(c) => return c,
    };
    let ctx = crate::scan::Ctx { list: &list, testmode };
    if let Some(m) = scan_hit(&ctx, "goal.show", &[("id", &id)]) {
        return refuse(&m);
    }
    let (_, goals) = match locked_goals(&store, false, &ctx) {
        Ok(v) => v,
        Err(c) => return c,
    };
    let Some(g) = goals.iter().find(|g| g.id == id) else {
        println!("goal refused id={id} reason=unknown");
        return 1;
    };
    println!("goal id={} state={}", g.id, g.status);
    println!("title: {}", g.title);
    println!("done_when: {}", g.current_done_when());
    let n_rewords = g.rewords().count();
    if n_rewords > 0 {
        println!("done_when_changes: {n_rewords}");
    }
    println!("added {} by {} source: {}", g.add_at, g.added_by, g.source);
    // Each reword line names the line it replaced: the one of the reword row before, else of the add row.
    let mut was = g.done_when.as_str();
    for e in &g.events {
        match e {
            Event::Reword(r) => {
                println!("reworded {} by {} was: {was} reason: {}", r.at, r.by, r.reason);
                was = &r.done_when;
            }
            Event::Mark(m) if m.kind == "block" => println!("marked {} by {} block waiting={} until={}", m.at, m.by, m.waiting, m.until),
            Event::Mark(m) => println!("marked {} by {} pause ref: {}", m.at, m.by, m.reference),
            Event::Unmark(u) => println!("unmarked {} by {} {}", u.at, u.by, u.kind),
        }
    }
    if let Some(c) = &g.close {
        if c.status == "met" {
            println!("closed {} by {} ref: {}", c.at, c.by, c.reference);
        } else {
            println!("closed {} by {} reason: {}", c.at, c.by, c.reason);
        }
    }
    0
}

/// `harness goal close --store <absolute-file> --id <id> --at <t> --by <tag> --status <met|dropped>
/// (--ref <pointers> | --reason <text>)`: flags (2), store path (2), the close-row rules (1), the privacy
/// list (2), the scan of the new row (1), the stat, open, exclusive lock and store lint of add (2), then the
/// id checks (1) and one appended, synced close row. `met` carries proof pointers: a close of `met` without a
/// valid `--ref` is refused (WAITING-229).
fn close_cmd(rest: &[String], testmode: bool) -> i32 {
    let o = match take_value_flags(rest, &["store", "id", "at", "by", "status", "ref", "reason"]) {
        Ok(o) => o,
        Err(m) => return fail(&m),
    };
    for k in ["store", "id", "at", "by", "status"] {
        if !o.contains_key(k) {
            return fail(&format!("--{k} is required"));
        }
    }
    let store = match store_path(&o["store"]) {
        Ok(p) => p,
        Err(m) => return fail(&m),
    };
    let row = CloseRow { id: o["id"].clone(), at: o["at"].clone(), by: o["by"].clone(), status: o["status"].clone(), reference: o.get("ref").cloned().unwrap_or_default(), reason: o.get("reason").cloned().unwrap_or_default() };
    if let Some(m) = close_row_problem(&row) {
        return refuse(&m);
    }
    let list = match privacy_list(false) {
        Ok(l) => l,
        Err(c) => return c,
    };
    let ctx = crate::scan::Ctx { list: &list, testmode };
    if let Some(m) = scan_hit(&ctx, "goal.close", &[("id", &row.id), ("at", &row.at), ("by", &row.by), ("status", &row.status), ("ref", &row.reference), ("reason", &row.reason)]) {
        return refuse(&m);
    }
    let (mut file, goals) = match locked_goals(&store, true, &ctx) {
        Ok(v) => v,
        Err(c) => return c,
    };
    let Some(g) = goals.iter().find(|g| g.id == row.id) else {
        return refuse("id is not in the store");
    };
    if g.status != "open" {
        return refuse("id is already closed");
    }
    // Both times have one fixed format, so a string compare is a time compare. The last row of an open goal
    // is its add row, or its last reword row once the finish line moved.
    if row.at.as_str() < g.last_at() {
        return refuse("at is before the last row of the id");
    }
    match append_line(&mut file, &encode_close(&row)) {
        Ok(()) => {
            println!("goal closed id={} state={}", row.id, row.status);
            0
        }
        Err(()) => fail("the goal store cannot be written"),
    }
}

/// `harness goal reword --store <absolute-file> --id <id> --at <t> --by <tag> --done-when <line>
/// --reason <line>`: flags (2), store path (2), the reword-row rules (1), the privacy list (2), the scan of
/// the new row (1), the stat, open, exclusive lock and store lint of add (2), then the id checks (1) and one
/// appended, synced reword row. The row moves the finish line of the goal and keeps the old line, with its
/// time and reason, in the row it came from (WAITING-229 Q4 A: reword, keep history).
fn reword_cmd(rest: &[String], testmode: bool) -> i32 {
    let o = match take_value_flags(rest, &["store", "id", "at", "by", "done-when", "reason"]) {
        Ok(o) => o,
        Err(m) => return fail(&m),
    };
    for k in ["store", "id", "at", "by", "done-when", "reason"] {
        if !o.contains_key(k) {
            return fail(&format!("--{k} is required"));
        }
    }
    let store = match store_path(&o["store"]) {
        Ok(p) => p,
        Err(m) => return fail(&m),
    };
    let row = RewordRow { id: o["id"].clone(), at: o["at"].clone(), by: o["by"].clone(), done_when: o["done-when"].clone(), reason: o["reason"].clone() };
    if let Some(m) = reword_row_problem(&row) {
        return refuse(&m);
    }
    let list = match privacy_list(false) {
        Ok(l) => l,
        Err(c) => return c,
    };
    let ctx = crate::scan::Ctx { list: &list, testmode };
    if let Some(m) = scan_hit(&ctx, "goal.reword", &[("id", &row.id), ("at", &row.at), ("by", &row.by), ("done_when", &row.done_when), ("reason", &row.reason)]) {
        return refuse(&m);
    }
    let (mut file, goals) = match locked_goals(&store, true, &ctx) {
        Ok(v) => v,
        Err(c) => return c,
    };
    let Some(g) = goals.iter().find(|g| g.id == row.id) else {
        return refuse("id is not in the store");
    };
    if g.status != "open" {
        return refuse("id is already closed");
    }
    if row.at.as_str() < g.last_at() {
        return refuse("at is before the last row of the id");
    }
    if row.done_when == g.current_done_when() {
        return refuse("done_when is the current finish line of the id");
    }
    match append_line(&mut file, &encode_reword(&row)) {
        Ok(()) => {
            println!("goal reworded id={} changes={}", row.id, g.rewords().count() + 1);
            0
        }
        Err(()) => fail("the goal store cannot be written"),
    }
}

/// The flags and `--store` path of `mark`, read once in order, each exit 2 (usage): flag form
/// (`take_value_flags`), the common required flags (`store`, `id`, `at`, `by`, `kind`), `--store` absolute
/// (`store_path`), the `--kind` value (`block` or `pause`), a flag of the other kind (`--ref` with `block`;
/// `--waiting`, then `--until`, with `pause`), then the required flags of the kind (`waiting`, then `until`,
/// for `block`; `ref` for `pause`).
fn mark_flags(rest: &[String]) -> Result<(PathBuf, MarkRow), i32> {
    const ALL: [&str; 8] = ["store", "id", "at", "by", "kind", "waiting", "until", "ref"];
    let o = match take_value_flags(rest, &ALL) {
        Ok(o) => o,
        Err(m) => return Err(fail(&m)),
    };
    for k in ["store", "id", "at", "by", "kind"] {
        if !o.contains_key(k) {
            return Err(fail(&format!("--{k} is required")));
        }
    }
    let store = match store_path(&o["store"]) {
        Ok(p) => p,
        Err(m) => return Err(fail(&m)),
    };
    let kind = o["kind"].clone();
    if kind != "block" && kind != "pause" {
        return Err(fail("kind must be block or pause"));
    }
    let only = |flag: &str, k: &str| match o.contains_key(flag) {
        true => Some(fail(&format!("--{flag} is taken only with --kind {k}"))),
        false => None,
    };
    if kind == "block" {
        if let Some(c) = only("ref", "pause") {
            return Err(c);
        }
        for k in ["waiting", "until"] {
            if !o.contains_key(k) {
                return Err(fail(&format!("--{k} is required")));
            }
        }
    } else {
        for flag in ["waiting", "until"] {
            if let Some(c) = only(flag, "block") {
                return Err(c);
            }
        }
        if !o.contains_key("ref") {
            return Err(fail("--ref is required"));
        }
    }
    let row = MarkRow { id: o["id"].clone(), at: o["at"].clone(), by: o["by"].clone(), kind, waiting: o.get("waiting").cloned().unwrap_or_default(), until: o.get("until").cloned().unwrap_or_default(), reference: o.get("ref").cloned().unwrap_or_default() };
    Ok((store, row))
}

/// `harness goal mark --store <absolute-file> --id <id> --at <t> --by <tag> --kind block --waiting <WAITING-n>
/// --until <t> | ... --kind pause --ref <pointers>`: flag form and common required flags (2: `store`, `id`,
/// `at`, `by`, `kind`), store path (2), the `--kind` value (2), a flag of the other kind (2), the required
/// flags of the kind (2), the mark-row rules (1), the privacy list (2), the scan of the new row (1), steps
/// (6) to (9) of add, then, exit 1 with the store unchanged: `id is not in the store`, `id is already
/// closed`, `at is before the last row of the id`, a block mark while one of the id is open at `--at` (one
/// past its `until` may be renewed), a pause mark while the id is paused; then one mark row, written and
/// synced. Success: exit 0, stdout `goal marked id=<id> kind=<block|pause>`. The cap is not checked here: a
/// mark adds no goal.
fn mark_cmd(rest: &[String], testmode: bool) -> i32 {
    let (store, row) = match mark_flags(rest) {
        Ok(v) => v,
        Err(c) => return c,
    };
    if let Some(m) = mark_row_problem(&row) {
        return refuse(&m);
    }
    let list = match privacy_list(false) {
        Ok(l) => l,
        Err(c) => return c,
    };
    let ctx = crate::scan::Ctx { list: &list, testmode };
    if let Some(m) = scan_hit(&ctx, "goal.mark", &[("id", &row.id), ("at", &row.at), ("by", &row.by), ("kind", &row.kind), ("waiting", &row.waiting), ("until", &row.until), ("ref", &row.reference)]) {
        return refuse(&m);
    }
    let (mut file, goals) = match locked_goals(&store, true, &ctx) {
        Ok(v) => v,
        Err(c) => return c,
    };
    let Some(g) = goals.iter().find(|g| g.id == row.id) else {
        return refuse("id is not in the store");
    };
    if g.status != "open" {
        return refuse("id is already closed");
    }
    if row.at.as_str() < g.last_at() {
        return refuse("at is before the last row of the id");
    }
    if row.kind == "block" && g.block_open_at(&row.at) {
        return refuse("a block mark of the id is open");
    }
    if row.kind == "pause" && g.is_paused() {
        return refuse("the id is paused");
    }
    match append_line(&mut file, &encode_mark(&row)) {
        Ok(()) => {
            println!("goal marked id={} kind={}", row.id, row.kind);
            0
        }
        Err(()) => fail("the goal store cannot be written"),
    }
}

/// `harness goal unmark --store <absolute-file> --id <id> --at <t> --by <tag> --kind <block|pause>`: flags
/// (2), store path (2), the unmark-row rules (1: a `--kind` other than `block` or `pause` is exit 1 once the
/// flags hold it), the privacy list (2), the scan of the new row (1), steps (6) to (9) of add, then, exit 1
/// with the store unchanged: `id is not in the store`, `id is already closed`, `at is before the last row
/// of the id`, no mark of the kind open at `--at` (never written, already ended, or a block past its
/// `until`); for a pause, the cap over the other goals: 3 or more of them active refuses the unmark, since
/// the goal would be a 4th; then one unmark row, written and synced. Success: exit 0, stdout `goal unmarked
/// id=<id> kind=<block|pause>`.
fn unmark_cmd(rest: &[String], testmode: bool) -> i32 {
    let o = match take_value_flags(rest, &["store", "id", "at", "by", "kind"]) {
        Ok(o) => o,
        Err(m) => return fail(&m),
    };
    for k in ["store", "id", "at", "by", "kind"] {
        if !o.contains_key(k) {
            return fail(&format!("--{k} is required"));
        }
    }
    let store = match store_path(&o["store"]) {
        Ok(p) => p,
        Err(m) => return fail(&m),
    };
    let row = UnmarkRow { id: o["id"].clone(), at: o["at"].clone(), by: o["by"].clone(), kind: o["kind"].clone() };
    if let Some(m) = unmark_row_problem(&row) {
        return refuse(&m);
    }
    let list = match privacy_list(false) {
        Ok(l) => l,
        Err(c) => return c,
    };
    let ctx = crate::scan::Ctx { list: &list, testmode };
    if let Some(m) = scan_hit(&ctx, "goal.unmark", &[("id", &row.id), ("at", &row.at), ("by", &row.by), ("kind", &row.kind)]) {
        return refuse(&m);
    }
    let (mut file, goals) = match locked_goals(&store, true, &ctx) {
        Ok(v) => v,
        Err(c) => return c,
    };
    let Some(g) = goals.iter().find(|g| g.id == row.id) else {
        return refuse("id is not in the store");
    };
    if g.status != "open" {
        return refuse("id is already closed");
    }
    if row.at.as_str() < g.last_at() {
        return refuse("at is before the last row of the id");
    }
    let open = if row.kind == "block" { g.block_open_at(&row.at) } else { g.is_paused() };
    if !open {
        return refuse(&format!("no {} mark of the id is open", row.kind));
    }
    if row.kind == "pause" {
        if let Some(m) = at_cap(goals.iter().filter(|g| g.id != row.id)) {
            return refuse(&m);
        }
    }
    match append_line(&mut file, &encode_unmark(&row)) {
        Ok(()) => {
            println!("goal unmarked id={} kind={}", row.id, row.kind);
            0
        }
        Err(()) => fail("the goal store cannot be written"),
    }
}

/// `harness goal check --store <absolute-file> --id <id>`: flags (2), store path (2), the id rule (1, on
/// stderr, before the store is read), the privacy list (2), the scan of the id (1), the stat, the read-only
/// open and the shared lock (2), the store lint (2), then the verdict. A damaged store is exit 2: `check`
/// never prints `goal ok` for a store it could not read whole. `check` judges open or closed only: a reword
/// row does not change its verdict.
fn check_cmd(rest: &[String], testmode: bool) -> i32 {
    let o = match take_value_flags(rest, &["store", "id"]) {
        Ok(o) => o,
        Err(m) => return fail(&m),
    };
    for k in ["store", "id"] {
        if !o.contains_key(k) {
            return fail(&format!("--{k} is required"));
        }
    }
    let store = match store_path(&o["store"]) {
        Ok(p) => p,
        Err(m) => return fail(&m),
    };
    let id = o["id"].clone();
    if token_problem(&id, "id").is_some() {
        return refuse(TOKEN_RULE);
    }
    let list = match privacy_list(true) {
        Ok(l) => l,
        Err(c) => return c,
    };
    let ctx = crate::scan::Ctx { list: &list, testmode };
    if let Some(m) = scan_hit(&ctx, "goal.check", &[("id", &id)]) {
        return refuse(&m);
    }
    let (_, goals) = match locked_goals(&store, false, &ctx) {
        Ok(v) => v,
        Err(c) => return c,
    };
    match goals.iter().find(|g| g.id == id) {
        Some(g) if g.status == "open" => {
            println!("goal ok id={id} state=open");
            0
        }
        Some(_) => {
            println!("goal refused id={id} reason=closed");
            1
        }
        None => {
            println!("goal refused id={id} reason=unknown");
            1
        }
    }
}

/// `harness goal add | list | show | close | reword | check | mark | unmark` (WAITING-228) and `status`
/// (A72, `goal_status.rs`): the entry point, after the global `--testmode` was taken. There is no `--ask` and no `--group` flag: the goal is the focus
/// group, and ask rows name it in the ledger (WAITING-232 A).
pub fn goal_cmd(a: &[String], testmode: bool) -> i32 {
    let Some((sub, rest)) = a.split_first() else {
        eprintln!("{GOAL_USAGE}");
        return 2;
    };
    match sub.as_str() {
        "add" => add_cmd(rest, testmode),
        "list" => list_cmd(rest, testmode),
        "show" => show_cmd(rest, testmode),
        "close" => close_cmd(rest, testmode),
        "reword" => reword_cmd(rest, testmode),
        "check" => check_cmd(rest, testmode),
        "mark" => mark_cmd(rest, testmode),
        "unmark" => unmark_cmd(rest, testmode),
        "status" => crate::goal_status::status_cmd(rest, testmode),
        _ => {
            eprintln!("{GOAL_USAGE}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of this test, removed with it.
    struct Tmp(PathBuf);

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// The open itself refuses a link to the store, for a read as for a write: O_NOFOLLOW is in the flags,
    /// so a link swapped in between the stat and the open of `open_store` fails the open and nothing is
    /// written through it. No verb can show this: on the command line the stat check refuses a link one step
    /// earlier and hides it. Here the open is called alone. With the macOS value written as the octal 0o0100
    /// (O_ASYNC there: O_NOFOLLOW is 0x100) the open goes through the link and this test is red.
    #[test]
    fn the_open_itself_refuses_a_link() {
        let dir = std::env::temp_dir().join(format!("goal-open-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let t = Tmp(dir.canonicalize().unwrap());
        let real = t.0.join("real.jsonl");
        fs::write(&real, "").unwrap();
        let link = t.0.join("link.jsonl");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        for write in [false, true] {
            match open_store_handle(&link, write) {
                Err(m) if m == "the goal store cannot be opened" => {}
                Err(m) => panic!("write {write}: the link was refused for another reason: {m}"),
                Ok(_) => panic!("write {write}: the open went through the link, so O_NOFOLLOW is not in the flags"),
            }
        }
        assert_eq!(fs::read(&real).unwrap(), b"", "something was written through the link");
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "the link itself is unchanged");
        // a regular file opens both ways: the flags refuse the link, not the file
        assert!(open_store_handle(&real, false).is_ok());
        assert!(open_store_handle(&real, true).is_ok());
    }

    /// The flag goal.rs opens its store with is the build constant of `open_flags.rs`; the per-target values
    /// are pinned there.
    #[test]
    fn the_no_follow_flag_matches_each_platform() {
        assert_eq!(OPEN_NOFOLLOW_NONBLOCK, crate::open_flags::OPEN_NOFOLLOW_NONBLOCK, "the flag the goal store is opened with");
    }
}
