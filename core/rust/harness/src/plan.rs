//! `harness plan check|status` (std only, no cfg(unix); it does not use launcher.rs or ticket_gate.rs). It reads three private
//! inputs passed by path: the plan index (`plan_index.rs`), the folder of ticket files (`<id>.json`) and the folder of done records
//! (`<id>.done`, first line `ticket=<id>`); `check` with `--plan`, `--base-plan` and `--base-index` also reads two plan files and a base index. `check` is red when the index and the finished tickets disagree (a built row with no
//! done ticket and no PR pointer, a done ticket with no row and no reason, an incomplete deviation or dropped row, a repeated id, an unknown
//! state, or, in the three-input form, a row whose plan line text differs from its line in the base plan); a dropped row (a recorded decision not to build it) is not open and needs no estimate; `status`
//! reports rows per state and progress weighted by size (S=1, M=3, L=9); progress counts linked tickets. A PR pointer in a row's
//! tickets list (`pr:<owner>/<repo>#<n>`) counts as one done link of its row and adds no points; nothing here makes a network call. In whole-index
//! status the last line `progress-estimated` adds the optional `left_estimate` of open rows; in whole-index check an open row
//! with no estimate is red. Both read only. They read links and states, not code.
//! One unparsable ticket or bad done record makes check, status and ticket mode exit 2. Details: `docs/plan-index.md`.
//! `harness plan stale-notes` (read only) lists lines in named files that hold a pending phrase and a done or built id, and
//! in-build rows that list tickets, all done (a done record or a PR pointer), with no estimated work left.
//! `harness plan fresh --index <file>` says whether the checkout holding a plan index is behind its remote default branch
//! (`refs/remotes/origin/HEAD` resolved to its target), from local refs only: no fetch, no network. One stdout line;
//! exit 0 current, 1 behind or diverged, 2 usage or the checkout cannot be judged (one fixed stderr line, git's own
//! stderr is not passed through).
//! `harness plan size` (Unix; `docs/plan-size.md` is the contract) reads the ticket file and the repo and writes neither;
//! its one write is the `--log` append of an accepted override. It gives a diff between two commits a size S, M or L from
//! its changed paths. The ticket's `size` and an override may raise it; an override that lowers is refused.

use crate::plan_index::{self, Row, State};
use crate::ticket::Ticket;
use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

pub const USAGE: &str = "usage: harness plan check|status --index <absolute-file> --tickets <absolute-dir> --done <absolute-dir> [--ticket <id>] [--plan <absolute-file> --base-plan <absolute-file> --base-index <absolute-file>]";

/// The `plan fresh` usage line (its own line: the check/status usage above is pinned by tests).
pub const FRESH_USAGE: &str = "usage: harness plan fresh --index <absolute-file>";

/// The `plan size` usage line (its own line: the check/status usage above is pinned by tests).
pub const SIZE_USAGE: &str = "usage: harness plan size <ticket-file> --repo-dir <absolute-dir> --from <full-sha> --to <full-sha> [--override <S|M|L> --by <jev|model|human> --reason <text> --log <absolute-file>]";

const MAX_TICKET_BYTES: u64 = 1024 * 1024 + 1;
const DONE_READ_CAP: u64 = 256;
const DECIDERS: [&str; 2] = ["operator", "orchestrator-reading"];
/// Largest plan file read, in bytes.
const MAX_PLAN_BYTES: u64 = 16 * 1024 * 1024;
/// Characters of a plan line that are compared.
const LINE_CHARS: usize = 40;

/// The three paths of the plan-line comparison: head plan, base plan, base index.
struct CmpArgs {
    plan: PathBuf,
    base_plan: PathBuf,
    base_index: PathBuf,
}

struct Args {
    check: bool,
    index: PathBuf,
    tickets: PathBuf,
    done: PathBuf,
    ticket: Option<String>,
    cmp: Option<CmpArgs>,
}

/// A ticket id or a file stem: the link element rule, not starting with a dot, no two dots in a row.
fn name_ok(s: &str) -> bool {
    plan_index::id_ok(s) && !s.starts_with('.') && !s.contains("..")
}

fn abs_ok(s: &str) -> bool {
    let p = Path::new(s);
    p.is_absolute() && !p.components().any(|c| c == Component::ParentDir)
}

fn parse_args(a: &[String]) -> Option<Args> {
    let (sub, rest) = a.split_first()?;
    let check = match sub.as_str() {
        "check" => true,
        "status" => false,
        _ => return None,
    };
    let (mut index, mut tickets, mut done, mut ticket): (Option<&String>, Option<&String>, Option<&String>, Option<&String>) = (None, None, None, None);
    let (mut plan, mut base_plan, mut base_index): (Option<&String>, Option<&String>, Option<&String>) = (None, None, None);
    let mut it = rest.iter();
    while let Some(flag) = it.next() {
        let slot = match flag.as_str() {
            "--index" => &mut index,
            "--tickets" => &mut tickets,
            "--done" => &mut done,
            "--ticket" => &mut ticket,
            "--plan" => &mut plan,
            "--base-plan" => &mut base_plan,
            "--base-index" => &mut base_index,
            _ => return None,
        };
        let v = it.next()?;
        if slot.replace(v).is_some() {
            return None;
        }
    }
    let (index, tickets, done) = (index?, tickets?, done?);
    if ![index, tickets, done].iter().all(|p| abs_ok(p)) || ticket.is_some_and(|t| !name_ok(t)) {
        return None;
    }
    // The three comparison options go together, with check and no --ticket.
    let cmp = match (plan, base_plan, base_index) {
        (None, None, None) => None,
        (Some(p), Some(b), Some(i)) if check && ticket.is_none() && [p, b, i].iter().all(|x| abs_ok(x)) => {
            Some(CmpArgs { plan: p.into(), base_plan: b.into(), base_index: i.into() })
        }
        _ => return None,
    };
    Some(Args { check, index: index.into(), tickets: tickets.into(), done: done.into(), ticket: ticket.cloned(), cmp })
}

/// One refusal text: the file name is shown only when it follows the id rule.
fn refusal(kind: &str, stem: &str, what: &str) -> String {
    if name_ok(stem) {
        format!("{kind} {stem}: {what}")
    } else {
        format!("a {kind} file: {what}")
    }
}

/// The names in `dir` ending in `ext`, in byte order. No sub-folder is read.
fn list(dir: &Path, ext: &str, kind: &str) -> Result<Vec<String>, String> {
    let gone = || format!("the {kind} folder is missing or cannot be read");
    let mut names = Vec::new();
    for e in std::fs::read_dir(dir).map_err(|_| gone())? {
        let n = e.map_err(|_| gone())?.file_name().to_string_lossy().into_owned();
        if n.ends_with(ext) {
            names.push(n);
        }
    }
    names.sort();
    Ok(names)
}

