//! `harness review spot-check` and `harness review spot-check-replay` (std only, Unix; `docs/spot-check.md` is
//! the contract). The spot-check is a 1-in-5 draw over the tickets of size S or M whose risk class is `low`. One
//! call draws once for one ticket on one event log: under the writer's lock it looks for the ticket's earlier draw
//! and, when the log holds none, takes 32 fresh bytes from the OS random source, computes the draw from the seed
//! and the ticket id, and appends one `spot_check_draw` event that carries the seed itself. The event is written
//! after the draw is made, and the look-up and the append share one lock, so a ticket gets one draw per log. No
//! flag, file or environment name sets the seed.
//! `spot-check-replay` reads the first event of a ticket and derives the draw again from its seed.
//! The risk class is the caller's input (`harness ticket risk` prints it). The verbs decide no review and mark
//! nothing Done: a caller uses the printed line.
//! Exit codes: 0 a line is printed (draw, replay ok, or not eligible); 1 replay mismatch or no draw to replay;
//! 2 usage, a bad ticket, an unreadable seed source or a bad log (one stderr line, no path, nothing appended).

use crate::events::{self, AppendError, Field, Kind, Record};
use crate::launcher::sha256_hex;
use crate::ticket::Ticket;
use std::cell::Cell;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

pub const USAGE: &str = "usage: harness review spot-check <ticket-file> --risk <low|high> --log <absolute-file> [--ts-ms <n>]";
pub const REPLAY_USAGE: &str = "usage: harness review spot-check-replay --log <absolute-file> --ticket <id>";

/// Bytes of one seed, and the length of its hex form.
const SEED_BYTES: usize = 32;
const SEED_HEX: usize = 2 * SEED_BYTES;
/// Hex characters of the digest that become the draw.
const DRAW_HEX: usize = 16;
const SIDES: u64 = 5;
const URANDOM: &str = "/dev/urandom";
/// One byte over the 1 MiB ticket cap: an oversize file is read no further than this, then refused by the strict reader.
const TICKET_READ_LIMIT: u64 = 1024 * 1024 + 1;

fn usage(line: &str) -> i32 {
    eprintln!("{line}");
    2
}

fn fail(m: &str) -> i32 {
    eprintln!("harness: error: {m}");
    2
}

fn abs_ok(s: &str) -> bool {
    let p = Path::new(s);
    p.is_absolute() && !p.components().any(|c| matches!(c, Component::ParentDir))
}

fn lower_hex(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn hex_value(b: u8) -> u64 {
    match b {
        b'0'..=b'9' => (b - b'0') as u64,
        _ => (b - b'a' + 10) as u64,
    }
}

/// The draw of one seed for one ticket id: the first 16 hex characters of the sha256 of the 32 seed bytes, one LF
/// byte and the id bytes, read as a whole number, modulo 5.
pub(crate) fn draw(seed: &[u8; SEED_BYTES], id: &str) -> u64 {
    let mut m = Vec::with_capacity(SEED_BYTES + 1 + id.len());
    m.extend_from_slice(seed);
    m.push(b'\n');
    m.extend_from_slice(id.as_bytes());
    let hex = sha256_hex(&m);
    hex.as_bytes()[..DRAW_HEX].iter().fold(0u64, |d, b| d * 16 + hex_value(*b)) % SIDES
}

/// A draw of 0 is the sampled fifth.
pub(crate) fn sampled(draw: u64) -> bool {
    draw == 0
}

/// 32 bytes from `r`. A short read or a read error is a refusal, so a partial seed cannot become a draw.
fn seed_from(r: &mut impl Read) -> Result<[u8; SEED_BYTES], std::io::Error> {
    let mut seed = [0u8; SEED_BYTES];
    r.read_exact(&mut seed)?;
    Ok(seed)
}

/// The seed of one draw: fresh bytes of the OS random source.
fn fresh_seed() -> Result<[u8; SEED_BYTES], String> {
    let read = std::fs::File::open(URANDOM).and_then(|mut f| seed_from(&mut f));
    read.map_err(|_| "the OS random source cannot be read".to_string())
}

fn seed_hex(seed: &[u8; SEED_BYTES]) -> String {
    seed.iter().map(|b| format!("{b:02x}")).collect()
}

fn seed_from_hex(s: &str) -> Option<[u8; SEED_BYTES]> {
    if s.len() != SEED_HEX || !lower_hex(s) {
        return None;
    }
    let b = s.as_bytes();
    let mut seed = [0u8; SEED_BYTES];
    for (i, out) in seed.iter_mut().enumerate() {
        *out = (hex_value(b[2 * i]) * 16 + hex_value(b[2 * i + 1])) as u8;
    }
    Some(seed)
}

fn yes_no(b: bool) -> &'static str {
    if b {
        "yes"
    } else {
        "no"
    }
}

