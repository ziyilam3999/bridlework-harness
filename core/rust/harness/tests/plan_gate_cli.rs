//! Process-level tests for `harness ticket plan-gate`. The real binary runs as a child against a temp
//! folder of records. A pass or a not-needed run checks the exit code, exact stdout and an empty
//! stderr. A refusal checks the exit code, an empty stdout and an exact stderr line. A usage error
//! checks the exit code, an empty stdout and the exact usage line. The other exit 2 cases check the
//! exit code, an empty stdout and a stderr of one line that starts with `harness: error: ` and holds
//! neither a slash nor the temp folder's path. Two tests run no binary: the test hash and the doc.
//! No test waits on a clock.
#![cfg(unix)]
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::UNIX_EPOCH;
use std::fs;

const BIN: &str = env!("CARGO_BIN_EXE_harness");
const USAGE: &str = "usage: harness ticket plan-gate <ticket-file> --plan-records <absolute-dir>";
const MIB: usize = 1048576;
static SEQ: AtomicUsize = AtomicUsize::new(0);

/// The 16-byte plan of `pg-l` and its SHA-256.
const PLAN: &[u8] = b"# Plan for pg-l\n";
const PLAN_HEX: &str = "bfac5073b1d9671006a0de033191c4f0f47765e06c56a26cf13d4c9ca9467bf6";

struct Tmp(PathBuf);