/// The stem of an entry, after the name rule and the regular-file rule.
fn entry<'a>(dir: &Path, name: &'a str, ext: &str, kind: &str) -> Result<&'a str, String> {
    let stem = name.strip_suffix(ext).unwrap_or(name);
    if !name_ok(stem) {
        return Err(format!("a {kind} file name is outside the id rule"));
    }
    match std::fs::symlink_metadata(dir.join(name)) {
        Ok(m) if m.file_type().is_file() => Ok(stem),
        _ => Err(refusal(kind, stem, "is not a regular file")),
    }
}

struct Inputs {
    rows: Vec<Row>,
    /// Ticket files in byte order of the id.
    tickets: Vec<Ticket>,
    /// Ids that have a done record.
    done: BTreeSet<String>,
}

fn read_inputs(a: &Args) -> Result<Inputs, String> {
    let rows = plan_index::read(&a.index).map_err(|e| format!("plan index: {e}"))?;
    let mut tickets = Vec::new();
    for name in list(&a.tickets, ".json", "tickets")? {
        let stem = entry(&a.tickets, &name, ".json", "ticket")?;
        let mut bytes = Vec::new();
        let got = std::fs::File::open(a.tickets.join(&name)).and_then(|f| f.take(MAX_TICKET_BYTES).read_to_end(&mut bytes));
        if got.is_err() {
            return Err(refusal("ticket", stem, "cannot be read"));
        }
        let t = Ticket::parse_bytes(&bytes).map_err(|_| refusal("ticket", stem, "does not parse"))?;
        if t.id != stem {
            return Err(refusal("ticket", stem, "its id differs from its file name"));
        }
        tickets.push(t);
    }
    // File-name order differs from id order when one id is a prefix of another.
    tickets.sort_by(|a, b| a.id.cmp(&b.id));
    let mut done = BTreeSet::new();
    for name in list(&a.done, ".done", "done")? {
        let stem = entry(&a.done, &name, ".done", "done record")?;
        let mut bytes = Vec::new();
        let got = std::fs::File::open(a.done.join(&name)).and_then(|f| f.take(DONE_READ_CAP).read_to_end(&mut bytes));
        if got.is_err() {
            return Err(refusal("done record", stem, "cannot be read"));
        }
        let first = bytes.split(|b| *b == b'\n').next().unwrap_or(&[]);
        if first != format!("ticket={stem}").as_bytes() {
            return Err(refusal("done record", stem, "its first line is not ticket=<id>"));
        }
        done.insert(stem.to_string());
    }
    Ok(Inputs { rows, tickets, done })
}

fn state_name(s: State) -> &'static str {
    match s {
        State::NotBuilt => "not-built",
        State::InBuild => "in-build",
        State::Built => "built",
        State::Deviation => "deviation",
        State::Later => "later",
        State::Dropped => "dropped",
        State::Unknown => "unknown",
    }
}

const STATES: [State; 6] = [State::NotBuilt, State::InBuild, State::Built, State::Deviation, State::Later, State::Unknown];

/// A title or reason with each control character replaced by one blank.
fn clean(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// Indices of the rows a ticket links to: it names the row id, or the row lists it.
fn linked(rows: &[Row], t: &Ticket) -> Vec<usize> {
    let named = |r: &Row| t.main_plan_ref.as_ref().is_some_and(|m| m.contains(&r.id));
    (0..rows.len()).filter(|&i| named(&rows[i]) || rows[i].tickets.contains(&t.id)).collect()
}

fn points(t: &Ticket) -> u64 {
    match t.size.as_str() {
        "S" => 1,
        "M" => 3,
        _ => 9,
    }
}

/// A tickets element that is done by itself: a PR pointer. The pointer is the proof the plan writer recorded; whether that pull
/// request is merged is not read here (no network call), it is the reviewer's check of the data PR. A pointer has no size, so it
/// adds no points.
fn is_pointer(el: &str) -> bool {
    plan_index::pr_pointer_ok(el)
}

/// Whether row `i` has a done link: a linked ticket with a done record, or a PR pointer in its tickets list.
fn has_done_link(inp: &Inputs, rows: &[Row], i: usize) -> bool {
    let any_done = inp.tickets.iter().any(|t| inp.done.contains(&t.id) && linked(rows, t).contains(&i));
    any_done || rows[i].tickets.iter().any(|el| is_pointer(el))
}

fn pct(part: u64, whole: u64) -> String {
    (100 * part).checked_div(whole).map_or("none".to_string(), |p| p.to_string())
}

/// The deviation classes of one row (none unless its state is deviation or dropped).
fn deviation_classes(r: &Row) -> Vec<&'static str> {
    let mut out = Vec::new();
    if !matches!(r.state, State::Deviation | State::Dropped) {
        return out;
    }
    let field = |f: fn(&plan_index::Deviation) -> &Option<String>| r.deviation.as_ref().and_then(|d| f(d).as_deref()).filter(|s| !s.trim().is_empty());
    if field(|d| &d.reason).is_none() {
        out.push("deviation-no-reason");
    }
    if field(|d| &d.decided_by).is_none() {
        out.push("deviation-no-decided-by");
    }
    if field(|d| &d.date).is_none() {
        out.push("deviation-no-date");
    }
    if field(|d| &d.decided_by).is_some_and(|v| !DECIDERS.contains(&v)) {
        out.push("deviation-bad-decided-by");
    }
    out
}

/// True when row `i` is the second row of an id (a third sighting is not named again).
fn second_of_id(rows: &[Row], i: usize) -> bool {
    rows[..i].iter().filter(|e| e.id == rows[i].id).count() == 1
}

/// A not-built or in-build row without a left_estimate key (a missing number is not zero).
fn open_no_estimate(r: &Row) -> bool {
    matches!(r.state, State::NotBuilt | State::InBuild) && r.left_estimate.is_none()
}

/// An open row with work left (a missing number is not zero) that no ticket covers: its tickets list is empty and no
/// ticket file names it in main_plan_ref.
fn is_uncovered(r: &Row, tickets: &[Ticket]) -> bool {
    let named = |t: &Ticket| t.main_plan_ref.as_ref().is_some_and(|m| m.contains(&r.id));
    matches!(r.state, State::NotBuilt | State::InBuild) && r.left_estimate != Some(0) && r.tickets.is_empty() && !tickets.iter().any(named)
}