fn now_ms() -> u64 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_millis() as u64,
        Err(_) => 0,
    }
}

/// The ticket file through the strict reader, bounded to the 1 MiB cap.
fn read_ticket(file: &str) -> Result<Ticket, String> {
    if !std::fs::metadata(file).map(|m| m.is_file()).unwrap_or(false) {
        return Err("the ticket file is missing or not a plain file".to_string());
    }
    let mut bytes = Vec::new();
    let read = std::fs::File::open(file).and_then(|f| f.take(TICKET_READ_LIMIT).read_to_end(&mut bytes));
    if read.is_err() {
        return Err("the ticket file cannot be read".to_string());
    }
    Ticket::parse_bytes(&bytes).map_err(|e| format!("the ticket file is refused: {e}"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    Low,
    High,
}

impl Class {
    fn as_str(self) -> &'static str {
        match self {
            Class::Low => "low",
            Class::High => "high",
        }
    }

    fn parse(s: &str) -> Option<Class> {
        match s {
            "low" => Some(Class::Low),
            "high" => Some(Class::High),
            _ => None,
        }
    }
}

struct Args {
    ticket: String,
    risk: Class,
    log: PathBuf,
    ts_ms: Option<u64>,
}

/// None: a flag-shape error (usage). The ticket file is the one word that is not a flag.
fn parse_args(a: &[String]) -> Option<Args> {
    let (mut ticket, mut risk, mut log, mut ts): (Option<&str>, Option<&str>, Option<&str>, Option<&str>) = (None, None, None, None);
    let mut it = a.iter();
    while let Some(arg) = it.next() {
        if arg.starts_with('-') {
            let slot: &mut Option<&str> = match arg.as_str() {
                "--risk" => &mut risk,
                "--log" => &mut log,
                "--ts-ms" => &mut ts,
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
    let ts_ms = match ts {
        None => None,
        Some(t) if !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()) => Some(t.parse::<u64>().ok()?),
        Some(_) => return None,
    };
    Some(Args { ticket: ticket?.to_string(), risk: Class::parse(risk?)?, log: PathBuf::from(log?), ts_ms })
}

/// The log and the ticket id of a replay. None: a flag-shape error (usage).
fn parse_replay_args(a: &[String]) -> Option<(PathBuf, String)> {
    let (mut log, mut ticket): (Option<&str>, Option<&str>) = (None, None);
    let mut it = a.iter();
    while let Some(arg) = it.next() {
        let slot: &mut Option<&str> = match arg.as_str() {
            "--log" => &mut log,
            "--ticket" => &mut ticket,
            _ => return None,
        };
        let v = it.next()?;
        if slot.replace(v.as_str()).is_some() {
            return None;
        }
    }
    Some((PathBuf::from(log?), ticket?.to_string()))
}

/// Why a draw stopped before a line was printed: a refusal of the events writer, of the record builder or of the seed
/// source, or a logged draw that cannot be read back. The text is the stderr line after `harness: error: `.
#[derive(Debug)]
struct Refused(String);

impl From<AppendError> for Refused {
    fn from(e: AppendError) -> Self {
        Refused(e.to_string())
    }
}

/// The draw, sampled and seed hex of a `spot_check_draw` record, built or read. A record that passed the kind's
/// shapes holds all three; anything else is a refusal.
fn logged(rec: &Record) -> Option<(u64, bool, &str)> {
    match (rec.field("draw"), rec.field("sampled"), rec.field("seed")) {
        (Some(Field::Num(d)), Some(Field::Str(s)), Some(Field::Str(seed))) if s == "yes" || s == "no" => Some((*d, s == "yes", seed.as_str())),
        _ => None,
    }
}

fn owned(line: Option<(u64, bool, &str)>) -> Option<(u64, bool, String)> {
    line.map(|(d, s, seed)| (d, s, seed.to_string()))
}

/// The first `spot_check_draw` record of a ticket in a clean read.
fn first_draw<'a>(read: &'a events::LogRead, id: &str) -> Option<&'a Record> {
    read.events.iter().find(|e| e.kind == Kind::SpotCheckDraw && matches!(e.field("ticket"), Some(Field::Str(t)) if t == id))
}

fn print_draw(d: u64, is_sampled: bool, seed: &str) {
    println!("spot-check sampled={} draw={d} seed={seed}", yes_no(is_sampled));
}

/// `harness review spot-check <ticket-file> --risk <low|high> --log <absolute-file> [--ts-ms <n>]`: prints
/// `spot-check not-eligible size=<s> risk=<r>` (exit 0, the log untouched) for a size L ticket or a high risk
/// class; else draws once for the ticket on the log and prints `spot-check sampled=<yes|no> draw=<n>
/// seed=<64 hex>`, exit 0. When the log already holds a draw for the ticket, that first draw is printed and
/// nothing is appended.
pub fn spot_check_cmd(a: &[String]) -> i32 {
    let Some(args) = parse_args(a) else { return usage(USAGE) };
    if !abs_ok(args.log.to_str().unwrap_or("")) {
        return usage(USAGE);
    }
    let ticket = match read_ticket(&args.ticket) {
        Ok(t) => t,
        Err(m) => return fail(&m),
    };
    let id = ticket.id.as_str();
    if !events::token_ok(id) || !events::token_ok(ticket.repo_id.as_str()) {
        return fail("the ticket id or the repo id is not an event token");
    }
    let size = ticket.size.as_str();
    if size == "L" || args.risk == Class::High {
        println!("spot-check not-eligible size={size} risk={}", args.risk.as_str());
        return 0;
    }
    // A link on the log's name is refused here: the events writer follows a link that stays inside its root.
    if std::fs::symlink_metadata(&args.log).map(|m| m.file_type().is_symlink()).unwrap_or(false) {
        return fail("--log is a symbolic link");
    }
    let root = PathBuf::from(args.log.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("/")));
    match draw_once(&root, &args.log, &ticket, args.risk, args.ts_ms, fresh_seed) {
        Ok((d, is_sampled, seed)) => {
            print_draw(d, is_sampled, &seed);
            0
        }
        Err(m) => fail(&m.0),
    }
}