impl Tmp {
    fn new() -> Tmp {
        let p = std::env::temp_dir().join(format!("plan-gate-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::SeqCst)));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        Tmp(p.canonicalize().unwrap())
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A second SHA-256 (FIPS 180-4), so that a case with another plan does not take the engine's hash on
/// trust. `the_test_hash_matches_two_known_answers` pins it.
fn sha256(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01,
        0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc,
        0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147,
        0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08,
        0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
        0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for block in msg.chunks(64) {
        let mut w = [0u32; 64];
        for (i, c) in block.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v[7] = v[6];
            v[6] = v[5];
            v[5] = v[4];
            v[4] = v[3].wrapping_add(t1);
            v[3] = v[2];
            v[2] = v[1];
            v[1] = v[0];
            v[0] = t1.wrapping_add(t2);
        }
        for i in 0..8 {
            h[i] = h[i].wrapping_add(v[i]);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

#[test]
fn the_test_hash_matches_two_known_answers() {
    assert_eq!(sha256(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    assert_eq!(sha256(PLAN), PLAN_HEX, "the SHA-256 of the 16 plan bytes");
}

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

fn run_raw(args: &[&str]) -> Out {
    let o = Command::new(BIN).args(["ticket", "plan-gate"]).args(args).stdin(Stdio::null()).output().unwrap();
    Out { code: o.status.code().unwrap_or(-1), stdout: String::from_utf8_lossy(&o.stdout).into_owned(), stderr: String::from_utf8_lossy(&o.stderr).into_owned() }
}

fn run(ticket: &Path, records: &Path) -> Out {
    run_raw(&[ticket.to_str().unwrap(), "--plan-records", records.to_str().unwrap()])
}

fn ticket_text(id: &str, size: &str) -> String {
    format!("{{\"id\":\"{id}\",\"repo_id\":\"scratch-1\",\"title\":\"A title\",\"group\":\"grp\",\"size\":\"{size}\",\"objective\":\"An objective\",\"acceptance_criteria\":[\"one\"],\"dependencies\":[],\"risk\":\"normal\",\"owner_role\":\"execution_verification\",\"evidence_links\":[]}}")
}

/// Writes `bytes` to `root/<rel>`, making the folder; returns the path.
fn put(root: &Path, rel: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
    let f = root.join(rel);
    fs::create_dir_all(f.parent().unwrap()).unwrap();
    fs::write(&f, bytes).unwrap();
    f
}

/// Writes a ticket file of its own name (the id may name a path) and returns its path.
fn ticket(t: &Tmp, id: &str, size: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::SeqCst);
    put(&t.0, &format!("ticket-{n}.json"), ticket_text(id, size))
}

fn review_line(hex: &str) -> Vec<u8> {
    format!("verdict=PASS plan_sha256={hex}\n").into_bytes()
}

struct Case {
    t: Tmp,
    ticket: PathBuf,
    rec: PathBuf,
}

/// A size-L ticket of id `id` whose good plan and good review sit under `rec` (the 16-byte plan and its
/// hash). `rec` exists. A test then breaks the one thing it names.
fn l_case(id: &str) -> Case {
    let t = Tmp::new();
    let rec = t.0.join("rec");
    put(&rec, &format!("{id}.plan.md"), PLAN);
    put(&rec, &format!("{id}.plan-review.md"), review_line(PLAN_HEX));
    let ticket = ticket(&t, id, "L");
    Case { t, ticket, rec }
}

/// Runs a case and demands the refusal token: exit 1, nothing on stdout, the one stderr line.
fn refused(name: &str, c: &Case, token: &str) {
    let o = run(&c.ticket, &c.rec);
    assert_eq!(o.code, 1, "{name}: stdout {:?} stderr {:?}", o.stdout, o.stderr);
    assert_eq!(o.stdout, "", "{name}: nothing on stdout");
    assert_eq!(o.stderr, format!("harness: plan-gate refused: {token}\n"), "{name}");
}

fn passed(name: &str, c: &Case, hex: &str) {
    let o = run(&c.ticket, &c.rec);
    assert_eq!((o.code, o.stderr.as_str()), (0, ""), "{name}: stdout {:?}", o.stdout);
    assert_eq!(o.stdout, format!("plan-gate pass size=L plan_sha256={hex}\n"), "{name}");
}

// Mutant: treat M like L, read a record with metadata in place of symlink_metadata, skip the hash
// compare, compare the verdict without case, or drop the id check, and the named test turns red.

/// Size S and M need no plan: nothing is read under --plan-records, so a folder that does not exist
/// passes, and the verb does not create it.
#[test]
fn plan_gate_small_ticket_is_not_needed() {
    let t = Tmp::new();
    let missing = t.0.join("no-such-dir");
    for size in ["S", "M"] {
        let o = run(&ticket(&t, &format!("pg-{size}"), size), &missing);
        assert_eq!((o.code, o.stderr.as_str()), (0, ""), "size {size}: stdout {:?}", o.stdout);
        assert_eq!(o.stdout, format!("plan-gate not-needed size={size}\n"), "size {size}");
    }
    assert!(!missing.exists(), "nothing is created under a missing folder");
    // Planted twin: the same folder for a size-L ticket is refused.
    let big_ticket = ticket(&t, "pg-l", "L");
    let c = Case { t, ticket: big_ticket, rec: missing.clone() };
    refused("size L with the same missing folder", &c, "no-plan-record");
    assert!(!missing.exists());
}

/// The good end: a 16-byte plan and a review that names its SHA-256 pass, with the hash on stdout.
#[test]
fn plan_gate_l_ticket_with_plan_and_review_passes() {
    let c = l_case("pg-l");
    assert_eq!(fs::read(c.rec.join("pg-l.plan.md")).unwrap(), b"# Plan for pg-l\n");
    assert_eq!(fs::read(c.rec.join("pg-l.plan-review.md")).unwrap().len(), "verdict=PASS plan_sha256=\n".len() + 64);
    passed("the good pair", &c, PLAN_HEX);
    // The same inputs give the same bytes twice.
    passed("the good pair again", &c, PLAN_HEX);
}

/// Each refusal token, each as the only fault of its own folder.
#[test]
fn plan_gate_refusal_tokens() {
    // The plan record.
    let c = l_case("pg-l");
    fs::remove_file(c.rec.join("pg-l.plan.md")).unwrap();
    refused("no plan file", &c, "no-plan-record");

    let c = l_case("pg-l");
    let real = put(&c.t.0, "elsewhere/plan.md", PLAN);
    fs::remove_file(c.rec.join("pg-l.plan.md")).unwrap();
    std::os::unix::fs::symlink(&real, c.rec.join("pg-l.plan.md")).unwrap();
    refused("the plan is a symbolic link to a good file", &c, "plan-record-not-regular");
    assert_eq!(fs::read(&real).unwrap(), PLAN, "the file behind the link is left as it was");

    let c = l_case("pg-l");
    put(&c.rec, "pg-l.plan.md", b"");
    refused("a 0-byte plan", &c, "plan-record-empty");

    put(&c.rec, "pg-l.plan.md", vec![b'p'; MIB + 1]);
    refused("a plan of 1048577 bytes", &c, "plan-record-too-big");

    let c = l_case("pg-l");
    fs::remove_file(c.rec.join("pg-l.plan.md")).unwrap();
    fs::create_dir(c.rec.join("pg-l.plan.md")).unwrap();
    refused("the plan is a folder", &c, "plan-record-not-regular");

    // The review record.
    let c = l_case("pg-l");
    fs::remove_file(c.rec.join("pg-l.plan-review.md")).unwrap();
    refused("no review file", &c, "no-plan-review-record");

    let c = l_case("pg-l");
    let real = put(&c.t.0, "elsewhere/review.md", review_line(PLAN_HEX));
    fs::remove_file(c.rec.join("pg-l.plan-review.md")).unwrap();
    std::os::unix::fs::symlink(&real, c.rec.join("pg-l.plan-review.md")).unwrap();
    refused("the review is a symbolic link", &c, "plan-review-record-not-regular");
    assert_eq!(fs::read(&real).unwrap(), review_line(PLAN_HEX), "the file behind the link is left as it was");

    let c = l_case("pg-l");
    put(&c.rec, "pg-l.plan-review.md", vec![b'r'; MIB + 1]);
    refused("a review of 1048577 bytes", &c, "plan-review-record-too-big");

    // The review's first line.
    for (name, line) in [
        ("verdict FAIL", format!("verdict=FAIL plan_sha256={PLAN_HEX}\n")),
        ("verdict in lower case", format!("verdict=pass plan_sha256={PLAN_HEX}\n")),
        ("hex in capitals", format!("verdict=PASS plan_sha256={}\n", PLAN_HEX.to_ascii_uppercase())),
        ("an empty review file", String::new()),
        ("no verdict word", format!("plan_sha256={PLAN_HEX}\n")),
        ("a hex of 63 characters", format!("verdict=PASS plan_sha256={}\n", &PLAN_HEX[..63])),
        ("a space before the verdict", format!(" verdict=PASS plan_sha256={PLAN_HEX}\n")),
    ] {
        let c = l_case("pg-l");
        put(&c.rec, "pg-l.plan-review.md", line);
        refused(name, &c, "review-not-pass");
    }

    // The review is for another plan: the first line is right, then the plan changes by one byte.
    let c = l_case("pg-l");
    put(&c.rec, "pg-l.plan.md", "# Plan for pg-X\n");
    assert_ne!(sha256(b"# Plan for pg-X\n"), PLAN_HEX, "the changed plan has another hash");
    refused("the plan changed after its review", &c, "review-is-for-another-plan");

    // Planted twins: each fault removed, the same folder passes.
    let c = l_case("pg-l");
    fs::remove_file(c.rec.join("pg-l.plan.md")).unwrap();
    put(&c.rec, "pg-l.plan.md", PLAN);
    put(&c.rec, "pg-l.plan-review.md", format!("verdict=pass plan_sha256={PLAN_HEX}\n"));
    refused("lower-case verdict before the twin", &c, "review-not-pass");
    put(&c.rec, "pg-l.plan-review.md", review_line(PLAN_HEX));
    passed("the twin with both faults removed", &c, PLAN_HEX);
}

/// The ends of the size cap and of the first line.
#[test]
fn plan_gate_record_and_review_edges() {
    // A plan of exactly 1048576 bytes with its matching review passes.
    let big: Vec<u8> = (0..MIB).map(|i| b"a b c\n"[i % 6]).collect();
    assert_eq!(big.len(), MIB);
    let c = l_case("pg-l");
    put(&c.rec, "pg-l.plan.md", &big);
    put(&c.rec, "pg-l.plan-review.md", review_line(&sha256(&big)));
    passed("a plan of 1048576 bytes", &c, &sha256(&big));
    // Twin: a plan of one byte passes, so 1048577 is over the cap and not the cap.
    let c = l_case("pg-l");
    put(&c.rec, "pg-l.plan.md", "x");
    put(&c.rec, "pg-l.plan-review.md", review_line(&sha256(b"x")));
    passed("a plan of one byte", &c, &sha256(b"x"));
    // A review of exactly 1048576 bytes passes: the first line and padding.
    let c = l_case("pg-l");
    let mut full = review_line(PLAN_HEX);
    full.resize(MIB, b'#');
    put(&c.rec, "pg-l.plan-review.md", full);
    passed("a review of 1048576 bytes", &c, PLAN_HEX);
    // A plan named by a hard link is a regular file and is accepted.
    let c = l_case("pg-l");
    let real = put(&c.t.0, "elsewhere/hard.md", PLAN);
    fs::remove_file(c.rec.join("pg-l.plan.md")).unwrap();
    fs::hard_link(&real, c.rec.join("pg-l.plan.md")).unwrap();
    passed("the plan is a hard link", &c, PLAN_HEX);
    // A review whose first line is right and that has more lines passes.
    let c = l_case("pg-l");
    put(&c.rec, "pg-l.plan-review.md", [review_line(PLAN_HEX), b"notes below\n".to_vec()].concat());
    passed("a review with more lines", &c, PLAN_HEX);
    // A review that is the one line with no newline passes.
    let c = l_case("pg-l");
    put(&c.rec, "pg-l.plan-review.md", format!("verdict=PASS plan_sha256={PLAN_HEX}"));
    passed("a review of one line and no newline", &c, PLAN_HEX);
    // A review with the right line second (the first line is empty) is not a pass.
    let c = l_case("pg-l");
    put(&c.rec, "pg-l.plan-review.md", [b"\n".to_vec(), review_line(PLAN_HEX)].concat());
    refused("the right line second", &c, "review-not-pass");
    // A review whose first line is right but ends in a carriage return (a CRLF file) is not a pass.
    let c = l_case("pg-l");
    put(&c.rec, "pg-l.plan-review.md", format!("verdict=PASS plan_sha256={PLAN_HEX}\r\n"));
    refused("a CRLF review", &c, "review-not-pass");
    // Twin: a blank second line after a right first line changes nothing.
    let c = l_case("pg-l");
    put(&c.rec, "pg-l.plan-review.md", [review_line(PLAN_HEX), b"\n".to_vec()].concat());
    passed("a right line and a blank second line", &c, PLAN_HEX);
}

/// Exit 2: a usage error prints the usage line. A missing ticket file, a ticket the strict reader
/// refuses, or an id that is not a plain file name, prints `harness: error: ` and a reason on stderr.
/// The reader's reason can hold ticket content; the cases here each give one line without a slash.
/// Nothing on stdout.
#[test]
fn plan_gate_usage_and_ticket_errors() {
    let c = l_case("pg-l");
    let (t, rec) = (c.ticket.to_str().unwrap(), c.rec.to_str().unwrap());
    let usage = |name: &str, args: &[&str]| {
        let o = run_raw(args);
        assert_eq!(o.code, 2, "{name}: stdout {:?} stderr {:?}", o.stdout, o.stderr);
        assert_eq!(o.stdout, "", "{name}: nothing on stdout");
        assert_eq!(o.stderr, format!("{USAGE}\n"), "{name}");
    };
    usage("no --plan-records", &[t]);
    usage("--plan-records twice", &[t, "--plan-records", rec, "--plan-records", rec]);
    usage("a relative --plan-records", &[t, "--plan-records", "rec"]);
    usage("an unknown flag", &[t, "--plan-records", rec, "--base", "x"]);
    usage("an equals form", &[t, &format!("--plan-records={rec}")]);
    usage("a flag with no value", &[t, "--plan-records"]);
    usage("no ticket file", &["--plan-records", rec]);
    usage("two ticket files", &[t, t, "--plan-records", rec]);

    let error = |name: &str, o: Out| {
        assert_eq!(o.code, 2, "{name}: stdout {:?} stderr {:?}", o.stdout, o.stderr);
        assert_eq!(o.stdout, "", "{name}: nothing on stdout");
        assert_eq!(o.stderr.lines().count(), 1, "{name}: one stderr line, got {:?}", o.stderr);
        assert!(o.stderr.starts_with("harness: error: "), "{name}: {:?}", o.stderr);
        assert!(!o.stderr.contains('/') && !o.stderr.contains(&c.t.0.display().to_string()), "{name}: no path in the line: {:?}", o.stderr);
    };
    // A ticket the strict reader refuses, in a folder whose records are good.
    let bad = |text: String| put(&c.t.0, &format!("bad-{}.json", SEQ.fetch_add(1, Ordering::SeqCst)), text);
    for (name, text) in [
        ("not json", "{not json".to_string()),
        ("a size the reader refuses", ticket_text("pg-l", "XL")),
        ("no size key", ticket_text("pg-l", "L").replace("\"size\":\"L\",", "")),
        ("no acceptance criteria", ticket_text("pg-l", "L").replace("[\"one\"]", "[]")),
    ] {
        error(name, run(&bad(text), &c.rec));
    }
    let missing = c.t.0.join("no-such-ticket.json");
    error("a ticket file that is missing", run(&missing, &c.rec));

    // Ids that are not plain file names, each in an otherwise valid L ticket whose records exist under
    // that name where the file system allows.
    let long = "a".repeat(201);
    for (name, id) in [("dot-dot and a slash", "../x"), ("a slash", "a/b"), ("dot-dot", ".."), ("201 bytes", long.as_str()), ("a blank", "pg l"), ("not utf-8 letters", "pg-é")] {
        let f = ticket(&c.t, id, "L");
        put(&c.rec, &format!("{id}.plan.md"), PLAN);
        put(&c.rec, &format!("{id}.plan-review.md"), review_line(PLAN_HEX));
        error(name, run(&f, &c.rec));
    }
    // The records of `../x` sit one folder above `rec` and are the good pair.
    assert_eq!(fs::read(c.t.0.join("x.plan.md")).unwrap(), PLAN);
    assert_eq!(fs::read(c.t.0.join("x.plan-review.md")).unwrap(), review_line(PLAN_HEX));
    assert_eq!(fs::read(c.rec.join("a/b.plan.md")).unwrap(), PLAN);

    // Planted twins: ids that are plain file names, with the same records, pass. 200 bytes is the cap.
    for id in ["a.b_c-9", "A0", &"b".repeat(200)] {
        let f = ticket(&c.t, id, "L");
        put(&c.rec, &format!("{id}.plan.md"), PLAN);
        put(&c.rec, &format!("{id}.plan-review.md"), review_line(PLAN_HEX));
        let o = run(&f, &c.rec);
        assert_eq!((o.code, o.stderr.as_str()), (0, ""), "{id}: stdout {:?}", o.stdout);
        assert_eq!(o.stdout, format!("plan-gate pass size=L plan_sha256={PLAN_HEX}\n"), "{id}");
    }
    // An absolute records dir with a `..` part is a usage error.
    usage("a dot-dot part in --plan-records", &[t, "--plan-records", &format!("{}/../rec", c.rec.display())]);
}

/// One entry of the records folder: its name, kind, size, mtime and bytes.
#[derive(Debug, PartialEq, Eq)]
struct Entry(String, String, u64, u128, Vec<u8>);

/// Every entry under `root`, the root first, in name order.
fn listing(root: &Path) -> Vec<Entry> {
    fn walk(root: &Path, rel: &Path, out: &mut Vec<Entry>) {
        let md = fs::symlink_metadata(root.join(rel)).unwrap();
        let kind = if md.file_type().is_symlink() { "link" } else if md.is_dir() { "dir" } else { "file" };
        let mtime = md.modified().unwrap().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let bytes = if kind == "file" { fs::read(root.join(rel)).unwrap() } else { Vec::new() };
        out.push(Entry(rel.to_string_lossy().into_owned(), kind.to_string(), md.len(), mtime, bytes));
        if kind != "dir" {
            return;
        }
        let mut names: Vec<String> = fs::read_dir(root.join(rel)).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        for n in names {
            walk(root, &rel.join(n), out);
        }
    }
    let mut out = Vec::new();
    walk(root, Path::new(""), &mut out);
    out
}

/// A pass, a not-needed and a refusal leave the records folder byte-identical: the listing (names,
/// kinds, sizes, mtimes and bytes) is the same before and after each run.
#[test]
fn plan_gate_leaves_the_records_folder_as_it_was() {
    let c = l_case("pg-l");
    let real = put(&c.t.0, "elsewhere/plan.md", PLAN);
    std::os::unix::fs::symlink(&real, c.rec.join("notes.plan.md")).unwrap();
    put(&c.rec, "deep/other.txt", "other");
    put(&c.rec, "deep/a.txt", "a");
    let before = listing(&c.rec);
    let want = ["", "deep", "deep/a.txt", "deep/other.txt", "notes.plan.md", "pg-l.plan-review.md", "pg-l.plan.md"];
    assert_eq!(before.iter().map(|e| e.0.as_str()).collect::<Vec<&str>>(), want, "the listing sees every entry");
    assert_eq!(before.iter().map(|e| e.1.as_str()).collect::<Vec<&str>>(), ["dir", "dir", "file", "file", "link", "file", "file"],
        "the root and the folder are dirs, the link is a link"
    );

    passed("a pass", &c, PLAN_HEX);
    assert_eq!(listing(&c.rec), before, "a pass writes nothing");

    let small = run(&ticket(&c.t, "pg-s", "S"), &c.rec);
    assert_eq!((small.code, small.stderr.as_str(), small.stdout.as_str()), (0, "", "plan-gate not-needed size=S\n"));
    assert_eq!(listing(&c.rec), before, "a not-needed run writes nothing");

    put(&c.rec, "pg-l.plan-review.md", format!("verdict=FAIL plan_sha256={PLAN_HEX}\n"));
    let before = listing(&c.rec);
    refused("a refusal", &c, "review-not-pass");
    assert_eq!(listing(&c.rec), before, "a refusal writes nothing");

    fs::remove_file(c.rec.join("pg-l.plan.md")).unwrap();
    let before = listing(&c.rec);
    refused("a refusal for a missing record", &c, "no-plan-record");
    assert_eq!(listing(&c.rec), before, "a missing record is not created");
}

/// `docs/plan-gate.md` holds the contract: the usage line byte-equal, the record names, the review
/// first line, every refusal token, the output lines, the exit codes and a Not covered section. The
/// verb is wired: `cli.rs` names it at least twice (the ticket usage line and the not-unix fail text).
#[test]
fn plan_gate_doc_holds_the_contract() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let doc = fs::read_to_string(root.join("docs/plan-gate.md")).expect("the doc is committed");
    assert!(doc.lines().any(|l| l == USAGE), "the doc holds the usage line byte-equal");
    for needle in [
        "<id>.plan.md",
        "<id>.plan-review.md",
        "verdict=PASS plan_sha256=<64 lowercase hex>",
        "1048576",
        "no-plan-record",
        "plan-record-not-regular",
        "plan-record-empty",
        "plan-record-too-big",
        "no-plan-review-record",
        "plan-review-record-not-regular",
        "plan-review-record-too-big",
        "review-not-pass",
        "review-is-for-another-plan",
        "harness: plan-gate refused: <token>",
        "plan-gate not-needed size=<S|M>",
        "plan-gate pass size=L plan_sha256=<hex>",
        "- `0`:",
        "- `1`:",
        "- `2`:",
        "symlink_metadata",
        "hard link",
        "Not covered",
    ] {
        assert!(doc.contains(needle), "the doc names {needle}");
    }
    assert!(doc.contains("## Not covered"), "the doc has a Not covered section");
    let cli = fs::read_to_string(root.join("core/rust/harness/src/cli.rs")).expect("cli.rs is committed");
    let named = cli.lines().filter(|l| l.contains("ticket plan-gate")).count();
    assert!(named >= 2, "cli.rs names the verb on {named} lines");
}
