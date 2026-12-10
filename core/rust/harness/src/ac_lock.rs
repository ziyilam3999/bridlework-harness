//! `harness ticket ac-lock` (std only, Unix; `docs/ac-lock.md` is the contract). The engine judge of the
//! acceptance-criteria edit lock: `--write` records the hash of a ticket's acceptance criteria when work
//! starts; `--check` says whether they are unchanged, and refuses a change unless a Plan Change Proposal
//! record (`--pcp`) names the ticket, a typed approval, the locked hash and the hash now. Only the decoded
//! `acceptance_criteria` list is hashed, never another key, and no criterion text is printed or written.
//! `--check` writes nothing. An unchanged list answers at once and never reads the pcp file.
//! Exit codes: 0 written, unchanged or changed-approved (one stdout line); 1 refused; 2 usage or setup
//! error. A caller treats every non-zero exit as a refusal. A standard stream that is closed before the
//! verb starts changes only what is printed: the verb exits 0 with no line when stdout is closed, and
//! keeps its exit code when stderr is closed (`docs/ac-lock.md`, Standard streams). The verb's own
//! refusal and setup lines are one stderr line with no path. A ticket the strict reader refuses gets the
//! reader's error text after the prefix, on one line: each control character and each of U+2028 and
//! U+2029 in that text is printed as a space. That text can hold ticket content, so also a path.

use crate::ticket::Ticket;
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};

pub const USAGE: &str = "usage: harness ticket ac-lock <ticket-file> (--write <absolute-file> | --check <absolute-file> [--pcp <absolute-file>])";

/// Largest accepted lock or pcp file, in bytes.
const MAX_RECORD_BYTES: usize = 4096;
const MAX_TICKET_BYTES: u64 = 1024 * 1024;
/// The lock file around the id: `ticket=`, a line feed, `ac_sha256=`, 64 hex, a line feed.
const LOCK_FRAME_BYTES: usize = 83;

fn usage() -> i32 {
    eprintln!("{USAGE}");
    2
}