/// One eligible ticket's draw on one log: its earlier draw, or a new one appended. The look-up, the seed read and
/// the append run under the writer's lock, and the seed source is read only when the log holds no draw for the
/// ticket. The result is the `draw`, `sampled` and seed hex of the line to print.
fn draw_once(
    root: &Path,
    log: &Path,
    ticket: &Ticket,
    risk: Class,
    ts_ms: Option<u64>,
    seed_source: impl FnOnce() -> Result<[u8; SEED_BYTES], String>,
) -> Result<(u64, bool, String), Refused> {
    let (id, size) = (ticket.id.as_str(), ticket.size.as_str());
    // What the new record holds, for the line printed after it was written.
    let mine = Cell::new(None);
    let earlier = events::append_record_once(root, log, Kind::SpotCheckDraw, "ticket", id, || {
        let seed = seed_source().map_err(Refused)?;
        let d = draw(&seed, id);
        let rec = Record::build(
            Kind::SpotCheckDraw,
            ts_ms.unwrap_or_else(now_ms),
            &[
                ("ticket", Field::Str(id.to_string())),
                ("repo", Field::Str(ticket.repo_id.as_str().to_string())),
                ("size", Field::Str(size.to_string())),
                ("risk", Field::Str(risk.as_str().to_string())),
                ("seed", Field::Str(seed_hex(&seed))),
                ("draw", Field::Num(d)),
                ("sampled", Field::Str(yes_no(sampled(d)).to_string())),
            ],
        )
        .map_err(Refused)?;
        mine.set(owned(logged(&rec)));
        Ok::<_, Refused>(rec)
    })?;
    match earlier {
        Some(first) => owned(logged(&first)),
        None => mine.take(),
    }
    .ok_or_else(|| Refused("the logged draw cannot be read".to_string()))
}

