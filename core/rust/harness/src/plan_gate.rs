//! `harness ticket plan-gate` (std only, Unix; `docs/plan-gate.md` is the contract). Read-only: it says
//! whether a size-L ticket may start, which is so only when a plan record and a plan-review record that
//! names the plan's SHA-256 both sit under `--plan-records`. A size S or M ticket needs no plan. It
//! writes nothing and reads nothing under `--plan-records` for a small ticket; a caller refuses on a
//! non-zero exit. It proves that the two files exist and agree, not who reviewed.
//! Exit codes: 0 not needed or pass (one stdout line); 1 refused; 2 usage or setup error. The gate's
//! own refusal and setup lines are one stderr line with no path. A ticket the strict reader refuses
//! gets the reader's error text after the gate's prefix, unchanged. That text can hold ticket
//! content, so also a line break or a path.

use crate::ticket::Ticket;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

pub const USAGE: &str = "usage: harness ticket plan-gate <ticket-file> --plan-records <absolute-dir>";

const MAX_RECORD_BYTES: usize = 1024 * 1024;
const MAX_TICKET_BYTES: u64 = 1024 * 1024;
const MAX_ID_BYTES: usize = 200;
const VERDICT_PREFIX: &[u8] = b"verdict=PASS plan_sha256=";

fn usage() -> i32 {
    eprintln!("{USAGE}");
    2
}

fn fail(m: &str) -> i32 {
    eprintln!("harness: error: {m}");
    2
}

fn refuse(token: &str) -> i32 {
    eprintln!("harness: plan-gate refused: {token}");
    1
}

fn abs_ok(s: &str) -> bool {
    let p = Path::new(s);
    p.is_absolute() && !p.components().any(|c| matches!(c, Component::ParentDir))
}

/// A plain file name: 1 to 200 bytes of letters, digits, `.`, `_` or `-`, and neither `.` nor `..`. The
/// id names two files under `--plan-records`, so it must not hold a path.
fn plain_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_ID_BYTES && s != "." && s != ".." && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// None: a flag-shape error (usage). The ticket file is the one word that is not a flag.
fn parse_args(a: &[String]) -> Option<(String, PathBuf)> {
    let (mut ticket, mut dir): (Option<&str>, Option<&str>) = (None, None);
    let mut it = a.iter();
    while let Some(arg) = it.next() {
        if arg.starts_with('-') {
            if arg != "--plan-records" {
                return None;
            }
            let v = it.next()?;
            if dir.replace(v.as_str()).is_some() {
                return None;
            }
        } else if arg.is_empty() || ticket.replace(arg.as_str()).is_some() {
            return None;
        }
    }
    let (ticket, dir) = (ticket?, dir?);
    abs_ok(dir).then(|| (ticket.to_string(), PathBuf::from(dir)))
}

fn read_ticket(file: &str) -> Result<Ticket, String> {
    if !std::fs::metadata(file).map(|m| m.is_file()).unwrap_or(false) {
        return Err("the ticket file is missing or not a plain file".to_string());
    }
    let mut bytes = Vec::new();
    let read = std::fs::File::open(file).and_then(|f| f.take(MAX_TICKET_BYTES + 1).read_to_end(&mut bytes));
    if read.is_err() {
        return Err("the ticket file cannot be read".to_string());
    }
    if bytes.len() as u64 > MAX_TICKET_BYTES {
        return Err("the ticket file is over 1 MiB".to_string());
    }
    let ticket = Ticket::parse_bytes(&bytes).map_err(|e| format!("the ticket file is refused: {e}"))?;
    if !plain_id(&ticket.id) {
        return Err("the ticket id is not a plain file name".to_string());
    }
    Ok(ticket)
}

/// The bytes of one record, read no further than one byte over the cap. A missing path is `missing`.
/// `not_regular` covers three cases: the lookup finds something other than a regular file, the lookup
/// fails with an error other than not-found, or the regular file cannot be opened or read. The lookup
/// does not follow a symbolic link on the record's own name: a link of that name is not regular, also
/// when it points at a regular file. A symbolic link in the path to the record is followed. The file
/// is opened by name after the lookup: a swap in between is not caught. A file named by a hard link
/// is regular.
fn read_record(path: &Path, missing: &'static str, not_regular: &'static str) -> Result<Vec<u8>, &'static str> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(missing),
        _ => return Err(not_regular),
    }
    let mut bytes = Vec::new();
    let read = std::fs::File::open(path).and_then(|f| f.take(MAX_RECORD_BYTES as u64 + 1).read_to_end(&mut bytes));
    if read.is_err() {
        return Err(not_regular);
    }
    Ok(bytes)
}

/// The review's first line, as far as the first newline or the end of the file.
fn first_line(bytes: &[u8]) -> &[u8] {
    bytes.split(|&b| b == b'\n').next().unwrap_or_default()
}

/// The plan sha the first line names, when the line is exactly the pass form with 64 lowercase hex.
fn reviewed_sha(line: &[u8]) -> Option<&[u8]> {
    line.strip_prefix(VERDICT_PREFIX).filter(|h| h.len() == 64 && h.iter().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b)))
}

/// The judgement of one size-L ticket: Ok is the sha256 of the plan record; Err is the refusal token.
fn gate(dir: &Path, id: &str) -> Result<String, &'static str> {
    let plan = read_record(&dir.join(format!("{id}.plan.md")), "no-plan-record", "plan-record-not-regular")?;
    if plan.is_empty() {
        return Err("plan-record-empty");
    }
    if plan.len() > MAX_RECORD_BYTES {
        return Err("plan-record-too-big");
    }
    let review = read_record(&dir.join(format!("{id}.plan-review.md")), "no-plan-review-record", "plan-review-record-not-regular")?;
    if review.len() > MAX_RECORD_BYTES {
        return Err("plan-review-record-too-big");
    }
    let Some(named) = reviewed_sha(first_line(&review)) else { return Err("review-not-pass") };
    let sha = crate::launcher::sha256_hex(&plan);
    if named != sha.as_bytes() {
        return Err("review-is-for-another-plan");
    }
    Ok(sha)
}

fn print(line: &str) -> i32 {
    let mut so = std::io::stdout().lock();
    match so.write_all(line.as_bytes()).and_then(|_| so.flush()) {
        Ok(()) => 0,
        Err(_) => fail("stdout cannot be written"),
    }
}

pub fn plan_gate_cmd(a: &[String]) -> i32 {
    let Some((file, dir)) = parse_args(a) else { return usage() };
    let ticket = match read_ticket(&file) {
        Ok(t) => t,
        Err(m) => return fail(&m),
    };
    if ticket.size != "L" {
        return print(&format!("plan-gate not-needed size={}\n", ticket.size));
    }
    match gate(&dir, &ticket.id) {
        Ok(sha) => print(&format!("plan-gate pass size=L plan_sha256={sha}\n")),
        Err(token) => refuse(token),
    }
}