/// The inputs of the plan-line comparison, read.
struct Cmp {
    base_rows: Vec<Row>,
    head_lines: Vec<String>,
    base_lines: Vec<String>,
}

/// One plan file as text, or the reason it is refused.
fn read_plan(path: &Path) -> Result<String, &'static str> {
    match std::fs::metadata(path) {
        Ok(m) if m.is_file() => {}
        Ok(_) => return Err("is not a regular file"),
        Err(_) => return Err("is missing or cannot be read"),
    }
    let mut bytes = Vec::new();
    if std::fs::File::open(path).and_then(|f| f.take(MAX_PLAN_BYTES + 1).read_to_end(&mut bytes)).is_err() {
        return Err("cannot be read");
    }
    if bytes.len() as u64 > MAX_PLAN_BYTES {
        return Err("is over 16777216 bytes");
    }
    let text = String::from_utf8(bytes).map_err(|_| "is not valid UTF-8")?;
    if text.is_empty() {
        return Err("is empty");
    }
    Ok(text)
}

/// Lines end at LF; a final LF adds no empty last line.
fn plan_lines(text: &str) -> Vec<String> {
    let mut v: Vec<&str> = text.split('\n').collect();
    if v.last().is_some_and(|l| l.is_empty()) {
        v.pop();
    }
    v.into_iter().map(str::to_string).collect()
}

/// Read the base index, the head plan file and the base plan file, in this order, then the same-file refusal.
fn read_cmp(c: &CmpArgs) -> Result<Cmp, String> {
    let base_rows = plan_index::read(&c.base_index).map_err(|e| format!("base plan index: {e}"))?;
    if !plan_index::repeated_ids(&base_rows).is_empty() {
        return Err("base plan index: an id is on more than one row".to_string());
    }
    let head = read_plan(&c.plan).map_err(|e| format!("plan file: {e}"))?;
    let base = read_plan(&c.base_plan).map_err(|e| format!("base plan file: {e}"))?;
    match (std::fs::canonicalize(&c.plan), std::fs::canonicalize(&c.base_plan)) {
        (Ok(a), Ok(b)) if a == b => return Err("plan file: is the same file as the base plan file".to_string()),
        _ => {}
    }
    Ok(Cmp { base_rows, head_lines: plan_lines(&head), base_lines: plan_lines(&base) })
}

/// The first 40 characters of a line, after a trailing run of CR, space and tab is dropped.
fn key(l: &str) -> impl Iterator<Item = char> + '_ {
    l.trim_end_matches(['\r', ' ', '\t']).chars().take(LINE_CHARS)
}

/// The line at a 1-based number, None at 0 or past the end.
fn line_at(lines: &[String], n: u64) -> Option<&String> {
    usize::try_from(n).ok().and_then(|n| n.checked_sub(1)).and_then(|i| lines.get(i))
}

/// None when the row is not compared (no base row with the same id); else whether its line is stale.
/// The base line is read at the base row's plan_line and the head line at the head row's own, so a row
/// moved to a line that holds other text is stale.
fn line_stale(c: &Cmp, r: &Row) -> Option<bool> {
    let base = c.base_rows.iter().find(|b| b.id == r.id)?;
    Some(match (line_at(&c.base_lines, base.plan_line), line_at(&c.head_lines, r.plan_line)) {
        (Some(b), Some(h)) => !key(b).eq(key(h)),
        _ => true,
    })
}

fn red(findings: &[String]) -> i32 {
    for f in findings {
        println!("{f}");
    }
    println!("plan check red findings={}", findings.len());
    1
}

fn check(inp: &Inputs, cmp: Option<&Cmp>) -> i32 {
    let (rows, tickets) = (&inp.rows, &inp.tickets);
    let mut f: Vec<String> = Vec::new();
    let mut compared = 0usize;
    for (i, r) in rows.iter().enumerate() {
        if second_of_id(rows, i) {
            f.push(format!("red duplicate-id {}", r.id));
        }
        if r.state == State::Unknown {
            f.push(format!("red unknown-state {}", r.id));
        }
        if r.state == State::Built && !has_done_link(inp, rows, i) {
            f.push(format!("red built-no-done-ticket {}", r.id));
        }
        f.extend(deviation_classes(r).into_iter().map(|c| format!("red {c} {}", r.id)));
        if open_no_estimate(r) {
            f.push(format!("red open-row-no-estimate {}", r.id));
        }
        if let Some(stale) = cmp.and_then(|c| line_stale(c, r)) {
            compared += 1;
            if stale {
                f.push(format!("red plan-line-stale {}", r.id));
            }
        }
    }
    for t in tickets {
        for el in t.main_plan_ref.iter().flatten().filter(|el| !rows.iter().any(|r| &r.id == *el)) {
            f.push(format!("red ticket-names-unknown-row {} {el}", t.id));
        }
        if inp.done.contains(&t.id) && t.off_plan.is_none() && linked(rows, t).is_empty() {
            f.push(format!("red done-ticket-no-row {}", t.id));
        }
    }
    for d in inp.done.iter().filter(|d| !tickets.iter().any(|t| &t.id == *d)) {
        f.push(format!("red done-record-no-ticket {d}"));
    }
    if f.is_empty() {
        let done = tickets.iter().filter(|t| inp.done.contains(&t.id)).count();
        let tail = if cmp.is_some() { format!(" compared={compared}") } else { String::new() };
        println!("plan check ok rows={} tickets={} done={}{tail}", rows.len(), tickets.len(), done);
        0
    } else {
        red(&f)
    }
}

fn check_ticket(inp: &Inputs, t: &Ticket) -> i32 {
    let rows = &inp.rows;
    let links = linked(rows, t);
    let mut f: Vec<String> = Vec::new();
    if t.off_plan.is_none() && links.is_empty() {
        f.push(format!("red no-plan-link {}", t.id));
    }
    for el in t.main_plan_ref.iter().flatten().filter(|el| !rows.iter().any(|r| &r.id == *el)) {
        f.push(format!("red ticket-names-unknown-row {} {el}", t.id));
    }
    let mut dup_seen: Vec<&str> = Vec::new();
    for &i in &links {
        let r = &rows[i];
        if rows.iter().filter(|e| e.id == r.id).count() > 1 && !dup_seen.contains(&r.id.as_str()) {
            dup_seen.push(&r.id);
            f.push(format!("red duplicate-id {}", r.id));
        }
        if r.state == State::Unknown {
            f.push(format!("red unknown-state {}", r.id));
        }
        f.extend(deviation_classes(r).into_iter().map(|c| format!("red {c} {}", r.id)));
    }
    if f.is_empty() {
        println!("plan check ok ticket={}", t.id);
        0
    } else {
        red(&f)
    }
}

