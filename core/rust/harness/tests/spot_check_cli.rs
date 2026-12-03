//! Process-level tests for `harness review spot-check` and `harness review spot-check-replay`. The real
//! binary runs as a child on scratch tickets and logs in a temp folder. The replay vectors are hand-written
//! logs; the draw tests take the seed from the printed line, check it against the appended event and replay
//! it. The docs test reads `docs/spot-check.md` from the repo.
#![cfg(unix)]
use harness::events::{read_log, Field, Kind, Record};
use harness::spot_check::{REPLAY_USAGE, USAGE};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_harness");
/// The replay seed: the bytes 0x00 to 0x1f.
const SEED: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
/// A second seed, so a two-event log holds two different seeds.
const SEED_2: &str = "ff0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
const TS: u64 = 1731000000123;
static SEQ: AtomicUsize = AtomicUsize::new(0);

struct Tmp(PathBuf);

impl Tmp {
    fn new() -> Tmp {
        let p = std::env::temp_dir().join(format!("spotck-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::SeqCst)));
        let _ = fs::remove_dir_all(&p);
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

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

fn out_of(o: Output) -> Out {
    Out { code: o.status.code().unwrap_or(-1), stdout: String::from_utf8_lossy(&o.stdout).into_owned(), stderr: String::from_utf8_lossy(&o.stderr).into_owned() }
}

/// The child with no run identity inherited and no stdin; `cwd` is the folder it runs in.
fn run_in(cwd: Option<&Path>, args: &[&str]) -> Out {
    let mut c = Command::new(BIN);
    c.args(args).stdin(Stdio::null());
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    for k in ["HARNESS_RUN_ID", "HARNESS_ROLE", "HARNESS_MODEL"] {
        c.env_remove(k);
    }
    out_of(c.output().unwrap())
}

/// A valid ticket `id` of `size`, written into the temp folder; returns its path.
fn ticket(t: &Tmp, id: &str, size: &str) -> PathBuf {
    let f = t.0.join(format!("{id}.json"));
    fs::write(&f, ticket_text(id, size)).unwrap();
    f
}

fn ticket_text(id: &str, size: &str) -> String {
    format!("{{\"id\":\"{id}\",\"repo_id\":\"r-1\",\"title\":\"A title\",\"group\":\"grp\",\"size\":\"{size}\",\"objective\":\"An objective\",\"acceptance_criteria\":[\"one\"],\"dependencies\":[],\"risk\":\"normal\",\"owner_role\":\"execution_verification\",\"evidence_links\":[]}}")
}

/// One hand-written `spot_check_draw` line (no newline).
fn line(id: &str, size: &str, seed: &str, draw: u64, sampled: &str) -> String {
    format!("{{\"v\":2,\"kind\":\"spot_check_draw\",\"ts_ms\":{TS},\"ticket\":\"{id}\",\"repo\":\"r-1\",\"size\":\"{size}\",\"risk\":\"low\",\"seed\":\"{seed}\",\"draw\":{draw},\"sampled\":\"{sampled}\"}}")
}

fn log_of(lines: &[String]) -> String {
    let mut s = String::new();
    for l in lines {
        s.push_str(l);
        s.push('\n');
    }
    s
}

/// `harness review spot-check <ticket> --risk <risk> --log <log> [--ts-ms n]`.
fn draw_cmd(ticket: &Path, risk: &str, log: &Path, ts_ms: Option<u64>) -> Out {
    let (l, f) = (log.to_str().unwrap(), ticket.to_str().unwrap());
    match ts_ms {
        Some(n) => run_in(None, &["review", "spot-check", f, "--risk", risk, "--log", l, "--ts-ms", &n.to_string()]),
        None => run_in(None, &["review", "spot-check", f, "--risk", risk, "--log", l]),
    }
}

/// `harness review spot-check-replay --log <log> --ticket <id>`.
fn replay_cmd(log: &Path, id: &str) -> Out {
    run_in(None, &["review", "spot-check-replay", "--log", log.to_str().unwrap(), "--ticket", id])
}

fn ok_line(id: &str, draw: u64, sampled: &str) -> String {
    format!("spot-check-replay ok ticket={id} draw={draw} sampled={sampled}\n")
}

/// The printed draw line, or None when it is not `spot-check sampled=<yes|no> draw=<0-4> seed=<64 lower hex>`.
fn draw_line(stdout: &str) -> Option<(bool, u64, String)> {
    let p: Vec<&str> = stdout.strip_suffix('\n')?.split(' ').collect();
    if p.len() != 4 || p[0] != "spot-check" {
        return None;
    }
    let sampled = match p[1] {
        "sampled=yes" => true,
        "sampled=no" => false,
        _ => return None,
    };
    let d = p[2].strip_prefix("draw=")?;
    if !("0".."5").contains(&d) {
        return None;
    }
    let seed = p[3].strip_prefix("seed=")?;
    if seed.len() != 64 || !seed.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return None;
    }
    Some((sampled, d.parse().ok()?, seed.to_string()))
}

fn str_field(rec: &Record, key: &str) -> String {
    match rec.field(key) {
        Some(Field::Str(s)) => s.clone(),
        _ => panic!("{} has no string {key}", rec.kind.as_str()),
    }
}

/// The one event of a log that holds exactly one `spot_check_draw` record.
fn one_event(log: &Path) -> Record {
    let read = read_log(log).unwrap();
    assert!(read.is_clean(), "{:?}", read);
    assert_eq!(read.events.len(), 1, "one line");
    assert_eq!(read.events[0].kind, Kind::SpotCheckDraw);
    read.events[0].clone()
}

/// The event equals the printed line: same ticket, seed, draw and sampled (sampled is yes exactly when draw is 0).
fn event_matches(rec: &Record, id: &str, size: &str, printed: &(bool, u64, String)) {
    assert_eq!(str_field(rec, "ticket"), id);
    assert_eq!(str_field(rec, "repo"), "r-1");
    assert_eq!(str_field(rec, "size"), size);
    assert_eq!(str_field(rec, "risk"), "low");
    assert_eq!(str_field(rec, "seed"), printed.2);
    assert_eq!(rec.field("draw"), Some(&Field::Num(printed.1)));
    assert_eq!(str_field(rec, "sampled"), if printed.0 { "yes" } else { "no" });
    assert_eq!(printed.0, printed.1 == 0, "sampled is yes exactly when draw is 0");
}

// A mutant that hashes the id before the seed, samples at another draw, redraws on each call, draws for
// size L, takes a relative --log, logs a seed other than the one drawn from or checks for an earlier draw
// outside the lock turns the named test red. One that reads the seed before the look-up turns the unit test
// an_earlier_draw_is_returned_with_no_seed_read_and_a_new_draw_reads_the_seed red.

// ---------------------------------------------------------------- criterion 1: the replay vectors

#[test]
fn replay_vectors_ok_mismatch_none_and_the_first_of_two() {
    let t = Tmp::new();
    let cases: [(&str, &str, u64, &str, i32, String); 5] = [
        ("sc-14", "S", 0, "yes", 0, ok_line("sc-14", 0, "yes")),
        ("sc-1", "M", 2, "no", 0, ok_line("sc-1", 2, "no")),
        ("sc-14", "S", 3, "yes", 1, "spot-check-replay mismatch ticket=sc-14 logged=3/yes replayed=0/yes\n".to_string()),
        ("sc-14", "S", 7, "no", 1, "spot-check-replay mismatch ticket=sc-14 logged=7/no replayed=0/yes\n".to_string()),
        ("sc-1", "M", 2, "yes", 1, "spot-check-replay mismatch ticket=sc-1 logged=2/yes replayed=2/no\n".to_string()),
    ];
    for (id, size, draw, sampled, code, want) in cases {
        let log = t.0.join(format!("vector-{id}-{draw}-{sampled}.jsonl"));
        let body = log_of(&[line(id, size, SEED, draw, sampled)]);
        fs::write(&log, &body).unwrap();
        let o = replay_cmd(&log, id);
        assert_eq!((o.code, o.stderr.as_str(), o.stdout.as_str()), (code, "", want.as_str()), "{id} draw {draw} {sampled}");
        assert_eq!(fs::read_to_string(&log).unwrap(), body, "replay writes nothing");
    }
    // A log with no event for the ticket.
    let log = t.0.join("none.jsonl");
    let body = log_of(&[line("sc-14", "S", SEED, 0, "yes")]);
    fs::write(&log, &body).unwrap();
    let o = replay_cmd(&log, "sc-9");
    assert_eq!((o.code, o.stderr.as_str(), o.stdout.as_str()), (1, "", "spot-check-replay none ticket=sc-9\n"));
    assert_eq!(fs::read_to_string(&log).unwrap(), body);
    // Two events for one ticket: the first one is replayed.
    let log = t.0.join("two.jsonl");
    let body = log_of(&[line("sc-1", "M", SEED, 2, "no"), line("sc-1", "M", SEED_2, 0, "yes")]);
    fs::write(&log, &body).unwrap();
    let o = replay_cmd(&log, "sc-1");
    assert_eq!((o.code, o.stderr.as_str(), o.stdout.as_str()), (0, "", ok_line("sc-1", 2, "no").as_str()));
}

// ---------------------------------------------------------------- criterion 3: twenty tickets on one fresh log

#[test]
fn twenty_tickets_draw_once_replay_clean_and_log_pairwise_distinct_seeds() {
    let t = Tmp::new();
    let log = t.log();
    let mut seeds: BTreeSet<String> = BTreeSet::new();
    for n in 1..=20 {
        let id = format!("sc-{n}");
        let f = ticket(&t, &id, "S");
        // The stamp flag is given on the even tickets and left to the wall clock on the odd ones.
        let ts_ms = if n % 2 == 0 { Some(1000 + n as u64) } else { None };
        let o = draw_cmd(&f, "low", &log, ts_ms);
        assert_eq!((o.code, o.stderr.as_str()), (0, ""), "{id}: stderr: {}", o.stderr);
        let printed = draw_line(&o.stdout).unwrap_or_else(|| panic!("{id}: the printed line has the wrong shape: {:?}", o.stdout));
        let rec = one_event_or_n(&log, n);
        event_matches(&rec, &id, "S", &printed);
        if let Some(want) = ts_ms {
            assert_eq!(rec.ts_ms, want, "{id}: --ts-ms is the stamp");
        }
        let r = replay_cmd(&log, &id);
        let want = format!("spot-check-replay ok ticket={id} draw={} sampled={}\n", printed.1, if printed.0 { "yes" } else { "no" });
        assert_eq!((r.code, r.stderr.as_str(), r.stdout.as_str()), (0, "", want.as_str()), "{id}: the draw replays from its logged seed");
        seeds.insert(printed.2);
    }
    assert_eq!(seeds.len(), 20, "twenty tickets, twenty different seeds");
    // The log the verb wrote is a clean event log for the reader of the binary.
    let v = run_in(None, &["events", "verify", "--log", log.to_str().unwrap()]);
    assert_eq!((v.code, v.stdout.as_str(), v.stderr.as_str()), (0, "", ""), "events verify");
}

/// The `n`-th record of a log that holds exactly `n` `spot_check_draw` records.
fn one_event_or_n(log: &Path, n: usize) -> Record {
    let read = read_log(log).unwrap();
    assert!(read.is_clean(), "{:?}", read);
    assert_eq!(read.events.len(), n, "one line per ticket drawn so far");
    assert!(read.events.iter().all(|e| e.kind == Kind::SpotCheckDraw));
    read.events[n - 1].clone()
}

// ---------------------------------------------------------------- criterion 4: one draw per ticket per log

#[test]
fn a_second_call_prints_the_first_line_and_appends_nothing() {
    let t = Tmp::new();
    let f = ticket(&t, "sc-1", "S");
    let a = draw_cmd(&f, "low", &t.log(), Some(TS));
    assert_eq!((a.code, a.stderr.as_str()), (0, ""));
    let bytes = fs::read(t.log()).unwrap();
    let b = draw_cmd(&f, "low", &t.log(), Some(TS + 5));
    assert_eq!((b.code, b.stderr.as_str(), b.stdout.as_str()), (0, "", a.stdout.as_str()), "the first draw is printed again");
    assert_eq!(fs::read(t.log()).unwrap(), bytes, "the log is byte-identical");
    // On the two-event log of the replay vectors, the first event is printed and nothing is appended.
    let log = t.0.join("two.jsonl");
    let body = log_of(&[line("sc-1", "M", SEED, 2, "no"), line("sc-1", "M", SEED_2, 0, "yes")]);
    fs::write(&log, &body).unwrap();
    let m = ticket(&t, "sc-1", "M");
    let o = draw_cmd(&m, "low", &log, None);
    assert_eq!((o.code, o.stderr.as_str(), o.stdout.as_str()), (0, "", format!("spot-check sampled=no draw=2 seed={SEED}\n").as_str()));
    assert_eq!(fs::read_to_string(&log).unwrap(), body, "nothing appended");
}

// ---------------------------------------------------------------- criterion 4b: eight processes at once

#[test]
fn eight_processes_at_once_leave_one_event_and_print_one_line() {
    let t = Tmp::new();
    let f = ticket(&t, "sc-1", "S");
    let (log, gate) = (t.log(), t.0.join("go"));
    // Each child waits for the gate file, so the eight draws start together.
    let script = "while [ ! -e \"$1\" ]; do :; done; shift; exec \"$@\"";
    let mut children = Vec::new();
    for _ in 0..8 {
        let mut c = Command::new("sh");
        c.args(["-c", script, "gate", gate.to_str().unwrap(), BIN, "review", "spot-check", f.to_str().unwrap(), "--risk", "low", "--log", log.to_str().unwrap()])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for k in ["HARNESS_RUN_ID", "HARNESS_ROLE", "HARNESS_MODEL"] {
            c.env_remove(k);
        }
        // A child that did not start must not leave the others waiting on a gate that never opens.
        children.push(c.spawn().inspect_err(|_| drop(fs::write(&gate, b"go"))).unwrap());
    }
    fs::write(&gate, b"go").unwrap();
    let mut outs: Vec<Out> = children.into_iter().map(|ch| out_of(ch.wait_with_output().unwrap())).collect();
    for o in &outs {
        assert_eq!((o.code, o.stderr.as_str()), (0, ""), "stderr: {}", o.stderr);
    }
    let first = outs.remove(0);
    let printed = draw_line(&first.stdout).unwrap_or_else(|| panic!("the printed line has the wrong shape: {:?}", first.stdout));
    for o in &outs {
        assert_eq!(o.stdout, first.stdout, "all eight print the same line");
    }
    event_matches(&one_event(&log), "sc-1", "S", &printed);
}

// ---------------------------------------------------------------- criterion 5: not eligible

#[test]
fn a_large_or_high_risk_ticket_is_not_eligible_and_no_log_is_created() {
    let t = Tmp::new();
    for (id, size, risk) in [("sc-l", "L", "low"), ("sc-h", "S", "high"), ("sc-m", "M", "high")] {
        let f = ticket(&t, id, size);
        let log = t.0.join(format!("{id}.jsonl"));
        let o = draw_cmd(&f, risk, &log, None);
        assert_eq!((o.code, o.stdout.as_str(), o.stderr.as_str()), (0, format!("spot-check not-eligible size={size} risk={risk}\n").as_str(), ""));
        assert!(!log.exists(), "{id}: the log is not created");
    }
    // An existing log is left as it was, and its ticket has no draw afterwards.
    let log = t.log();
    let body = log_of(&[line("sc-1", "S", SEED, 0, "yes")]);
    fs::write(&log, &body).unwrap();
    let f = ticket(&t, "sc-l", "L");
    let o = draw_cmd(&f, "low", &log, None);
    assert_eq!((o.code, o.stdout.as_str()), (0, "spot-check not-eligible size=L risk=low\n"));
    assert_eq!(fs::read_to_string(&log).unwrap(), body);
    let r = replay_cmd(&log, "sc-l");
    assert_eq!((r.code, r.stdout.as_str()), (1, "spot-check-replay none ticket=sc-l\n"));
}

// ---------------------------------------------------------------- criterion 6: the refusals

/// One refusal: exit 2, an empty stdout, one stderr line that names no folder, and the log as it was.
fn refused(o: Out, t: &Tmp) {
    assert_eq!(o.code, 2, "stdout: {:?} stderr: {:?}", o.stdout, o.stderr);
    assert!(o.stdout.is_empty(), "stdout: {:?}", o.stdout);
    assert!(o.stderr.starts_with("usage: harness review ") || o.stderr.starts_with("harness: error: "), "stderr: {:?}", o.stderr);
    assert!(o.stderr.ends_with('\n') && o.stderr.lines().count() == 1, "one stderr line: {:?}", o.stderr);
    assert!(!o.stderr.contains(t.0.to_str().unwrap()), "no folder is printed: {:?}", o.stderr);
}

#[test]
fn usage_errors_print_the_usage_line_and_touch_no_log() {
    let t = Tmp::new();
    fs::create_dir(t.0.join("sub")).unwrap();
    let f = ticket(&t, "sc-1", "S");
    let fp = f.to_str().unwrap();
    let seed_arg = "a".repeat(64);
    let abs_log = t.log();
    let (rel, abs) = ("sub/events.jsonl", abs_log.to_str().unwrap());
    // An absolute path with a `..` part. It names the same file as `abs`.
    let dots = t.0.join("sub").join("..").join("events.jsonl");
    let dots = dots.to_str().unwrap();
    // Each case holds one usage error. A case whose named cause is not the log path takes an absolute one.
    let bad: [(&str, i32, &[&str]); 11] = [
        ("no args", 1, &[]),
        ("a flag with no value", 1, &["t.json", "--risk", "low", "--log"]),
        ("no ticket file", 1, &["--risk", "low", "--log", "/l"]),
        ("a risk that is not low or high", 1, &[fp, "--risk", "medium", "--log", abs]),
        ("a relative log", 1, &[fp, "--risk", "low", "--log", rel]),
        ("a log with a `..` part", 1, &[fp, "--risk", "low", "--log", dots]),
        ("a flag twice", 1, &[fp, "--risk", "low", "--risk", "high", "--log", abs]),
        ("an unknown seed flag", 1, &[fp, "--risk", "low", "--log", abs, "--seed", &seed_arg]),
        ("a bad stamp", 1, &[fp, "--risk", "low", "--log", abs, "--ts-ms", "-1"]),
        ("replay without --ticket", 2, &["--log", abs]),
        ("replay with a log with a `..` part", 2, &["--log", dots, "--ticket", "sc-1"]),
    ];
    for (name, verb, args) in bad {
        let mut a = vec!["review", if verb == 1 { "spot-check" } else { "spot-check-replay" }];
        a.extend_from_slice(args);
        let o = run_in(Some(&t.0), &a);
        assert_eq!((o.code, o.stdout.as_str()), (2, ""), "{name}");
        assert_eq!(o.stderr, format!("{}\n", if verb == 1 { USAGE } else { REPLAY_USAGE }), "{name}: the usage line");
        assert!(!t.0.join("sub/events.jsonl").exists(), "{name}: no log is created");
        assert!(!t.log().exists(), "{name}: no log is created");
    }
    // A replay with a relative log is a usage error too.
    let o = run_in(Some(&t.0), &["review", "spot-check-replay", "--log", rel, "--ticket", "sc-1"]);
    assert_eq!((o.code, o.stdout.as_str(), o.stderr.as_str()), (2, "", format!("{REPLAY_USAGE}\n").as_str()));
    assert!(!t.0.join("sub/events.jsonl").exists());
    // Twins: the same calls with the shapes fixed run (a relative ticket file is fine).
    let o = run_in(Some(&t.0), &["review", "spot-check", "sc-1.json", "--risk", "low", "--log", t.log().to_str().unwrap()]);
    assert_eq!((o.code, o.stderr.as_str()), (0, ""), "{}", o.stderr);
}

#[test]
fn a_bad_ticket_is_refused_before_the_log_is_touched() {
    let t = Tmp::new();
    let log = t.log();
    // A ticket id with a capital letter is not an event token.
    let cap = ticket(&t, "SC-1", "S");
    refused(draw_cmd(&cap, "low", &log, None), &t);
    // A ticket file that is missing or is not a ticket.
    let missing = t.0.join("missing.json");
    refused(draw_cmd(&missing, "low", &log, None), &t);
    let junk = t.0.join("junk.json");
    fs::write(&junk, "{\"id\":\"sc-1\"}").unwrap();
    refused(draw_cmd(&junk, "low", &log, None), &t);
    // Replay: a ticket id that is not an event token, and a log that does not exist.
    let o = run_in(None, &["review", "spot-check-replay", "--log", log.to_str().unwrap(), "--ticket", "SC-1"]);
    assert_eq!((o.code, o.stdout.as_str()), (2, ""));
    assert!(o.stderr == "harness: error: the ticket id is not an event token\n", "{}", o.stderr);
    let o = replay_cmd(&log, "sc-1");
    assert_eq!((o.code, o.stdout.as_str()), (2, ""), "a missing log is not an empty one: {}", o.stderr);
    assert!(!log.exists(), "nothing is created");
}

#[test]
fn a_torn_corrupt_symlink_or_malformed_log_is_refused_and_left_as_it_was() {
    let t = Tmp::new();
    let f = ticket(&t, "sc-5", "S");
    // A good line of the replay vector ticket: the twin at the end replays it.
    let good = line("sc-14", "S", SEED, 0, "yes");
    let good64 = "a".repeat(64);
    let mut cases: Vec<(&str, String)> = vec![
        ("a torn tail", good.clone()),
        ("a corrupt line", "{not json}\n".to_string()),
        ("an unknown kind", line("sc-5", "S", SEED, 0, "yes").replace("spot_check_draw", "spot_check")),
        ("a 63 hex seed", line("sc-5", "S", &good64[..63], 0, "yes")),
        ("an uppercase seed", line("sc-5", "S", &SEED.to_uppercase(), 0, "yes")),
        ("a size L event", line("sc-5", "L", SEED, 0, "yes")),
    ];
    for (name, body) in cases.drain(..) {
        let log = t.0.join("refused.jsonl");
        fs::write(&log, &body).unwrap();
        refused(draw_cmd(&f, "low", &log, None), &t);
        assert_eq!(fs::read_to_string(&log).unwrap(), body, "{name}: the draw leaves the log as it was");
        refused(replay_cmd(&log, "sc-5"), &t);
        assert_eq!(fs::read_to_string(&log).unwrap(), body, "{name}: the replay leaves the log as it was");
    }
    // A symbolic link on the log's name: refused by both verbs, the file behind it untouched.
    let real = t.0.join("real.jsonl");
    let real_body = log_of(&[good]);
    fs::write(&real, &real_body).unwrap();
    let link = t.0.join("link.jsonl");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    refused(draw_cmd(&f, "low", &link, None), &t);
    refused(replay_cmd(&link, "sc-5"), &t);
    assert_eq!(fs::read_to_string(&real).unwrap(), real_body, "nothing is written through the link");
    // Twins: the same log under its own name replays, and a new ticket is drawn onto it.
    let o = replay_cmd(&real, "sc-14");
    assert_eq!((o.code, o.stdout.as_str()), (0, ok_line("sc-14", 0, "yes").as_str()));
    let f6 = ticket(&t, "sc-6", "S");
    let o = draw_cmd(&f6, "low", &real, Some(TS));
    assert_eq!((o.code, o.stderr.as_str()), (0, ""));
    assert!(draw_line(&o.stdout).is_some());
    assert_eq!(read_log(&real).unwrap().events.len(), 2);
}

// ---------------------------------------------------------------- criteria 7 and 8: the docs and the usage lines

fn docs() -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../docs/spot-check.md");
    fs::read_to_string(&path).unwrap_or_else(|_| panic!("{DOCS_PAGE} cannot be read"))
}

const DOCS_PAGE: &str = "docs/spot-check.md";

#[test]
fn the_docs_hold_the_usage_lines_the_output_shapes_and_a_valid_event() {
    let doc = docs();
    let whole = |l: &str| doc.lines().any(|d| d == l);
    // The usage lines are byte-equal to what each verb prints on a usage error of its own.
    let bare: [(&str, &[&str], &str); 4] = [
        ("spot-check, no args", &["review", "spot-check"], USAGE),
        ("spot-check, a bad risk", &["review", "spot-check", "t.json", "--risk", "medium", "--log", "/l"], USAGE),
        ("spot-check-replay, no args", &["review", "spot-check-replay"], REPLAY_USAGE),
        ("spot-check-replay, a relative log", &["review", "spot-check-replay", "--log", "l", "--ticket", "t-1"], REPLAY_USAGE),
    ];
    for (name, args, usage) in bare {
        let o = run_in(None, args);
        assert_eq!((o.code, o.stdout.as_str(), o.stderr.as_str()), (2, "", format!("{usage}\n").as_str()), "{name}");
        assert!(whole(usage), "{name}: the docs hold the usage line as one line");
    }
    assert!(doc.contains("harness review spot-check") && doc.contains("harness review spot-check-replay"), "the docs name both verbs");
    // The top usage line of the binary names both verbs, in the form the docs quote.
    let top = run_in(None, &["zz"]);
    assert_eq!((top.code, top.stdout.as_str()), (2, ""));
    let want = "review spot-check|spot-check-replay ...";
    assert!(top.stderr.contains(want), "the top usage line names the two verbs: {}", top.stderr);
    assert!(doc.contains(&format!("`{want}`")), "the docs quote the top usage line's form");
    // The output shapes, the rule and the section that names the open risk.
    for snippet in [
        "spot-check sampled=<yes|no> draw=<n> seed=<64 hex>",
        "spot-check not-eligible size=<s> risk=<r>",
        "spot-check-replay ok ticket=<id> draw=<n> sampled=<yes|no>",
        "spot-check-replay mismatch ticket=<id> logged=<n>/<yes|no> replayed=<m>/<yes|no>",
        "spot-check-replay none ticket=<id>",
        "mod 5",
        "/dev/urandom",
        "## Order of steps",
        "no seed is read",
        "## Not covered",
        "fresh `--log`",
    ] {
        assert!(doc.contains(snippet), "the docs hold {snippet:?}");
    }
    assert!(doc.contains("## Exit codes"), "the docs list the exit codes");
    for code in ["- `0`:", "- `1`:", "- `2`:"] {
        assert!(doc.contains(code), "the docs list exit code {code}");
    }
    // The documented event is a valid `spot_check_draw` line with the kind's declared keys, and the documented
    // replay of it is the binary's own output.
    let event = doc.lines().find(|l| l.starts_with("{\"v\":2,\"kind\":\"spot_check_draw\"")).expect("the docs hold an event line");
    let rec = Record::decode(event).unwrap_or_else(|e| panic!("the documented event is refused: {e}"));
    assert_eq!(rec.kind, Kind::SpotCheckDraw);
    assert_eq!(rec.field("seed"), Some(&Field::Str(SEED.to_string())), "the documented event uses the replay seed");
    let t = Tmp::new();
    let log = t.0.join("docs.jsonl");
    fs::write(&log, format!("{event}\n")).unwrap();
    let id = str_field(&rec, "ticket");
    let d = match rec.field("draw") {
        Some(Field::Num(n)) => *n,
        _ => panic!("the documented event has no draw"),
    };
    let o = replay_cmd(&log, &id);
    let want = ok_line(&id, d, if d == 0 { "yes" } else { "no" });
    assert_eq!((o.code, o.stdout.as_str()), (0, want.as_str()));
    assert!(doc.contains(want.trim()), "the docs show the replay line the binary prints");
}