/// `harness review spot-check-replay --log <absolute-file> --ticket <id>`: derives the draw again from the seed of
/// the ticket's first `spot_check_draw` event. Exit 0 when both match, 1 on a mismatch (`none` when the log holds
/// no draw for the ticket), 2 on a usage error, a bad ticket id or a bad log.
pub fn spot_check_replay_cmd(a: &[String]) -> i32 {
    let Some((log, id)) = parse_replay_args(a) else { return usage(REPLAY_USAGE) };
    if !abs_ok(log.to_str().unwrap_or("")) {
        return usage(REPLAY_USAGE);
    }
    if !events::token_ok(&id) {
        return fail("the ticket id is not an event token");
    }
    let read = match events::read_log(&log) {
        Ok(r) => r,
        Err(e) => return fail(&e),
    };
    if let Some(c) = &read.corrupt {
        return fail(&format!("log is corrupt at line {}: {}", c.line, c.msg));
    }
    if let Some(t) = &read.torn_tail {
        return fail(&format!("log has a torn tail at line {}", t.line));
    }
    let Some(first) = first_draw(&read, &id) else {
        println!("spot-check-replay none ticket={id}");
        return 1;
    };
    let Some((logged_draw, logged_sampled, seed_hex)) = logged(first) else { return fail("the logged draw cannot be read") };
    let Some(seed) = seed_from_hex(seed_hex) else { return fail("the logged seed is not 64 lowercase hex characters") };
    let replayed = draw(&seed, &id);
    let replayed_sampled = sampled(replayed);
    if replayed == logged_draw && replayed_sampled == logged_sampled {
        println!("spot-check-replay ok ticket={id} draw={replayed} sampled={}", yes_no(replayed_sampled));
        return 0;
    }
    println!("spot-check-replay mismatch ticket={id} logged={logged_draw}/{} replayed={replayed}/{}", yes_no(logged_sampled), yes_no(replayed_sampled));
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// The replay seed of the tests: the bytes 0x00 to 0x1f.
    const SEED_HEX_TEXT: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

    fn seed() -> [u8; SEED_BYTES] {
        seed_from_hex(SEED_HEX_TEXT).unwrap()
    }

    /// A scratch folder outside the repo, removed on drop.
    struct Tmp(PathBuf);

    impl Tmp {
        fn new() -> Tmp {
            static SEQ: AtomicUsize = AtomicUsize::new(0);
            let p = std::env::temp_dir().join(format!("spot-check-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::SeqCst)));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Tmp(p.canonicalize().unwrap())
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A size `S` ticket `id`, through the strict reader.
    fn ticket(id: &str) -> Ticket {
        let text = format!("{{\"id\":\"{id}\",\"repo_id\":\"r-1\",\"title\":\"A title\",\"group\":\"grp\",\"size\":\"S\",\"objective\":\"An objective\",\"acceptance_criteria\":[\"one\"],\"dependencies\":[],\"risk\":\"normal\",\"owner_role\":\"execution_verification\",\"evidence_links\":[]}}");
        Ticket::parse_bytes(text.as_bytes()).unwrap()
    }

    #[test]
    fn the_replay_vectors_of_the_draw_rule() {
        assert_eq!(draw(&seed(), "sc-14"), 0, "sampled");
        assert_eq!(draw(&seed(), "sc-1"), 2, "the same seed, another id, another draw");
        assert_eq!(seed_hex(&seed()), SEED_HEX_TEXT);
    }

    #[test]
    fn the_rule_samples_179_of_the_ids_t_0_to_t_999() {
        let mut hits: Vec<String> = Vec::new();
        for n in 0..1000 {
            let d = draw(&seed(), &format!("t-{n}"));
            assert!(d < SIDES, "t-{n}: {d}");
            if sampled(d) {
                assert_eq!(d, 0, "t-{n}: a sampled id has draw 0");
                hits.push(format!("t-{n}"));
            }
        }
        assert_eq!(hits.len(), 179, "sampled ids: {hits:?}");
    }

    /// A reader that fails on each read.
    struct Broken;

    impl Read for Broken {
        fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("broken"))
        }
    }

    #[test]
    fn a_short_or_failed_seed_read_is_refused() {
        let mut short: &[u8] = b"0123456789012345678901234567890";
        assert_eq!(short.len(), SEED_BYTES - 1, "31 bytes, then end of file");
        assert!(seed_from(&mut short).is_err(), "31 bytes then end of file");
        assert!(seed_from(&mut Broken).is_err(), "a read error");
        // Twin: 32 bytes give the bytes as read.
        let mut full: &[u8] = b"01234567890123456789012345678901";
        assert_eq!(seed_from(&mut full).unwrap(), *b"01234567890123456789012345678901");
        let mut other: &[u8] = b"91234567890123456789012345678901";
        assert_eq!(seed_from(&mut other).unwrap()[0], b'9', "the bytes as read");
    }

    #[test]
    fn a_seed_text_outside_64_lowercase_hex_is_refused() {
        assert_eq!(seed_from_hex(SEED_HEX_TEXT), Some(seed()));
        assert_eq!(seed_from_hex(&SEED_HEX_TEXT[..63]), None, "63 hex");
        assert_eq!(seed_from_hex(&SEED_HEX_TEXT.to_uppercase()), None, "uppercase");
        assert_eq!(seed_from_hex(&format!("{}0", SEED_HEX_TEXT)), None, "65 hex");
    }

    /// The step order: the look-up comes first, so the seed source is read only for a ticket the log has not drawn.
    #[test]
    fn an_earlier_draw_is_returned_with_no_seed_read_and_a_new_draw_reads_the_seed() {
        let t = Tmp::new();
        let log = t.0.join("events.jsonl");
        let sc1 = ticket("sc-1");
        let unreadable = || Err::<[u8; SEED_BYTES], String>("the OS random source cannot be read".to_string());
        // The source can be read: one read, and the line holds its seed and the stamp flag.
        let reads = Cell::new(0usize);
        let first = draw_once(&t.0, &log, &sc1, Class::Low, Some(7), || {
            reads.set(reads.get() + 1);
            Ok(seed())
        })
        .unwrap();
        let d = draw(&seed(), "sc-1");
        assert_eq!(first, (d, sampled(d), SEED_HEX_TEXT.to_string()));
        assert_eq!(reads.get(), 1, "one read for the new draw");
        let read = events::read_log(&log).unwrap();
        assert_eq!(read.events.len(), 1, "one line for the new draw");
        assert_eq!((read.events[0].ts_ms, read.events[0].field("seed")), (7, Some(&Field::Str(SEED_HEX_TEXT.to_string()))));
        let bytes = std::fs::read(&log).unwrap();
        // The ticket is drawn: the first line comes back, and an unreadable source is not read.
        let again = draw_once(&t.0, &log, &sc1, Class::Low, Some(9), unreadable).unwrap();
        assert_eq!(again, first, "the first draw is printed again");
        assert_eq!(std::fs::read(&log).unwrap(), bytes, "nothing is appended");
        // Twin: a ticket with no draw needs a seed, so the unreadable source refuses the call and no line is written.
        let sc2 = ticket("sc-2");
        let refused = draw_once(&t.0, &log, &sc2, Class::Low, Some(9), unreadable).unwrap_err();
        assert_eq!(refused.0, "the OS random source cannot be read");
        assert_eq!(std::fs::read(&log).unwrap(), bytes, "nothing is appended on a refusal");
        // The same on a log that did not exist: the open created an empty log, with no line in it.
        let fresh = t.0.join("fresh.jsonl");
        let refused = draw_once(&t.0, &fresh, &sc2, Class::Low, Some(9), unreadable).unwrap_err();
        assert_eq!(refused.0, "the OS random source cannot be read");
        assert_eq!(std::fs::read(&fresh).unwrap(), b"", "the empty log the open created");
    }

    #[test]
    fn the_flag_shapes_are_refused() {
        let ok = |extra: &[&str]| -> Option<Args> {
            let mut v: Vec<String> = ["t.json", "--risk", "low", "--log", "/l"].iter().map(|s| s.to_string()).collect();
            v.extend(extra.iter().map(|s| s.to_string()));
            parse_args(&v)
        };
        assert!(ok(&[]).is_some(), "the bare call parses");
        assert!(ok(&["--ts-ms", "7"]).is_some());
        // Each case is refused by the shape of its flags. A log path that is relative or holds `..` is refused by the
        // command, not by the flag parser: the CLI test covers both.
        for extra in [
            vec!["--risk", "medium"],
            vec!["--seed", &"a".repeat(64)],
            vec!["--ts-ms", "-1"],
            vec!["--ts-ms", "x"],
            vec!["--risk", "low"],
            vec!["--ts-ms", "1", "--ts-ms", "2"],
            vec!["--log"],
            vec![""],
        ] {
            assert!(ok(&extra).is_none(), "{extra:?}");
        }
        assert!(parse_args(&["--risk".to_string(), "low".to_string(), "--log".to_string(), "/l".to_string()]).is_none(), "no ticket file");
        assert!(parse_replay_args(&["--log".to_string(), "/l".to_string(), "--ticket".to_string(), "t-1".to_string()]).is_some());
        assert!(parse_replay_args(&["--log".to_string(), "/l".to_string()]).is_none(), "--ticket missing");
    }
}