fn status(inp: &Inputs) -> i32 {
    let (rows, tickets) = (&inp.rows, &inp.tickets);
    for s in STATES {
        let ids: Vec<&str> = rows.iter().filter(|r| r.state == s).map(|r| r.id.as_str()).collect();
        let list = if ids.is_empty() { "-".to_string() } else { ids.join(",") };
        println!("state {} rows={} ids={}", state_name(s), ids.len(), list);
    }
    // The dropped line is printed only when a row is dropped, so an index without one reads as before.
    let dropped: Vec<&str> = rows.iter().filter(|r| r.state == State::Dropped).map(|r| r.id.as_str()).collect();
    if !dropped.is_empty() {
        println!("state dropped rows={} ids={}", dropped.len(), dropped.join(","));
    }
    let links: Vec<Vec<usize>> = tickets.iter().map(|t| linked(rows, t)).collect();
    let listed = |t: &Ticket| rows.iter().any(|r| r.tickets.contains(&t.id));
    for t in tickets {
        if let Some(reason) = &t.off_plan {
            if !listed(t) {
                let d = if inp.done.contains(&t.id) { "yes" } else { "no" };
                println!("off-plan ticket={} done={} reason={}", t.id, d, clean(reason));
            }
        }
    }
    for (i, r) in rows.iter().enumerate() {
        if r.state != State::Later {
            continue;
        }
        let ids: Vec<&str> = tickets.iter().zip(&links).filter(|(_, l)| l.contains(&i)).map(|(t, _)| t.id.as_str()).collect();
        if !ids.is_empty() {
            println!("leaned-on row={} tickets={}", r.id, ids.join(","));
        }
    }
    let (mut done_pts, mut left_pts, mut all_done) = (0u64, 0u64, 0u64);
    for (t, l) in tickets.iter().zip(&links) {
        let is_done = inp.done.contains(&t.id);
        if is_done {
            all_done += points(t);
        }
        if !l.is_empty() {
            if is_done {
                done_pts += points(t);
            } else {
                left_pts += points(t);
            }
        }
    }
    println!("progress done={} left={} percent={}", done_pts, left_pts, pct(done_pts, done_pts + left_pts));
    println!("on-plan done={} all-done={} percent={}", done_pts, all_done, pct(done_pts, all_done));
    // Row estimates: open rows only, one count per sighting.
    let mut missing = 0usize;
    let mut estimate = 0u64;
    for r in rows {
        if open_no_estimate(r) {
            println!("no-estimate row={}", r.id);
            missing += 1;
        }
        if matches!(r.state, State::NotBuilt | State::InBuild) {
            estimate += r.left_estimate.unwrap_or(0);
        }
    }
    // Printed only when a row is uncovered, so an index without one reads as before.
    let uncovered: Vec<&Row> = rows.iter().filter(|r| is_uncovered(r, tickets)).collect();
    for r in &uncovered {
        let est = r.left_estimate.map_or("none".to_string(), |v| v.to_string());
        println!("uncovered row={} left_estimate={est}", r.id);
    }
    if !uncovered.is_empty() {
        println!("uncovered rows={}", uncovered.len());
    }
    let left_all = left_pts + estimate;
    let percent = if missing > 0 { "none".to_string() } else { pct(done_pts, done_pts + left_all) };
    println!("progress-estimated done={} left={} estimate={} percent={}", done_pts, left_all, estimate, percent);
    0
}

fn status_ticket(inp: &Inputs, t: &Ticket) -> i32 {
    let links = linked(&inp.rows, t);
    for &i in &links {
        let r = &inp.rows[i];
        println!("row={} state={} plan_line={} title={}", r.id, state_name(r.state), r.plan_line, clean(&r.title));
    }
    if links.is_empty() {
        match &t.off_plan {
            Some(reason) => println!("off-plan reason={}", clean(reason)),
            None => println!("no-plan-link ticket={}", t.id),
        }
    }
    0
}

pub const STALE_USAGE: &str = "usage: harness plan stale-notes --index <absolute-file> --tickets <absolute-dir> --done <absolute-dir> <absolute-file> [<absolute-file> ...]";

/// Largest file `stale-notes` reads, in bytes.
const MAX_NOTE_BYTES: u64 = 4 * 1024 * 1024;
/// Pending phrases, lower case, split into words.
const PHRASES: [&[&str]; 6] = [&["until"], &["being", "built"], &["not", "built"], &["not", "yet", "built"], &["waits", "for"], &["todo"]];

fn word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn blank(b: u8) -> bool {
    b == b' ' || b == b'\t'
}

/// True when a phrase starts at `i` with no word byte directly before or after it.
fn phrase_at(l: &[u8], i: usize) -> bool {
    if i > 0 && word_byte(l[i - 1]) {
        return false;
    }
    'phrase: for words in PHRASES {
        let mut p = i;
        for (k, w) in words.iter().enumerate() {
            if k > 0 {
                let s = p;
                while p < l.len() && blank(l[p]) {
                    p += 1;
                }
                if p == s {
                    continue 'phrase;
                }
            }
            if !l.get(p..p + w.len()).is_some_and(|x| x.eq_ignore_ascii_case(w.as_bytes())) {
                continue 'phrase;
            }
            p += w.len();
        }
        if p >= l.len() || !word_byte(l[p]) {
            return true;
        }
    }
    false
}

fn has_phrase(l: &[u8]) -> bool {
    (0..l.len()).any(|i| phrase_at(l, i))
}

fn id_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')
}

/// True when `id` stands as a whole id somewhere in the line.
fn has_id(l: &[u8], id: &str) -> bool {
    let n = id.len();
    (0..l.len()).any(|i| {
        if l.get(i..i + n) != Some(id.as_bytes()) {
            return false;
        }
        if i > 0 && (id_byte(l[i - 1]) || l[i - 1] == b'.') {
            return false;
        }
        match l.get(i + n) {
            None => true,
            Some(&c) if id_byte(c) => false,
            Some(b'.') => !l.get(i + n + 1).is_some_and(|&d| id_byte(d)),
            Some(_) => true,
        }
    })
}