/// `text` on one line, with a space in place of every control character (a line feed, a carriage return,
/// a tab and the other C0 bytes, the delete byte and the C1 bytes) and of U+2028 and U+2029. So a
/// message that holds text read from a ticket prints as one stderr line, whatever the ticket holds.
fn one_line(text: &str) -> String {
    text.chars().map(|c| if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') { ' ' } else { c }).collect()
}

/// Every exit 2 line but the usage line goes through here, so each is one stderr line on every path.
fn fail(m: &str) -> i32 {
    eprintln!("harness: error: {}", one_line(m));
    2
}

fn refuse(token: &str) -> i32 {
    eprintln!("harness: ac-lock refused: {token}");
    1
}

fn refuse_with(token: &str, fields: &str) -> i32 {
    eprintln!("harness: ac-lock refused: {token} {fields}");
    1
}

fn abs_ok(s: &str) -> bool {
    let p = Path::new(s);
    p.is_absolute() && !p.components().any(|c| matches!(c, Component::ParentDir))
}

/// Do the two paths name one file: the same path as given, or one file behind a symbolic link in either
/// path.
fn same_file(a: &str, b: &str) -> bool {
    if Path::new(a) == Path::new(b) {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

enum Mode {
    Write(PathBuf),
    Check { lock: PathBuf, pcp: Option<PathBuf> },
}

/// None: a flag-shape error (usage). The ticket file is the one word that is not a flag. Exactly one of
/// `--write` and `--check`; `--pcp` only beside `--check`; every flag at most once; an absolute path with
/// no `..` part for each flag; the lock is not the ticket file and the pcp is neither of the two.
fn parse_args(a: &[String]) -> Option<(String, Mode)> {
    let (mut ticket, mut write, mut check, mut pcp): (Option<&str>, Option<&str>, Option<&str>, Option<&str>) = (None, None, None, None);
    let mut it = a.iter();
    while let Some(arg) = it.next() {
        if arg.starts_with('-') {
            let slot = match arg.as_str() {
                "--write" => &mut write,
                "--check" => &mut check,
                "--pcp" => &mut pcp,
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
    let ticket = ticket?;
    let (lock, pcp) = match (write, check) {
        (Some(lock), None) if pcp.is_none() => (lock, None),
        (None, Some(lock)) => (lock, pcp),
        _ => return None,
    };
    let clashes = |p: &str| same_file(lock, p) || same_file(ticket, p);
    if !abs_ok(lock) || same_file(lock, ticket) || pcp.is_some_and(|p| !abs_ok(p) || clashes(p)) {
        return None;
    }
    let to_path = |s: &str| PathBuf::from(s);
    let mode = match pcp {
        None if write.is_some() => Mode::Write(to_path(lock)),
        None => Mode::Check { lock: to_path(lock), pcp: None },
        Some(p) => Mode::Check { lock: to_path(lock), pcp: Some(to_path(p)) },
    };
    Some((ticket.to_string(), mode))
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
    Ticket::parse_bytes(&bytes).map_err(|e| format!("the ticket file is refused: {e}"))
}

/// The id is written into the lock and printed, so it must be a plain token, and short enough that its
/// lock fits the record cap (so `--write` never makes a lock that `--check` refuses for its size).
fn id_ok(id: &str) -> bool {
    crate::events::token_ok(id) && id.len() <= MAX_RECORD_BYTES - LOCK_FRAME_BYTES
}

/// The AC hash: for each criterion in order, its UTF-8 byte length in decimal, `:`, its bytes (as the strict
/// reader decoded them), one LF; the SHA-256 of all of that. No Unicode normalisation, no trimming, so the
/// spelling of the JSON around the list changes nothing and no other key is read.
fn ac_hash(list: &[String]) -> String {
    let mut data = Vec::new();
    for c in list {
        data.extend_from_slice(c.len().to_string().as_bytes());
        data.push(b':');
        data.extend_from_slice(c.as_bytes());
        data.push(b'\n');
    }
    crate::launcher::sha256_hex(&data)
}

/// The bytes of one record, read no further than one byte over the cap. A missing path is `missing`.
/// `not_regular` covers three cases: the lookup finds something other than a regular file (a symbolic
/// link, a folder, a fifo), the lookup fails with an error other than not-found, or the regular file
/// cannot be opened or read. The lookup does not follow a symbolic link on the record's own name: a link
/// of that name is not regular, also when it points at a regular file. A symbolic link in the path to the
/// record is followed. The file is opened with `O_NOFOLLOW` and `O_NONBLOCK`, so a link or a fifo swapped
/// in after the lookup fails the open instead of being followed or waited on. A hard link is a regular
/// file.
fn read_record(path: &Path, missing: &'static str, not_regular: &'static str) -> Result<Vec<u8>, &'static str> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(missing),
        _ => return Err(not_regular),
    }
    let mut bytes = Vec::new();
    let read = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(crate::open_flags::OPEN_NOFOLLOW_NONBLOCK)
        .open(path)
        .and_then(|f| f.take(MAX_RECORD_BYTES as u64 + 1).read_to_end(&mut bytes));
    if read.is_err() {
        return Err(not_regular);
    }
    Ok(bytes)
}

/// The `key=value` lines of a record. Err: over the byte cap, not UTF-8, a carriage return anywhere, no
/// final line feed, a blank line, a blank (a space or a tab) anywhere (so none around `=`), or a line that
/// is not one `key=value` with a plain-token key and one `=` (so no second `=` in the value).
fn pairs(bytes: &[u8]) -> Result<Vec<(&str, &str)>, ()> {
    if bytes.len() > MAX_RECORD_BYTES {
        return Err(());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| ())?;
    if text.contains('\r') {
        return Err(());
    }
    let body = text.strip_suffix('\n').ok_or(())?;
    body.split('\n')
        .map(|l| {
            if l.is_empty() || l.contains(' ') || l.contains('\t') {
                return Err(());
            }
            let (k, v) = l.split_once('=').ok_or(())?;
            if k.is_empty() || !crate::events::token_ok(k) || v.contains('=') {
                Err(())
            } else {
                Ok((k, v))
            }
        })
        .collect()
}

fn hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The lock's ticket and hash. Err: not exactly the two lines `ticket=<plain token>` then
/// `ac_sha256=<64 lowercase hex>`, in that order.
fn locked(bytes: &[u8]) -> Result<(&str, &str), ()> {
    match pairs(bytes)?.as_slice() {
        [("ticket", t), ("ac_sha256", h)] if crate::events::token_ok(t) && hex64(h) => Ok((t, h)),
        _ => Err(()),
    }
}

struct Pcp<'a> {
    ticket: &'a str,
    approved_by: &'a str,
    old: &'a str,
    new: &'a str,
}

/// The pcp's four lines in any order, each key exactly once, no other key, both hashes 64 lowercase hex.
fn proposal(bytes: &[u8]) -> Result<Pcp<'_>, ()> {
    let p = pairs(bytes)?;
    if p.len() != 4 {
        return Err(());
    }
    let one = |key: &str| -> Result<&str, ()> {
        let mut hits = p.iter().filter(|(k, _)| *k == key);
        let (_, v) = *hits.next().ok_or(())?;
        if hits.next().is_some() {
            return Err(());
        }
        Ok(v)
    };
    let (ticket, approved_by, old, new) = (one("ticket")?, one("approved_by")?, one("old_ac_sha256")?, one("new_ac_sha256")?);
    if !hex64(old) || !hex64(new) {
        return Err(());
    }
    Ok(Pcp { ticket, approved_by, old, new })
}

/// `WAITING-` then 1 to 9 digits, the first of them 1 to 9. Typed only: the verb does not check the
/// approval against the ask ledger.
fn typed_approval(s: &str) -> bool {
    let Some(d) = s.strip_prefix("WAITING-") else { return false };
    (1..=9).contains(&d.len()) && d.as_bytes()[0] != b'0' && d.bytes().all(|b| b.is_ascii_digit())
}

enum Verdict {
    /// A refusal token.
    Refused(&'static str),
    /// The AC changed and no `--pcp` was given: the refusal line adds the ticket, the locked hash and the
    /// hash now.
    Changed(String),
    /// A setup error: exit 2.
    Failed(String),
}

/// Creates the lock and nothing else. `<lock>.part` is made with `create_new` (`O_CREAT|O_EXCL`), so a
/// `.part` of any kind is refused and left as it was; it is written and synced, then hard-linked to
/// `<lock>`, which fails when anything has that name (no replace). The part is then removed once, on
/// every path, and `settled` judges the link and that removal together. When the link fails, this run
/// makes no lock and the removal is not reported. When the link is made and the removal fails, the lock
/// is made, the part stays (nothing removes it a second time) and the verb exits 2: `the lock file is
/// written but its part file cannot be removed`.
fn write_lock(lock: &Path, id: &str, hash: &str) -> Result<(), Verdict> {
    let mut part = lock.as_os_str().to_os_string();
    part.push(".part");
    let part = PathBuf::from(part);
    match std::fs::symlink_metadata(lock) {
        Ok(_) => return Err(Verdict::Refused("lock-exists")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(Verdict::Failed("the lock file cannot be checked".to_string())),
    }
    let mut file = match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o644).open(&part) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(Verdict::Refused("lock-part-exists")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Verdict::Failed("the folder of the lock file is missing".to_string())),
        Err(_) => return Err(Verdict::Failed("the lock file cannot be written".to_string())),
    };
    let text = format!("ticket={id}\nac_sha256={hash}\n");
    let linked = file.write_all(text.as_bytes()).and_then(|_| file.sync_all()).and_then(|_| std::fs::hard_link(&part, lock));
    settled(linked, std::fs::remove_file(&part))
}

/// The verdict of `--write` from the link and the one removal of the part. The removal counts only when
/// the link is made: the verb needs it then, and without it exits 2 while the part stays. When the link
/// fails, no lock is made and the removal changes nothing, so its result is not reported.
fn settled(linked: std::io::Result<()>, removed: std::io::Result<()>) -> Result<(), Verdict> {
    match linked {
        Ok(()) => match removed {
            Ok(()) => Ok(()),
            Err(_) => Err(Verdict::Failed("the lock file is written but its part file cannot be removed".to_string())),
        },
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(Verdict::Refused("lock-exists")),
        Err(_) => Err(Verdict::Failed("the lock file cannot be written".to_string())),
    }
}

/// The judgement of `--check`. Ok is the stdout line; Err says what to print.
fn judge(lock: &Path, pcp: Option<&Path>, id: &str, now: &str) -> Result<String, Verdict> {
    let bytes = read_record(lock, "no-lock", "lock-not-regular").map_err(Verdict::Refused)?;
    let (locked_id, locked) = locked(&bytes).map_err(|_| Verdict::Refused("lock-shape"))?;
    if locked_id != id {
        return Err(Verdict::Refused("lock-ticket"));
    }
    if locked == now {
        return Ok(format!("ac-lock: unchanged ticket={id}\n"));
    }
    let Some(pcp_path) = pcp else { return Err(Verdict::Changed(locked.to_string())) };
    let record = read_record(pcp_path, "no-pcp", "pcp-not-regular").map_err(Verdict::Refused)?;
    let p = proposal(&record).map_err(|_| Verdict::Refused("pcp-shape"))?;
    if p.ticket != id {
        return Err(Verdict::Refused("pcp-ticket"));
    }
    if !typed_approval(p.approved_by) {
        return Err(Verdict::Refused("pcp-approval"));
    }
    if p.old != locked {
        return Err(Verdict::Refused("pcp-old"));
    }
    if p.new != now {
        return Err(Verdict::Refused("pcp-new"));
    }
    Ok(format!("ac-lock: changed-approved ticket={id} pcp={} now={now}\n", p.approved_by))
}

fn print(line: &str) -> i32 {
    let mut so = std::io::stdout().lock();
    match so.write_all(line.as_bytes()).and_then(|_| so.flush()) {
        Ok(()) => 0,
        Err(_) => fail("stdout cannot be written"),
    }
}

pub fn ac_lock_cmd(a: &[String]) -> i32 {
    let Some((file, mode)) = parse_args(a) else { return usage() };
    let ticket = match read_ticket(&file) {
        Ok(t) => t,
        Err(m) => return fail(&m),
    };
    if !id_ok(&ticket.id) {
        return refuse("ticket-id");
    }
    let (id, now) = (ticket.id.as_str(), ac_hash(&ticket.acceptance_criteria));
    let out = match mode {
        Mode::Write(lock) => write_lock(&lock, id, &now).map(|_| format!("ac-lock: written ticket={id} ac_sha256={now}\n")),
        Mode::Check { lock, pcp } => judge(&lock, pcp.as_deref(), id, &now),
    };
    match out {
        Ok(line) => print(&line),
        Err(Verdict::Refused(token)) => refuse(token),
        Err(Verdict::Changed(locked)) => refuse_with("ac-changed", &format!("ticket={id} locked={locked} now={now}")),
        Err(Verdict::Failed(m)) => fail(&m),
    }
}

#[cfg(test)]
mod tests {
    use super::{settled, Verdict};
    use std::io::ErrorKind::{AlreadyExists, Other, PermissionDenied};

    /// What `settled` answers, in words, so the table needs no `Debug` on the verdict.
    fn said(out: Result<(), Verdict>) -> String {
        match out {
            Ok(()) => "ok".to_string(),
            Err(Verdict::Refused(token)) => format!("refused: {token}"),
            Err(Verdict::Changed(_)) => "changed".to_string(),
            Err(Verdict::Failed(m)) => format!("error: {m}"),
        }
    }

    /// The two ends of `--write` that no run of the binary can plant without a race: the link is made and
    /// the part cannot be removed, and the lock name is taken between the lookup and the link. The part
    /// is removed once, so a removal that fails after a made link is reported, and none is retried.
    #[test]
    fn the_part_counts_only_when_the_link_is_made() {
        let failed = |kind| Err(std::io::Error::from(kind));
        let gone = || failed(PermissionDenied);
        let cases = [
            ("link made, part removed", settled(Ok(()), Ok(())), "ok"),
            ("link made, part not removed", settled(Ok(()), gone()), "error: the lock file is written but its part file cannot be removed"),
            ("lock name taken, part removed", settled(failed(AlreadyExists), Ok(())), "refused: lock-exists"),
            ("lock name taken, part not removed", settled(failed(AlreadyExists), gone()), "refused: lock-exists"),
            ("write, sync or link failed, part removed", settled(failed(Other), Ok(())), "error: the lock file cannot be written"),
            ("write, sync or link failed, part not removed", settled(failed(Other), gone()), "error: the lock file cannot be written"),
        ];
        for (name, out, want) in cases {
            assert_eq!(said(out), want, "{name}");
        }
    }
}