fn stale_args(a: &[String]) -> Option<(Args, Vec<String>)> {
    let (mut index, mut tickets, mut done): (Option<&String>, Option<&String>, Option<&String>) = (None, None, None);
    let mut files: Vec<String> = Vec::new();
    let mut it = a.iter();
    while let Some(w) = it.next() {
        if w.starts_with("--") {
            let slot = match w.as_str() {
                "--index" => &mut index,
                "--tickets" => &mut tickets,
                "--done" => &mut done,
                _ => return None,
            };
            if slot.replace(it.next()?).is_some() {
                return None;
            }
        } else {
            if files.contains(w) || !abs_ok(w) {
                return None;
            }
            files.push(w.clone());
        }
    }
    let (index, tickets, done) = (index?, tickets?, done?);
    if files.is_empty() || ![index, tickets, done].iter().all(|p| abs_ok(p)) {
        return None;
    }
    Some((Args { check: true, index: index.into(), tickets: tickets.into(), done: done.into(), ticket: None, cmp: None }, files))
}

/// One named file as text, or the reason it is refused.
fn read_note(path: &str) -> Result<String, &'static str> {
    match std::fs::metadata(path) {
        Ok(m) if m.is_file() => {}
        Ok(_) => return Err("is not a regular file"),
        Err(_) => return Err("is missing or cannot be read"),
    }
    let mut bytes = Vec::new();
    let got = std::fs::File::open(path).and_then(|f| f.take(MAX_NOTE_BYTES + 1).read_to_end(&mut bytes));
    if got.is_err() {
        return Err("cannot be read");
    }
    if bytes.len() as u64 > MAX_NOTE_BYTES {
        return Err("is over 4194304 bytes");
    }
    String::from_utf8(bytes).map_err(|_| "is not valid UTF-8")
}

fn stale_notes(a: &[String]) -> i32 {
    let Some((args, files)) = stale_args(a) else {
        eprintln!("{STALE_USAGE}");
        return 2;
    };
    let inp = match read_inputs(&args) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("harness: error: {e}");
            return 2;
        }
    };
    let mut texts = Vec::new();
    for (n, f) in files.iter().enumerate() {
        match read_note(f) {
            Ok(t) => texts.push(t),
            Err(what) => {
                eprintln!("harness: error: file {}: {what}", n + 1);
                return 2;
            }
        }
    }
    // id -> (done, built)
    let mut ids: std::collections::BTreeMap<&str, (bool, bool)> = std::collections::BTreeMap::new();
    for d in &inp.done {
        ids.entry(d).or_default().0 = true;
    }
    for r in inp.rows.iter().filter(|r| r.state == State::Built) {
        ids.entry(&r.id).or_default().1 = true;
    }
    let (mut notes, mut rows) = (0usize, 0usize);
    for (f, text) in files.iter().zip(&texts) {
        for (n, line) in text.split('\n').enumerate() {
            let l = line.strip_suffix('\r').unwrap_or(line).as_bytes();
            if !has_phrase(l) {
                continue;
            }
            for (id, (d, b)) in &ids {
                if has_id(l, id) {
                    let by = match (d, b) {
                        (true, true) => "done,built",
                        (true, false) => "done",
                        _ => "built",
                    };
                    println!("stale-note id={id} by={by} line={} file={}", n + 1, clean(f));
                    notes += 1;
                }
            }
        }
    }
    // A tickets element is done when it is a PR pointer or has a done record.
    for r in &inp.rows {
        let all_done = r.tickets.iter().all(|t| is_pointer(t) || inp.done.contains(t));
        if r.state == State::InBuild && !r.tickets.is_empty() && all_done && r.left_estimate.unwrap_or(0) == 0 {
            let est = r.left_estimate.map_or("none".to_string(), |v| v.to_string());
            println!("stale-row id={} tickets={} left_estimate={est}", r.id, r.tickets.len());
            rows += 1;
        }
    }
    println!("stale-notes notes={notes} rows={rows} files={}", files.len());
    i32::from(notes > 0 || rows > 0)
}

/// One git call of `plan fresh`, pinned the way `ticket_gate::git_pinned` pins its calls: no inherited `GIT_*` name,
/// hooks off, no stdin, and git's own stderr is dropped, never passed through. Git finds the work tree itself from
/// `dir`, so a linked worktree (a `.git` file) works the same as a main checkout.
fn git_local(dir: &Path, args: &[&str]) -> Option<String> {
    let mut c = Command::new("git");
    c.current_dir(dir).arg("--no-optional-locks").args(["-c", "core.hooksPath=/dev/null"]).args(args);
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("GIT_") {
            c.env_remove(k);
        }
    }
    let out = c.stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

/// The first 12 characters of a full sha (the caller has checked the shape).
fn short_sha(sha: &str) -> &str {
    &sha[..12]
}

/// A full 40-character lowercase-or-uppercase hex sha.
fn sha_ok(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `harness plan fresh --index <absolute-file>`: is the checkout holding the plan index behind its remote default
/// branch? Local refs only: no fetch, no network. Exit 0 `plan-index current head=<12> base=<12>` (HEAD equals the
/// ref or is ahead with nothing behind); 1 `plan-index behind=<n> ...` (behind, not ahead) or `plan-index diverged
/// ahead=<a> behind=<b> ...`; 2 usage (the usage line on stderr), or one fixed engine stderr line when the plan index
/// file is not a regular file that opens for reading (missing, a folder, unreadable), is not inside a git work tree, `refs/remotes/origin/HEAD` is not set, HEAD is detached, the
/// current branch is not the branch origin/HEAD names, HEAD or the remote default branch is not a 40-hex sha (a sha256
/// repository: its own line), or a git call fails. A dirty work tree does not change the
/// answer: the check is about commits.
fn fresh_cmd(a: &[String]) -> i32 {
    let fail = |m: &str| -> i32 {
        eprintln!("harness: error: {m}");
        2
    };
    let mut it = a.iter();
    let idx = match (it.next(), it.next(), it.next()) {
        (Some(f), Some(v), None) if f == "--index" && abs_ok(v) => v.as_str(),
        _ => {
            eprintln!("{FRESH_USAGE}");
            return 2;
        }
    };
    // The file is canonicalized first (a symlink is followed), so the work tree found is the one holding the real file.
    let canon = match std::fs::canonicalize(idx) {
        Ok(p) => p,
        Err(_) => return fail("the plan index is not a readable regular file"),
    };
    let dir = match canon.parent() {
        Some(d) => d,
        None => return fail("the plan index is not inside a git work tree"),
    };
    // A regular file that opens for reading: a folder, a file that cannot be opened and a special file are refused.
    let readable = std::fs::metadata(&canon).map(|m| m.is_file()).unwrap_or(false) && std::fs::File::open(&canon).is_ok();
    if !readable {
        return fail("the plan index is not a readable regular file");
    }
    let top = match git_local(dir, &["rev-parse", "--show-toplevel"]) {
        Some(o) => PathBuf::from(o.trim_end_matches(['\n', '\r'])),
        None => return fail("the plan index is not inside a git work tree"),
    };
    let base_ref = match git_local(&top, &["symbolic-ref", "refs/remotes/origin/HEAD"]) {
        Some(o) => o.trim().to_string(),
        None => return fail("the remote default branch ref refs/remotes/origin/HEAD is not set"),
    };
    let unset = "the remote default branch ref refs/remotes/origin/HEAD is not set";
    let Some(branch) = base_ref.strip_prefix("refs/remotes/origin/") else {
        return fail(unset);
    };
    if branch.is_empty() || branch.ends_with('/') {
        return fail(unset);
    }
    let head_ref = match git_local(&top, &["symbolic-ref", "HEAD"]) {
        Some(o) => o.trim().to_string(),
        None => return fail("HEAD is detached"),
    };
    if head_ref != format!("refs/heads/{branch}") {
        return fail("the current branch is not the branch origin/HEAD names");
    }
    let one = |args: &[&str]| git_local(&top, args);
    let not_sha = "HEAD or the remote default branch is not a 40-hex sha (a sha256 repository is not supported)";
    let head = match one(&["rev-parse", "HEAD"]).as_deref().map(str::trim) {
        Some(h) if sha_ok(h) => h.to_string(),
        Some(_) => return fail(not_sha),
        None => return fail("a git call failed"),
    };
    let base = match one(&["rev-parse", base_ref.as_str()]).as_deref().map(str::trim) {
        Some(b) if sha_ok(b) => b.to_string(),
        Some(_) => return fail(not_sha),
        None => return fail("a git call failed"),
    };
    let spec = format!("{head}...{base}");
    let counts = match one(&["rev-list", "--left-right", "--count", spec.as_str()]) {
        Some(c) => c,
        None => return fail("a git call failed"),
    };
    let mut it = counts.split_whitespace();
    let (ahead, behind) = match (it.next(), it.next(), it.next()) {
        (Some(a), Some(b), None) => (a, b),
        _ => return fail("a git call failed"),
    };
    let (Ok(ahead), Ok(behind)) = (ahead.parse::<u64>(), behind.parse::<u64>()) else {
        return fail("a git call failed");
    };
    let (h, b) = (short_sha(&head), short_sha(&base));
    if behind == 0 {
        println!("plan-index current head={h} base={b}");
        0
    } else if ahead == 0 {
        println!("plan-index behind={behind} head={h} base={b}");
        1
    } else {
        println!("plan-index diverged ahead={ahead} behind={behind} head={h} base={b}");
        1
    }
}

/// Changed paths over this count compute `L`.
#[cfg(unix)]
const SIZE_L_OVER: usize = 5;
/// The file-name endings of a new test file, each followed by an extension.
#[cfg(unix)]
const TEST_SUFFIXES: [&str; 4] = [".test.", ".spec.", "_test.", "-test."];

#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Size {
    S,
    M,
    L,
}

#[cfg(unix)]
impl Size {
    fn parse(s: &str) -> Option<Size> {
        match s {
            "S" => Some(Size::S),
            "M" => Some(Size::M),
            "L" => Some(Size::L),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Size::S => "S",
            Size::M => "M",
            Size::L => "L",
        }
    }
}

#[cfg(unix)]
struct SizeOverride {
    size: Size,
    by: String,
    reason: String,
    log: PathBuf,
}

#[cfg(unix)]
struct SizeArgs {
    ticket: String,
    repo: PathBuf,
    from: String,
    to: String,
    over: Option<SizeOverride>,
}

/// None: a flag-shape error (usage). The ticket file is the one word that is not a flag; the four override
/// flags are given all or none.
#[cfg(unix)]
fn parse_size_args(a: &[String]) -> Option<SizeArgs> {
    use crate::risk::{BY, abs_ok, reason_ok, sha_ok};
    let (mut ticket, mut repo, mut from, mut to): (Option<&str>, Option<&str>, Option<&str>, Option<&str>) = (None, None, None, None);
    let (mut size, mut by, mut reason, mut log): (Option<&str>, Option<&str>, Option<&str>, Option<&str>) = (None, None, None, None);
    let mut it = a.iter();
    while let Some(arg) = it.next() {
        if arg.starts_with('-') {
            let slot: &mut Option<&str> = match arg.as_str() {
                "--repo-dir" => &mut repo,
                "--from" => &mut from,
                "--to" => &mut to,
                "--override" => &mut size,
                "--by" => &mut by,
                "--reason" => &mut reason,
                "--log" => &mut log,
                _ => return None,
            };
            let v = it.next()?;
            if slot.replace(v.as_str()).is_some() {
                return None;
            }
        } else if arg.is_empty() || ticket.replace(arg.as_str()).is_some() {
            return None;
        }
    }
    let (ticket, repo, from, to) = (ticket?, repo?, from?, to?);
    let over = match (size, by, reason, log) {
        (None, None, None, None) => None,
        (Some(s), Some(b), Some(r), Some(l)) => Some(SizeOverride { size: Size::parse(s)?, by: b.to_string(), reason: r.to_string(), log: PathBuf::from(l) }),
        _ => return None,
    };
    if let Some(o) = &over {
        if !BY.contains(&o.by.as_str()) || !reason_ok(&o.reason) || !abs_ok(o.log.to_str()?) {
            return None;
        }
    }
    if !abs_ok(repo) || !sha_ok(from) || !sha_ok(to) {
        return None;
    }
    Some(SizeArgs { ticket: ticket.to_string(), repo: PathBuf::from(repo), from: from.to_string(), to: to.to_string(), over })
}

/// One changed path of the raw tree compare with its status letter.
#[cfg(unix)]
struct SizeChange {
    path: String,
    status: char,
}

/// The raw tree compare, in git's order. Err is the stderr text: a record that does not parse, or a path that
/// is not UTF-8 or holds a control character (it could not be printed as one line).
#[cfg(unix)]
fn parse_size_changes(raw: &[u8]) -> Result<Vec<SizeChange>, &'static str> {
    const BAD: &str = "the tree compare could not be read";
    const PATH: &str = "a changed path is not utf-8 or holds a control character";
    let mut toks = raw.split(|&b| b == 0).peekable();
    let mut out = Vec::new();
    while let Some(head) = toks.next() {
        if head.is_empty() && toks.peek().is_none() {
            break;
        }
        // `:<old mode> <new mode> <old sha> <new sha> <status>` NUL `<path>` NUL: no rename score with renames off.
        let five = std::str::from_utf8(head).ok().and_then(|h| h.strip_prefix(':')).filter(|h| h.split(' ').count() == 5).ok_or(BAD)?;
        let status = match five.rsplit(' ').next().ok_or(BAD)?.as_bytes() {
            [s @ (b'A' | b'M' | b'D' | b'T')] => *s as char,
            _ => return Err(BAD),
        };
        let path = std::str::from_utf8(toks.next().ok_or(BAD)?).map_err(|_| PATH)?;
        if path.chars().any(char::is_control) {
            return Err(PATH);
        }
        out.push(SizeChange { path: path.to_string(), status });
    }
    Ok(out)
}

/// What one changed path is for the rule: a code file, a new test file, a new Rust module.
#[cfg(unix)]
#[derive(Debug, PartialEq, Eq)]
struct PathKind {
    code: bool,
    test: bool,
    module: bool,
}

/// The path is read by its file name and its folder parts, not by its content. A test or a module is
/// counted when the path is added (`status A`).
#[cfg(unix)]
fn path_kind(path: &str, added: bool) -> PathKind {
    let mut parts = path.split('/');
    let name = parts.next_back().unwrap_or("");
    let folders: Vec<&str> = parts.collect();
    let md = name.ends_with(".md");
    let code = !md && !folders.contains(&"docs");
    // `<ending><extension>`: one extension after the ending, and no second dot in it.
    let ending = |e: &str| name.rsplit_once(e).is_some_and(|(_, ext)| !ext.is_empty() && !ext.contains('.'));
    let test = added
        && !md
        && (folders.iter().any(|f| *f == "tests" || *f == "__tests__")
            || TEST_SUFFIXES.iter().any(|e| ending(e))
            || (name.ends_with(".sh") && name.contains("smoke")));
    let module = added && name.ends_with(".rs") && folders.contains(&"src");
    PathKind { code, test, module }
}

/// The size of a diff before the ticket's size and any override. `one_code`: each changed path is a code file.
#[cfg(unix)]
fn size_computed(files: usize, one_code: bool, new_tests: usize, new_modules: usize) -> Size {
    if files > SIZE_L_OVER {
        Size::L
    } else if files == 1 && one_code && new_tests == 0 && new_modules == 0 {
        Size::S
    } else {
        Size::M
    }
}

/// The final size is the largest of computed, declared and an accepted override. `why` names the first of the
/// three that is equal to it. An override below the computed size is read as none (the caller refuses it).
#[cfg(unix)]
fn size_final(computed: Size, declared: Size, over: Option<Size>) -> (Size, &'static str) {
    let top = computed.max(declared).max(over.filter(|o| *o >= computed).unwrap_or(Size::S));
    let why = if top == computed { "computed" } else if top == declared { "declared" } else { "override" };
    (top, why)
}

/// `harness plan size <ticket-file> --repo-dir <absolute-dir> --from <full-sha> --to <full-sha> [--override <S|M|L>
/// --by <jev|model|human> --reason <text> --log <absolute-file>]` (docs/plan-size.md holds the rule). Exit 0 the size
/// printed; 1 an override that lowers is refused (one stderr line); 2 usage or setup (one stderr line). Git runs
/// read only as `ticket risk` runs it: a dirty work tree, an untracked file and a changed index change nothing. Git
/// reads the config of the repo: a `diff.renames` setting and a replace ref change nothing, and a config that does
/// not parse fails the first call (exit 2). The only write is the append to --log of an accepted override, and it
/// comes before stdout: a stdout that cannot be written leaves that line in the log.
#[cfg(unix)]
fn size_cmd(a: &[String]) -> i32 {
    use crate::risk::{append_log, git, git_ok, read_ticket};
    use std::io::Write;
    let fail = |m: &str| -> i32 {
        eprintln!("harness: error: {m}");
        2
    };
    let Some(args) = parse_size_args(a) else {
        eprintln!("{SIZE_USAGE}");
        return 2;
    };
    let ticket = match read_ticket(&args.ticket) {
        Ok(t) => t,
        Err(m) => return fail(&m),
    };
    let repo = args.repo.as_path();
    if !std::fs::metadata(repo).map(|m| m.is_dir()).unwrap_or(false) {
        return fail("the repo dir is missing or not a folder");
    }
    // Not a git repo, or a repo whose config does not parse: git fails here in both cases.
    match git(repo, &["rev-parse", "--git-dir"]) {
        None => return fail("git cannot run"),
        Some(o) if !o.status.success() => return fail("git could not read the repo dir"),
        Some(_) => {}
    }
    // A folder inside the work tree is refused: the changed paths are named from the top.
    match git(repo, &["rev-parse", "--show-prefix"]) {
        None => return fail("git cannot run"),
        Some(o) if !o.status.success() => return fail("a git call failed"),
        Some(o) if o.stdout.iter().any(|b| *b != b'\n') => return fail("--repo-dir is not the top of the repo"),
        Some(_) => {}
    }
    for (flag, sha) in [("--from", &args.from), ("--to", &args.to)] {
        match git(repo, &["cat-file", "-t", sha]) {
            None => return fail("git cannot run"),
            Some(o) if o.status.success() && o.stdout == b"commit\n" => {}
            Some(_) => return fail(&format!("{flag} is not a commit of the repo")),
        }
    }
    if args.from == args.to {
        return fail("--from equals --to");
    }
    // `--ignore-submodules=none`, the flag `ticket risk` passes too: a `.gitmodules` that marks a submodule
    // `ignore = all` does not hide a changed submodule entry (`tests/plan_size_cli.rs` commits such a file).
    let Some(raw) = git_ok(repo, &["diff-tree", "-r", "-z", "--raw", "--no-renames", "--ignore-submodules=none", &args.from, &args.to]) else {
        return fail("a git call failed");
    };
    let changes = match parse_size_changes(&raw) {
        Ok(c) => c,
        Err(m) => return fail(m),
    };
    if changes.is_empty() {
        return fail("the diff changes no path");
    }
    let mut out = String::new();
    let (mut one_code, mut new_tests, mut new_modules) = (true, 0usize, 0usize);
    for c in &changes {
        let k = path_kind(&c.path, c.status == 'A');
        out.push_str(&format!("path={} status={} test={} module={}\n", c.path, c.status, yn(k.test), yn(k.module)));
        one_code &= k.code;
        new_tests += usize::from(k.test);
        new_modules += usize::from(k.module);
    }
    let computed = size_computed(changes.len(), one_code, new_tests, new_modules);
    // The strict reader admits S, M and L: a value outside them reads as the largest.
    let declared = Size::parse(&ticket.size).unwrap_or(Size::L);
    let over = args.over.as_ref().map(|o| o.size);
    if over.is_some_and(|o| o < computed) {
        eprintln!("harness: size refused: override-lowers computed={} override={}", computed.as_str(), over.map(Size::as_str).unwrap_or_default());
        return 1;
    }
    let (final_size, why) = size_final(computed, declared, over);
    // The log line is written before stdout: the record of an accepted override is there before its answer.
    if let Some(o) = &args.over {
        let effect = if o.size > computed { "raised" } else { "same" };
        let line = format!(
            "size-override ticket={} from={} to={} computed={} override={} by={} effect={effect} reason={}\n",
            ticket.id, args.from, args.to, computed.as_str(), o.size.as_str(), o.by, o.reason
        );
        if let Err(m) = append_log(&o.log, &line) {
            return fail(&m);
        }
    }
    out.push_str(&format!(
        "size={} computed={} declared={} ticket={} from={} to={} files={} new_tests={new_tests} new_modules={new_modules} why={why}",
        final_size.as_str(),
        computed.as_str(),
        declared.as_str(),
        ticket.id,
        args.from,
        args.to,
        changes.len()
    ));
    if computed == Size::L {
        out.push_str(" split=owed");
    }
    out.push('\n');
    let mut so = std::io::stdout().lock();
    match so.write_all(out.as_bytes()).and_then(|_| so.flush()) {
        Ok(()) => 0,
        Err(_) => fail("stdout cannot be written"),
    }
}

#[cfg(unix)]
fn yn(b: bool) -> &'static str {
    if b {
        "yes"
    } else {
        "no"
    }
}

pub fn plan_cmd(a: &[String]) -> i32 {
    if a.first().map(String::as_str) == Some("stale-notes") {
        return stale_notes(&a[1..]);
    }
    if a.first().map(String::as_str) == Some("fresh") {
        return fresh_cmd(&a[1..]);
    }
    if a.first().map(String::as_str) == Some("size") {
        #[cfg(unix)]
        return size_cmd(&a[1..]);
        #[cfg(not(unix))]
        {
            eprintln!("harness: error: plan size is not available on this platform");
            return 2;
        }
    }
    let Some(args) = parse_args(a) else {
        eprintln!("{USAGE}");
        return 2;
    };
    let inp = match read_inputs(&args) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("harness: error: {e}");
            return 2;
        }
    };
    let one = match &args.ticket {
        Some(id) => match inp.tickets.iter().find(|t| &t.id == id) {
            Some(t) => Some(t),
            None => {
                eprintln!("harness: error: the ticket file is missing");
                return 2;
            }
        },
        None => None,
    };
    let cmp = match args.cmp.as_ref().map(read_cmp) {
        Some(Ok(c)) => Some(c),
        Some(Err(e)) => {
            eprintln!("harness: error: {e}");
            return 2;
        }
        None => None,
    };
    match (args.check, one) {
        (true, None) => check(&inp, cmp.as_ref()),
        (true, Some(t)) => check_ticket(&inp, t),
        (false, None) => status(&inp),
        (false, Some(t)) => status_ticket(&inp, t),
    }
}

/// The pure parts of the size rule; the whole output is pinned by `tests/plan_size_cli.rs`.
#[cfg(all(test, unix))]
mod size_tests {
    use super::*;

    fn kind(code: bool, test: bool, module: bool) -> PathKind {
        PathKind { code, test, module }
    }

    #[test]
    fn a_path_is_read_by_its_name_and_its_folders() {
        assert_eq!(path_kind("src/a.rs", true), kind(true, false, true));
        assert_eq!(path_kind("src/tests.rs", true), kind(true, false, true), "tests.rs is a module, not a test file");
        assert_eq!(path_kind("tests/a_cli.rs", true), kind(true, true, false));
        assert_eq!(path_kind("src/__tests__/a.js", true), kind(true, true, false));
        assert_eq!(path_kind("src/c.test.tsx", true), kind(true, true, false));
        assert_eq!(path_kind("x/a.spec.ts", true), kind(true, true, false));
        assert_eq!(path_kind("x/a_test.py", true), kind(true, true, false));
        assert_eq!(path_kind("x/a-test.go", true), kind(true, true, false));
        assert_eq!(path_kind("bw/x-smoke.sh", true), kind(true, true, false));
        for p in ["docs/x.md", "docs/tests/x.md", "README.md", "docs"] {
            assert_eq!(path_kind(p, true), kind(p == "docs", false, false), "{p}");
        }
        for p in ["bw/x-smoke.txt", "src/a.test.ts.snap", "src/a.test", "src/Tests/a.rs", "src/a.rs"] {
            assert!(!path_kind(p, true).test, "{p}");
        }
        // Only an added path is a new test or a new module; a modified one is a plain changed path.
        assert_eq!(path_kind("tests/a_cli.rs", false), kind(true, false, false));
        assert_eq!(path_kind("src/a.rs", false), kind(true, false, false));
        // A test file under docs is a new test file and not a code file.
        assert_eq!(path_kind("docs/tests/x.rs", true), kind(false, true, false));
    }

    #[test]
    fn the_computed_size_follows_the_file_count() {
        use Size::{L, M, S};
        assert_eq!(size_computed(1, true, 0, 0), S);
        assert_eq!(size_computed(1, false, 0, 0), M, "a docs-only path");
        assert_eq!(size_computed(1, true, 1, 0), M, "one new test file");
        assert_eq!(size_computed(1, true, 0, 1), M, "one new Rust module");
        assert_eq!(size_computed(2, true, 0, 0), M);
        assert_eq!(size_computed(5, true, 0, 0), M, "5 paths is still M");
        assert_eq!(size_computed(6, true, 0, 0), L);
    }

    #[test]
    fn the_final_size_is_the_largest_and_why_names_the_first_equal() {
        use Size::{L, M, S};
        assert_eq!(size_final(S, S, None), (S, "computed"));
        assert_eq!(size_final(L, S, None), (L, "computed"), "the declared size does not lower");
        assert_eq!(size_final(S, M, None), (M, "declared"), "the declared size raises");
        assert_eq!(size_final(S, S, Some(M)), (M, "override"));
        assert_eq!(size_final(S, M, Some(M)), (M, "declared"), "a tie of declared and override names declared");
        assert_eq!(size_final(S, L, Some(M)), (L, "declared"));
        assert_eq!(size_final(L, S, Some(M)), (L, "computed"), "an override that lowers is read as none");
    }
}
