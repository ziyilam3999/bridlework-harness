//! Process-level tests for `harness ticket ac-lock`. The real binary runs as a child against a temp
//! folder of ticket files, locks and pcp records. A pass checks the exit code, exact stdout and an empty
//! stderr. A refusal checks the exit code, an empty stdout and an exact stderr line. A usage error checks
//! the exit code, an empty stdout and the exact usage line. The other exit 2 cases check the exit code, an
//! empty stdout and a stderr of one line that starts with `harness: error: `; round 5 writes each setup
//! line of the module out exactly. Except the arms with stderr closed or broken: there a refusal, a usage
//! error and a setup error check only the exit code and an empty stdout. Four tests run no binary: the
//! test hash, the two on the doc and the one on the source of the module (round 6). A ticket built with
//! `ticket_text` is shaped like a bw-written ticket; the arms that plant a ticket file of another shape
//! name it.
//! No test waits on a clock for its answer: the deadline in `finish` only turns a hang into a failure.
//! The arms that need a user that file modes stop are skipped by name under root.
#![cfg(unix)]
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, UNIX_EPOCH};

const BIN: &str = env!("CARGO_BIN_EXE_harness");
const USAGE: &str = "usage: harness ticket ac-lock <ticket-file> (--write <absolute-file> | --check <absolute-file> [--pcp <absolute-file>])";
const PREFIX: &str = "harness: ac-lock refused: ";
const TICKET_USAGE_END: &str = " | ticket ac-lock <ticket-file> (--write <absolute-file> | --check <absolute-file> [--pcp <absolute-file>])";
/// The pinned hashes (criterion 2), each read here from the `--write` stdout of its own fixture.
const H_ONE_TWO: &str = "fb7b3c8d6325dfd77140909eb2ef32c2448ea7f6dfe7cee12fafba1f7a3f5e30";
const H_TWO_ONE: &str = "012138bd7bb1b664827e7b2b06f48332522dda590be6b7465c01faac2cb18195";
const H_NFC: &str = "71b9a87ccbee1dff93e7d87b6166b577908f6a9b3b5164f7d6b7cdefcdfe01c6";
const H_NFD: &str = "9ed63172c2b35a02f340ba438a6a1f27ebb3f196d4f3e7a561067e69d0d5e75e";
const H_ONE_ONE: &str = "f374370805c5c68839f84acd0176a470029ac1dfa4c322dec34c9af3ce9f9799";
const H_ONE: &str = "2995725ba3850f8bae3604df372f1442138a04c57c8c7b31675cacf1b1ee699e";
const H_CRLF: &str = "3bc93c7ad1087579b5d0330532cd63b2fd7932a2e6d44877ae50642e4e11d274";
const H_LF: &str = "15b4953576b15097f8aa76543ba28a6de87bf818764bc78889b2e28d45f61817";
const H_ONE_TWO_THREE: &str = "eb3a523076756157354549a0cac895ec96588619971b2d60c1bd04b208a787d5";
const H_ONE_TWO_SPACE: &str = "a3224430bdc7e7072aa7f9dfde205c0297544e509cc8ff1cd8b24de546bfc897";
static SEQ: AtomicUsize = AtomicUsize::new(0);

fn seq() -> usize {
    SEQ.fetch_add(1, Ordering::SeqCst)
}

/// A second SHA-256 (FIPS 180-4), so that no case takes the engine's hash on trust.
/// `the_test_hash_matches_two_known_answers` pins it.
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

struct Tmp(PathBuf);

impl Tmp {
    fn new() -> Tmp {
        let p = std::env::temp_dir().join(format!("ac-lock-{}-{}", std::process::id(), seq()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        let t = Tmp(p.canonicalize().unwrap());
        fs::create_dir_all(t.0.join("logs")).unwrap();
        t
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

/// The command of one run of `harness ticket ac-lock <args>`, before its standard streams are set.
fn command(args: &[&str]) -> Command {
    let mut c = Command::new(BIN);
    c.args(["ticket", "ac-lock"]).args(args).stdin(Stdio::null());
    c
}

/// Runs `harness ticket ac-lock <args>`, with stdout and stderr as pipes to the test.
fn run_raw(args: &[&str]) -> Out {
    let child = command(args).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    finish(child, &format!("{args:?}"))
}

/// Waits for a child of the verb and reads the streams that are pipes to the test; a stream that is
/// closed or broken is no pipe, so its text is empty. The child is polled against a deadline and killed
/// there: a mutant that waited on a lock or pcp file would block for ever, and the test must fail, not
/// hang.
fn finish(mut child: Child, what: &str) -> Out {
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("harness ticket ac-lock hung on {what}");
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    fn text(pipe: Option<impl Read>) -> String {
        let mut t = String::new();
        if let Some(mut p) = pipe {
            p.read_to_string(&mut t).unwrap();
        }
        t
    }
    let stdout = text(child.stdout.take());
    let stderr = text(child.stderr.take());
    Out { code: status.code().unwrap_or(-1), stdout, stderr }
}

/// Writes `bytes` to `root/<rel>`, making the folder; returns the path.
fn put(root: &Path, rel: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
    let f = root.join(rel);
    fs::create_dir_all(f.parent().unwrap()).unwrap();
    fs::write(&f, bytes).unwrap();
    f
}

/// The JSON text of a list, each item raw JSON (so a caller chooses the spelling: raw or escaped).
fn json_list(items: &[&str]) -> String {
    format!("[{}]", items.join(", "))
}

/// A ticket as bw writes it: the eleven keys in bw's order with its spacing, then `main_plan_ref`. `id` and
/// each item of `acs` are raw JSON string bodies.
fn ticket_text(id: &str, acs: &[&str]) -> String {
    format!(
        "{{\"id\": \"{id}\", \"repo_id\": \"scratch-1\", \"title\": \"A title\", \"group\": \"bw\", \"size\": \"S\", \"objective\": \"A title\", \
         \"acceptance_criteria\": {}, \"dependencies\": [], \"risk\": \"normal\", \"owner_role\": \"execution_verification\", \
         \"evidence_links\": [], \"main_plan_ref\": [\"P5-rest\"]}}",
        json_list(acs)
    )
}

const ONE_TWO: [&str; 2] = ["\"one\"", "\"two\""];

struct Case {
    t: Tmp,
    /// The ticket file; the id decides its own file name, so a test may plant one of a bad id.
    ticket: PathBuf,
    /// `<state>/logs/<id>.ac-lock`, the name bw start will pass.
    lock: PathBuf,
    /// `<state>/logs/<id>.pcp`, the name bw will pass beside the lock.
    pcp: PathBuf,
}

/// The ticket of id `ac-t1` with `acs`, and empty `logs` folder holding its lock and pcp names.
fn case(acs: &[&str]) -> Case {
    let t = Tmp::new();
    let ticket = put(&t.0, "in/ticket.json", ticket_text("ac-t1", acs));
    let lock = t.0.join("logs/ac-t1.ac-lock");
    let pcp = t.0.join("logs/ac-t1.pcp");
    fs::create_dir_all(t.0.join("logs")).unwrap();
    Case { t, ticket, lock, pcp }
}

/// Rewrites the ticket with another acceptance list; the other keys stay.
fn set_ac(c: &Case, acs: &[&str]) {
    fs::write(&c.ticket, ticket_text("ac-t1", acs)).unwrap();
}

fn write_at(ticket: &Path, lock: &Path) -> Out {
    run_raw(&[ticket.to_str().unwrap(), "--write", lock.to_str().unwrap()])
}

fn write(c: &Case) -> Out {
    write_at(&c.ticket, &c.lock)
}

fn check_at(ticket: &Path, lock: &Path, pcp: Option<&Path>) -> Out {
    let mut args: Vec<&str> = vec![ticket.to_str().unwrap(), "--check", lock.to_str().unwrap()];
    if let Some(p) = pcp {
        args.extend(["--pcp", p.to_str().unwrap()]);
    }
    run_raw(&args)
}

fn check(c: &Case) -> Out {
    check_at(&c.ticket, &c.lock, None)
}

fn check_pcp_at(c: &Case, pcp: &Path) -> Out {
    check_at(&c.ticket, &c.lock, Some(pcp))
}

/// The pass line of a case: exit 0, an empty stderr and exactly this stdout.
fn passed(name: &str, o: Out, line: &str) {
    assert_eq!(o.code, 0, "{name}: stderr {:?}", o.stderr);
    assert_eq!(o.stderr, "", "{name}: nothing on stderr");
    assert_eq!(o.stdout, format!("{line}\n"), "{name}: stdout");
}

/// A refusal: exit 1, nothing on stdout, the one stderr line `harness: ac-lock refused: <token>`.
fn refused(name: &str, o: Out, token: &str) {
    assert_eq!(o.code, 1, "{name}: stdout {:?} stderr {:?}", o.stdout, o.stderr);
    assert_eq!(o.stdout, "", "{name}: nothing on stdout");
    assert_eq!(o.stderr, format!("{PREFIX}{token}\n"), "{name}");
}

fn unchanged(o: Out) {
    passed("unchanged", o, "ac-lock: unchanged ticket=ac-t1");
}

/// The two lines of a lock.
fn lock_bytes(id: &str, hex: &str) -> Vec<u8> {
    format!("ticket={id}\nac_sha256={hex}\n").into_bytes()
}

/// The four lines of a pcp, in the order given.
fn pcp_lines(order: [&str; 4]) -> Vec<u8> {
    format!("{}\n", order.join("\n")).into_bytes()
}

const P_TICKET: &str = "ticket=ac-t1";
const P_OK: &str = "approved_by=WAITING-42";

/// The pcp that approves a change from `old` to `new`, in the order of criterion 5.
fn pcp_bytes(old: &str, new: &str) -> Vec<u8> {
    pcp_lines([P_TICKET, P_OK, &format!("old_ac_sha256={old}"), &format!("new_ac_sha256={new}")])
}

/// The bytes the hash rule frames a list into, built here: per criterion its UTF-8 byte length in decimal,
/// `:`, its bytes, one LF.
fn framed(list: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    for c in list {
        out.extend_from_slice(c.len().to_string().as_bytes());
        out.push(b':');
        out.extend_from_slice(c.as_bytes());
        out.push(b'\n');
    }
    out
}

#[test]
fn the_test_hash_matches_two_known_answers() {
    assert_eq!(sha256(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    assert_eq!(sha256(&framed(&["one", "two"])), H_ONE_TWO, "the SHA-256 of the framed list one, two");
}

/// `<lock>.part` of a lock path.
fn part_of(lock: &Path) -> PathBuf {
    PathBuf::from(format!("{}.part", lock.display()))
}

/// The hash the verb prints at `--write` for a ticket of id `ac-t1` with the raw JSON list `acs`; the
/// ticket and the lock sit in files of their own.
fn hash_of(t: &Tmp, acs: &[&str]) -> String {
    let n = seq();
    let ticket = put(&t.0, &format!("in/ticket-{n}.json"), ticket_text("ac-t1", acs));
    let lock = t.0.join(format!("logs/lock-{n}.ac-lock"));
    let o = write_at(&ticket, &lock);
    assert_eq!((o.code, o.stderr.as_str()), (0, ""), "{acs:?}: stdout {:?}", o.stdout);
    let Some(hex) = o.stdout.strip_prefix("ac-lock: written ticket=ac-t1 ac_sha256=") else { panic!("stdout {:?}", o.stdout) };
    let hex = hex.strip_suffix('\n').expect("one line");
    assert_eq!(hex.len(), 64, "64 hex characters: {hex}");
    hex.to_string()
}

// Mutant: hash the raw JSON text, the whole ticket, a sorted or trimmed or normalised list, join with
// another frame, and the named test turns red.

/// Criterion 1: `--write` prints the one line and makes the two-line lock, with the AC text nowhere.
#[test]
fn ac_lock_write_makes_the_lock() {
    let c = case(&ONE_TWO);
    passed("--write", write(&c), &format!("ac-lock: written ticket=ac-t1 ac_sha256={H_ONE_TWO}"));
    assert_eq!(fs::read(&c.lock).unwrap(), b"ticket=ac-t1\nac_sha256=fb7b3c8d6325dfd77140909eb2ef32c2448ea7f6dfe7cee12fafba1f7a3f5e30\n");
    let bytes = fs::read(&c.lock).unwrap();
    assert_eq!(bytes.iter().filter(|b| **b == b'\n').count(), 2, "two LF-terminated lines and nothing else");
    assert!(!bytes.contains(&b'\r'), "no CR");
    assert!(!part_of(&c.lock).exists(), "no .part remains");
    assert!(!c.pcp.exists(), "no pcp is made");

    // The AC text is never printed or written, also when it looks like a record line.
    let text = "two words of criterion text zz-7";
    let secret = ["\"ac_sha256=dead\"", &format!("\"{text}\"")];
    let c2 = case(&secret);
    let o = write(&c2);
    assert_eq!((o.code, o.stderr.as_str()), (0, ""), "stdout {:?}", o.stdout);
    assert_eq!(o.stdout, format!("ac-lock: written ticket=ac-t1 ac_sha256={}\n", sha256(&framed(&["ac_sha256=dead", text]))));
    assert_eq!(fs::read_to_string(&c2.lock).unwrap(), format!("ticket=ac-t1\nac_sha256={}\n", o.stdout.trim_end().rsplit('=').next().unwrap()));
    for printed in [&o.stdout, &fs::read_to_string(&c2.lock).unwrap()] {
        assert!(!printed.contains("dead") && !printed.contains("zz-7") && !printed.contains("two words"), "the AC text is in {printed:?}");
    }

    // The lock carries the ticket's own id.
    let t = Tmp::new();
    let other = put(&t.0, "in/other.json", ticket_text("ac-t2", &ONE_TWO));
    let lock2 = t.0.join("logs/ac-t2.ac-lock");
    let o = write_at(&other, &lock2);
    assert_eq!(o.stdout, format!("ac-lock: written ticket=ac-t2 ac_sha256={H_ONE_TWO}\n"));
    assert_eq!(fs::read_to_string(&lock2).unwrap(), format!("ticket=ac-t2\nac_sha256={H_ONE_TWO}\n"));
}

/// Criterion 2: each pinned hash, read from the `--write` stdout, and equal to the test's own SHA-256 of
/// the framed list.
#[test]
fn ac_lock_hash_rule_is_pinned() {
    let t = Tmp::new();
    let cases: [(&[&str], &[&str], &str); 13] = [
        (&["\"two\"", "\"one\""], &["two", "one"], H_TWO_ONE),
        // U+00E9 written raw, and written as the JSON escape: the same bytes after decoding.
        (&["\"é\""], &["é"], H_NFC),
        (&["\"\\u00e9\""], &["é"], H_NFC),
        // NFD, the same look as U+00E9: no normalisation, so another hash.
        (&["\"e\u{301}\""], &["e\u{301}"], H_NFD),
        (&["\"a:1\"", "\"b\""], &["a:1", "b"], "780086e7d902e0e0d75d1dde94577a17af4545eeb0622cf9f314d0bf20739555"),
        (&["\"a\"", "\"1:b\""], &["a", "1:b"], "3ab3604cc99cd0fcaec0850bede696e3161b5fd54791b9cbfbca63007de19599"),
        (&["\"one\"", "\"one\""], &["one", "one"], H_ONE_ONE),
        (&["\"one\""], &["one"], H_ONE),
        (&["\"a\\r\\nb\""], &["a\r\nb"], H_CRLF),
        (&["\"a\\nb\""], &["a\nb"], H_LF),
        (&["\"\""], &[""], "52e4dc27d67a123b63862d6e5b1fa6485485020debb018c6589f8e70a400c6e4"),
        (&["\"one\"", "\"two\"", "\"three\""], &["one", "two", "three"], H_ONE_TWO_THREE),
        (&["\"one\"", "\"two \""], &["one", "two "], H_ONE_TWO_SPACE),
    ];
    for (n, (json, list, want)) in cases.iter().enumerate() {
        assert_eq!(hash_of(&t, json), *want, "case {n} {json:?}: the hash the verb prints");
        assert_eq!(sha256(&framed(list)), *want, "case {n} {list:?}: the rule framed in the test");
    }
}

/// The ticket with its keys in the other order.
fn reordered(acs: &str, title: &str) -> String {
    format!(
        "{{\"main_plan_ref\": [\"P5-rest\"], \"evidence_links\": [], \"owner_role\": \"execution_verification\", \"risk\": \"normal\", \
         \"dependencies\": [], \"acceptance_criteria\": {acs}, \"objective\": \"{title}\", \"size\": \"S\", \"group\": \"bw\", \
         \"title\": \"{title}\", \"repo_id\": \"scratch-1\", \"id\": \"ac-t1\"}}"
    )
}

/// The ticket one key per line, each line ended by `eol`.
fn indented(acs: &str, eol: &str) -> String {
    let keys = [
        "\"id\": \"ac-t1\",".to_string(),
        "\"repo_id\": \"scratch-1\",".to_string(),
        "\"title\": \"A title\",".to_string(),
        "\"group\": \"bw\",".to_string(),
        "\"size\": \"S\",".to_string(),
        "\"objective\": \"A title\",".to_string(),
        format!("\"acceptance_criteria\": {acs},"),
        "\"dependencies\": [],".to_string(),
        "\"risk\": \"normal\",".to_string(),
        "\"owner_role\": \"execution_verification\",".to_string(),
        "\"evidence_links\": [],".to_string(),
        "\"main_plan_ref\": [\"P5-rest\"]".to_string(),
    ];
    format!("{{{eol}  {}{eol}}}", keys.join(&format!("{eol}  ")))
}

/// Criterion 3: an unchanged list passes, however the JSON around it is spelled; only the decoded
/// `acceptance_criteria` list is hashed.
#[test]
fn ac_lock_unchanged_reads_only_the_decoded_list() {
    let c = case(&ONE_TWO);
    assert_eq!(write(&c).code, 0);
    let line = "ac-lock: unchanged ticket=ac-t1";
    passed("as written", check(&c), line);
    passed("as written, again", check(&c), line);
    for (name, text) in [
        ("re-indented", indented(&json_list(&ONE_TWO), "\n")),
        ("keys reordered", reordered(&json_list(&ONE_TWO), "A title")),
        ("saved with CRLF line endings", indented(&json_list(&ONE_TWO), "\r\n")),
        ("criteria re-encoded with escapes", ticket_text("ac-t1", &["\"\\u006fne\"", "\"two\""])),
        ("title and objective changed", reordered(&json_list(&ONE_TWO), "Another title")),
        ("no blank after a comma", ticket_text("ac-t1", &ONE_TWO).replace(", \"", ",\"")),
    ] {
        fs::write(&c.ticket, text).unwrap();
        passed(name, check(&c), line);
    }
    // A non-ASCII criterion: the raw spelling and the escape spell the same decoded bytes.
    let c = case(&["\"é\""]);
    assert_eq!(write(&c).stdout, format!("ac-lock: written ticket=ac-t1 ac_sha256={H_NFC}\n"));
    fs::write(&c.ticket, ticket_text("ac-t1", &["\"\\u00e9\""])).unwrap();
    passed("NFC raw, then escaped", check(&c), line);
    // A lock not written by the verb is read the same.
    let c = case(&ONE_TWO);
    put(&c.t.0, "logs/ac-t1.ac-lock", lock_bytes("ac-t1", H_ONE_TWO));
    passed("a hand-written lock", check(&c), line);
    // Planted twin: the list itself changes by one character and the same lock refuses.
    fs::write(&c.ticket, ticket_text("ac-t1", &["\"one\"", "\"two \""])).unwrap();
    refused("a trailing blank added", check(&c), &format!("ac-changed ticket=ac-t1 locked={H_ONE_TWO} now={H_ONE_TWO_SPACE}"));
}

// Mutant: skip the hash compare, hash the ticket bytes or the JSON spelling, or trim or normalise a
// criterion, and the named test turns red.

/// Criterion 4: a changed list with no `--pcp` is refused with both hashes; the refusal writes nothing.
#[test]
fn ac_lock_changed_without_pcp_is_refused() {
    let c = case(&ONE_TWO);
    assert_eq!(write(&c).code, 0);
    let lock = fs::read(&c.lock).unwrap();
    let cases: [(&str, &[&str], &str); 4] = [
        ("reordered", &["\"two\"", "\"one\""], H_TWO_ONE),
        ("a trailing blank added", &["\"one\"", "\"two \""], H_ONE_TWO_SPACE),
        ("one dropped", &["\"one\""], H_ONE),
        ("one added", &["\"one\"", "\"two\"", "\"three\""], H_ONE_TWO_THREE),
    ];
    for (name, acs, now) in cases {
        set_ac(&c, acs);
        refused(name, check(&c), &format!("ac-changed ticket=ac-t1 locked={H_ONE_TWO} now={now}"));
    }
    assert_eq!(fs::read(&c.lock).unwrap(), lock, "a refusal rewrites no lock");
    let twins: [Change; 3] = [
        ("a duplicate dropped", &["\"one\"", "\"one\""], &["\"one\""], H_ONE_ONE, H_ONE),
        ("a CR added inside a criterion", &["\"a\\nb\""], &["\"a\\r\\nb\""], H_LF, H_CRLF),
        ("NFC replaced by NFD of the same look", &["\"é\""], &["\"e\u{301}\""], H_NFC, H_NFD),
    ];
    for (name, before, after, locked, now) in twins {
        let c = case(before);
        assert_eq!(write(&c).code, 0);
        set_ac(&c, after);
        refused(name, check(&c), &format!("ac-changed ticket=ac-t1 locked={locked} now={now}"));
        // Planted twin: the list the lock was written from passes.
        set_ac(&c, before);
        unchanged(check(&c));
    }
}

/// One entry under `root`: its name, kind, size, mtime and bytes.
type Entry = (String, String, u64, u128, Vec<u8>);

/// A planted twin: its name, the list the lock was written from, the changed list, and the two hashes.
type Change<'a> = (&'a str, &'a [&'a str], &'a [&'a str], &'a str, &'a str);

/// A leftover `<lock>.part`: its kind, and what makes it on a case.
type Leftover = (&'static str, fn(&Case) -> PathBuf);

/// Every entry under `root`, the root first, in name order. Only a regular file is read: a fifo is
/// listed by name and not opened.
fn listing(root: &Path) -> Vec<Entry> {
    fn walk(root: &Path, rel: &Path, out: &mut Vec<Entry>) {
        let md = fs::symlink_metadata(root.join(rel)).unwrap();
        let ft = md.file_type();
        let kind = if ft.is_symlink() { "link" } else if ft.is_dir() { "dir" } else if ft.is_file() { "file" } else { "other" };
        let mtime = md.modified().unwrap().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let bytes = if kind == "file" { fs::read(root.join(rel)).unwrap() } else { Vec::new() };
        out.push((rel.to_string_lossy().into_owned(), kind.to_string(), md.len(), mtime, bytes));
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

/// Criterion 5: a changed list with a pcp that names the ticket, an approval, the lock hash and the hash
/// now passes; `--check` leaves the lock and the pcp byte-identical.
#[test]
fn ac_lock_changed_with_an_approved_pcp_passes() {
    let c = case(&ONE_TWO);
    assert_eq!(write(&c).code, 0);
    set_ac(&c, &["\"one\"", "\"two\"", "\"three\""]);
    put(&c.t.0, "logs/ac-t1.pcp", pcp_bytes(H_ONE_TWO, H_ONE_TWO_THREE));
    let line = format!("ac-lock: changed-approved ticket=ac-t1 pcp=WAITING-42 now={H_ONE_TWO_THREE}");
    let before = listing(&c.t.0.join("logs"));
    passed("changed-approved", check_pcp_at(&c, &c.pcp), &line);
    assert_eq!(listing(&c.t.0.join("logs")), before, "check never writes: the lock and the pcp are byte-identical");
    passed("changed-approved, again", check_pcp_at(&c, &c.pcp), &line);
    assert_eq!(fs::read_to_string(&c.lock).unwrap(), format!("ticket=ac-t1\nac_sha256={H_ONE_TWO}\n"), "the lock still names the hash work started with");

    // Another order of the four lines.
    let (old, new) = (format!("old_ac_sha256={H_ONE_TWO}"), format!("new_ac_sha256={H_ONE_TWO_THREE}"));
    fs::write(&c.pcp, pcp_lines([&new, P_TICKET, &old, P_OK])).unwrap();
    passed("lines in another order", check_pcp_at(&c, &c.pcp), &line);
    fs::write(&c.pcp, pcp_lines([&old, &new, P_OK, P_TICKET])).unwrap();
    passed("lines in a third order", check_pcp_at(&c, &c.pcp), &line);

    // The ends of the approval form: one digit, and nine digits.
    for by in ["WAITING-1", "WAITING-999999999"] {
        fs::write(&c.pcp, pcp_lines([P_TICKET, &format!("approved_by={by}"), &old, &new])).unwrap();
        passed(by, check_pcp_at(&c, &c.pcp), &format!("ac-lock: changed-approved ticket=ac-t1 pcp={by} now={H_ONE_TWO_THREE}"));
    }
    // Planted twin: without --pcp the same changed ticket is refused.
    refused("the same change with no --pcp", check(&c), &format!("ac-changed ticket=ac-t1 locked={H_ONE_TWO} now={H_ONE_TWO_THREE}"));
}

/// Criterion 6: a pcp that does not approve this change is refused, each fault alone in a record that is
/// otherwise the good one.
#[test]
fn ac_lock_bad_pcp_content_is_refused() {
    let c = case(&ONE_TWO);
    assert_eq!(write(&c).code, 0);
    let three = ["\"one\"", "\"two\"", "\"three\""];
    set_ac(&c, &three);
    let (old, new) = (format!("old_ac_sha256={H_ONE_TWO}"), format!("new_ac_sha256={H_ONE_TWO_THREE}"));
    let with = |ticket: &str, by: &str, old: &str, new: &str| pcp_lines([ticket, by, old, new]);
    let bad: Vec<(&str, Vec<u8>, &str)> = vec![
        ("another ticket, the same hashes", with("ticket=ac-t2", P_OK, &old, &new), "pcp-ticket"),
        ("approved_by WAITING-", with(P_TICKET, "approved_by=WAITING-", &old, &new), "pcp-approval"),
        ("approved_by yes", with(P_TICKET, "approved_by=yes", &old, &new), "pcp-approval"),
        ("approved_by WAITING-4x", with(P_TICKET, "approved_by=WAITING-4x", &old, &new), "pcp-approval"),
        ("approved_by WAITING-0", with(P_TICKET, "approved_by=WAITING-0", &old, &new), "pcp-approval"),
        ("approved_by WAITING-042, a leading zero", with(P_TICKET, "approved_by=WAITING-042", &old, &new), "pcp-approval"),
        ("approved_by waiting-42, lower case", with(P_TICKET, "approved_by=waiting-42", &old, &new), "pcp-approval"),
        ("approved_by with 10 digits", with(P_TICKET, "approved_by=WAITING-1234567890", &old, &new), "pcp-approval"),
        ("approved_by empty", with(P_TICKET, "approved_by=", &old, &new), "pcp-approval"),
        ("old_ac_sha256 another hash", with(P_TICKET, P_OK, &format!("old_ac_sha256={H_ONE}"), &new), "pcp-old"),
        ("old_ac_sha256 the new hash, a stale record", with(P_TICKET, P_OK, &format!("old_ac_sha256={H_ONE_TWO_THREE}"), &new), "pcp-old"),
        ("new_ac_sha256 another hash", with(P_TICKET, P_OK, &old, &format!("new_ac_sha256={H_ONE}")), "pcp-new"),
        ("new_ac_sha256 a copy of the lock hash", with(P_TICKET, P_OK, &old, &format!("new_ac_sha256={H_ONE_TWO}")), "pcp-new"),
    ];
    for (name, record, token) in &bad {
        fs::write(&c.pcp, record).unwrap();
        refused(name, check_pcp_at(&c, &c.pcp), token);
        assert_eq!(fs::read(&c.pcp).unwrap(), *record, "a refusal leaves the pcp as it was");
    }
    // Planted twin: the good record passes under the same ticket.
    put(&c.t.0, "logs/ac-t1.pcp", pcp_bytes(H_ONE_TWO, H_ONE_TWO_THREE));
    passed("the good record", check_pcp_at(&c, &c.pcp), &format!("ac-lock: changed-approved ticket=ac-t1 pcp=WAITING-42 now={H_ONE_TWO_THREE}"));
}

/// Criterion 7: an unchanged AC never reads the pcp file: whatever sits at the path, the answer is the
/// unchanged line.
#[test]
fn ac_lock_unchanged_never_reads_the_pcp() {
    let c = case(&ONE_TWO);
    assert_eq!(write(&c).code, 0);
    let line = "ac-lock: unchanged ticket=ac-t1";
    let folder = c.t.0.join("pcp-folder");
    fs::create_dir(&folder).unwrap();
    let target = put(&c.t.0, "elsewhere/other.pcp", pcp_bytes(H_ONE, H_LF));
    let link = c.t.0.join("elsewhere/pcp-link");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let missing = c.t.0.join("logs/no-such.pcp");
    put(&c.t.0, "logs/ac-t1.pcp", pcp_bytes(H_ONE_TWO, H_ONE_TWO_THREE));
    passed("a valid record", check_pcp_at(&c, &c.pcp), line);
    put(&c.t.0, "logs/ac-t1.pcp", pcp_bytes(H_ONE, H_LF));
    passed("a record for another hash", check_pcp_at(&c, &c.pcp), line);
    put(&c.t.0, "logs/ac-t1.pcp", "damaged\n");
    passed("a damaged record", check_pcp_at(&c, &c.pcp), line);
    passed("a folder", check_pcp_at(&c, &folder), line);
    passed("a symbolic link to a record", check_pcp_at(&c, &link), line);
    passed("a missing path", check_pcp_at(&c, &missing), line);
    assert!(!missing.exists(), "a missing pcp path is not created");
    assert_eq!(fs::read_to_string(&c.pcp).unwrap(), "damaged\n", "the damaged record is left as it was");

    // Planted twins: the AC changes, and the same paths are read and refuse.
    set_ac(&c, &["\"one\"", "\"two\"", "\"three\""]);
    refused("changed, a missing pcp path", check_pcp_at(&c, &missing), "no-pcp");
    refused("changed, a folder", check_pcp_at(&c, &folder), "pcp-not-regular");
    refused("changed, a symbolic link", check_pcp_at(&c, &link), "pcp-not-regular");
    refused("changed, a damaged record", check_pcp_at(&c, &c.pcp), "pcp-shape");
    refused("changed, a record for another hash", check_pcp_at(&c, &link), "pcp-not-regular");
}

/// Criterion 8: the lock is read fail closed.
#[test]
fn ac_lock_lock_is_read_fail_closed() {
    let good = lock_bytes("ac-t1", H_ONE_TWO);
    let refused_lock = |name: &str, bytes: Vec<u8>| {
        let c = case(&ONE_TWO);
        assert_eq!(write(&c).code, 0);
        fs::write(&c.lock, bytes).unwrap();
        refused(name, check(&c), "lock-shape");
    };
    // The kinds of the name.
    let c = case(&ONE_TWO);
    refused("no lock file", check(&c), "no-lock");
    assert!(!c.lock.exists(), "a missing lock is not created");

    let c = case(&ONE_TWO);
    assert_eq!(write(&c).code, 0);
    let real = put(&c.t.0, "elsewhere/real.lock", &good);
    fs::remove_file(&c.lock).unwrap();
    std::os::unix::fs::symlink(&real, &c.lock).unwrap();
    refused("a symbolic link to a valid lock", check(&c), "lock-not-regular");
    assert_eq!(fs::read(&real).unwrap(), good, "the file behind the link is left as it was");

    let c = case(&ONE_TWO);
    std::os::unix::fs::symlink(c.t.0.join("elsewhere/nothing"), &c.lock).unwrap();
    refused("a dangling symbolic link on the lock name", check(&c), "lock-not-regular");

    let c = case(&ONE_TWO);
    fs::create_dir(&c.lock).unwrap();
    refused("a folder on the lock name", check(&c), "lock-not-regular");

    let c = case(&ONE_TWO);
    let fifo = Command::new("mkfifo").arg(&c.lock).status().unwrap();
    assert!(fifo.success(), "mkfifo made the fifo");
    refused("a fifo on the lock name", check(&c), "lock-not-regular");

    // Another ticket, with the hash that matches.
    let c = case(&ONE_TWO);
    put(&c.t.0, "logs/ac-t1.ac-lock", lock_bytes("ac-t2", H_ONE_TWO));
    refused("the lock of another ticket, the same hash", check(&c), "lock-ticket");
    let c = case(&ONE_TWO);
    put(&c.t.0, "logs/ac-t1.ac-lock", lock_bytes("", H_ONE_TWO));
    refused("an empty ticket in the lock", check(&c), "lock-shape");
    // Planted twin: a lock named by a hard link is a regular file.
    let c = case(&ONE_TWO);
    put(&c.t.0, "elsewhere/hard.lock", &good);
    fs::hard_link(c.t.0.join("elsewhere/hard.lock"), &c.lock).unwrap();
    unchanged(check(&c));

    // The shape of the content, each fault alone.
    let h = H_ONE_TWO;
    let (upper, short, long) = (h.to_ascii_uppercase(), h[..63].to_string(), format!("{h}0"));
    let shapes: Vec<(&str, Vec<u8>)> = vec![
        ("a CR before each LF", format!("ticket=ac-t1\r\nac_sha256={h}\r\n").into_bytes()),
        ("a CR inside the hex", format!("ticket=ac-t1\nac_sha256={}\r{}\n", &h[..10], &h[10..]).into_bytes()),
        ("no final LF", format!("ticket=ac-t1\nac_sha256={h}").into_bytes()),
        ("an empty file", vec![]),
        ("a blank line between", format!("ticket=ac-t1\n\nac_sha256={h}\n").into_bytes()),
        ("a blank line at the end", format!("ticket=ac-t1\nac_sha256={h}\n\n").into_bytes()),
        ("the hash line missing", b"ticket=ac-t1\n".to_vec()),
        ("the ticket line missing", format!("ac_sha256={h}\n").into_bytes()),
        ("the ticket line twice", format!("ticket=ac-t1\nticket=ac-t1\nac_sha256={h}\n").into_bytes()),
        ("the hash line twice", format!("ticket=ac-t1\nac_sha256={h}\nac_sha256={h}\n").into_bytes()),
        ("the lines reordered", format!("ac_sha256={h}\nticket=ac-t1\n").into_bytes()),
        ("a third line", format!("ticket=ac-t1\nac_sha256={h}\napproved_by=WAITING-42\n").into_bytes()),
        ("a space before =", format!("ticket =ac-t1\nac_sha256={h}\n").into_bytes()),
        ("a space after =", format!("ticket= ac-t1\nac_sha256={h}\n").into_bytes()),
        ("a space before = of the hash", format!("ticket=ac-t1\nac_sha256 ={h}\n").into_bytes()),
        ("a space after = of the hash", format!("ticket=ac-t1\nac_sha256= {h}\n").into_bytes()),
        ("a space after the hex", format!("ticket=ac-t1\nac_sha256={h} \n").into_bytes()),
        ("hex of 63 characters", format!("ticket=ac-t1\nac_sha256={short}\n").into_bytes()),
        ("hex of 65 characters", format!("ticket=ac-t1\nac_sha256={long}\n").into_bytes()),
        ("hex in capitals", format!("ticket=ac-t1\nac_sha256={upper}\n").into_bytes()),
        ("a non-hex digit in the hash", format!("ticket=ac-t1\nac_sha256={}g{}\n", &h[..10], &h[11..]).into_bytes()),
        ("an empty hash", b"ticket=ac-t1\nac_sha256=\n".to_vec()),
        ("a misspelt key", format!("ticket=ac-t1\nac-sha256={h}\n").into_bytes()),
        ("no equal sign", format!("ticket ac-t1\nac_sha256={h}\n").into_bytes()),
        ("a key of capitals", format!("ticket=ac-t1\nAC_SHA256={h}\n").into_bytes()),
        ("a ticket that is not a plain token", format!("ticket=ac t1\nac_sha256={h}\n").into_bytes()),
    ];
    for (name, bytes) in shapes {
        refused_lock(name, bytes);
    }
    let mut not_utf8 = format!("ticket=ac-t1\nac_sha256={h}\n").into_bytes();
    not_utf8[8] = 0xff;
    refused_lock("not UTF-8", not_utf8);

    // The ends of the size cap: a lock of exactly 4096 bytes (the longest id whose lock fits) is read;
    // one byte more is over the cap.
    let long_id = "a".repeat(4013);
    let t = Tmp::new();
    let ticket = put(&t.0, "in/long.json", ticket_text(&long_id, &ONE_TWO));
    let lock = t.0.join("logs/long.ac-lock");
    assert_eq!(write_at(&ticket, &lock).code, 0);
    assert_eq!(fs::metadata(&lock).unwrap().len(), 4096, "the lock of the longest id is exactly the cap");
    passed("a lock of exactly 4096 bytes", check_at(&ticket, &lock, None), &format!("ac-lock: unchanged ticket={long_id}"));
    let mut over = fs::read(&lock).unwrap();
    over.extend_from_slice(b"x");
    fs::write(&lock, &over).unwrap();
    refused("a lock of 4097 bytes", check_at(&ticket, &lock, None), "lock-shape");

    // Planted twin: after each fault the good lock passes.
    let c = case(&ONE_TWO);
    put(&c.t.0, "logs/ac-t1.ac-lock", format!("ticket=ac-t1\nac_sha256={h} \n"));
    refused("twin: a space after the hex", check(&c), "lock-shape");
    put(&c.t.0, "logs/ac-t1.ac-lock", &good);
    unchanged(check(&c));
}

/// The ticket's list with `three` added.
fn one_two_three() -> [&'static str; 3] {
    ["\"one\"", "\"two\"", "\"three\""]
}

/// Criterion 9: the pcp file is read with the rules of the lock, once the AC changed.
#[test]
fn ac_lock_pcp_is_read_fail_closed() {
    let good = pcp_bytes(H_ONE_TWO, H_ONE_TWO_THREE);
    let refused_pcp = |name: &str, bytes: Vec<u8>| {
        let c = case(&ONE_TWO);
        assert_eq!(write(&c).code, 0);
        set_ac(&c, &one_two_three());
        put(&c.t.0, "logs/ac-t1.pcp", bytes);
        refused(name, check_pcp_at(&c, &c.pcp), "pcp-shape");
    };
    // The kinds of the name.
    let c = case(&ONE_TWO);
    assert_eq!(write(&c).code, 0);
    set_ac(&c, &one_two_three());
    let real = put(&c.t.0, "elsewhere/real.pcp", &good);
    std::os::unix::fs::symlink(&real, &c.pcp).unwrap();
    refused("a symbolic link to a valid pcp", check_pcp_at(&c, &c.pcp), "pcp-not-regular");
    assert_eq!(fs::read(&real).unwrap(), good, "the file behind the link is left as it was");

    let c = case(&ONE_TWO);
    assert_eq!(write(&c).code, 0);
    set_ac(&c, &one_two_three());
    std::os::unix::fs::symlink(c.t.0.join("elsewhere/nothing"), &c.pcp).unwrap();
    refused("a dangling symbolic link on the pcp name", check_pcp_at(&c, &c.pcp), "pcp-not-regular");

    let c = case(&ONE_TWO);
    assert_eq!(write(&c).code, 0);
    set_ac(&c, &one_two_three());
    fs::create_dir(&c.pcp).unwrap();
    refused("a folder on the pcp name", check_pcp_at(&c, &c.pcp), "pcp-not-regular");

    let c = case(&ONE_TWO);
    assert_eq!(write(&c).code, 0);
    set_ac(&c, &one_two_three());
    let fifo = Command::new("mkfifo").arg(&c.pcp).status().unwrap();
    assert!(fifo.success(), "mkfifo made the fifo");
    refused("a fifo on the pcp name", check_pcp_at(&c, &c.pcp), "pcp-not-regular");

    // The shape of the content, each fault alone.
    let (h, n) = (H_ONE_TWO, H_ONE_TWO_THREE);
    let (old, new) = (format!("old_ac_sha256={h}"), format!("new_ac_sha256={n}"));
    let four = |a: &str, b: &str, c: &str, d: &str| pcp_lines([a, b, c, d]);
    let mut not_utf8 = good.clone();
    not_utf8[3] = 0xff;
    let shapes: Vec<(&str, Vec<u8>)> = vec![
        ("over 4096 bytes", [good.clone(), vec![b' '; 4100]].concat()),
        ("not UTF-8", not_utf8),
        ("a CR before each LF", format!("{}\n", String::from_utf8(good.clone()).unwrap().replace('\n', "\r\n")).into_bytes()),
        ("no final LF", good[..good.len() - 1].to_vec()),
        ("a blank line between", format!("ticket=ac-t1\n\n{P_OK}\n{old}\n{new}\n").into_bytes()),
        ("a blank line at the end", [good.clone(), b"\n".to_vec()].concat()),
        ("an empty file", vec![]),
        ("ticket missing", format!("{P_OK}\n{old}\n{new}\n").into_bytes()),
        ("approved_by missing", format!("{P_TICKET}\n{old}\n{new}\n").into_bytes()),
        ("old_ac_sha256 missing", format!("{P_TICKET}\n{P_OK}\n{new}\n").into_bytes()),
        ("new_ac_sha256 missing", format!("{P_TICKET}\n{P_OK}\n{old}\n").into_bytes()),
        ("ticket given twice", four(P_TICKET, P_TICKET, &old, &new)),
        ("approved_by given twice", four(P_TICKET, P_OK, P_OK, &old)),
        ("old_ac_sha256 given twice", four(P_TICKET, P_OK, &old, &old)),
        ("new_ac_sha256 given twice", four(P_TICKET, P_OK, &new, &new)),
        ("an unknown key for ticket", four("note=ac-t1", P_OK, &old, &new)),
        ("an unknown key beside the four", [good.clone(), b"note=x\n".to_vec()].concat()),
        ("a space before =", four("ticket =ac-t1", P_OK, &old, &new)),
        ("a space after =", four(P_TICKET, "approved_by= WAITING-42", &old, &new)),
        ("a space before = of a hash", four(P_TICKET, P_OK, "old_ac_sha256 =x", &new)),
        ("a space after the hex of a hash", four(P_TICKET, P_OK, &old, &format!("new_ac_sha256={n} "))),
        ("old in capitals", four(P_TICKET, P_OK, &format!("old_ac_sha256={}", h.to_ascii_uppercase()), &new)),
        ("new of 63 characters", four(P_TICKET, P_OK, &old, &format!("new_ac_sha256={}", &n[..63]))),
        ("a non-hex digit in old", four(P_TICKET, P_OK, &format!("old_ac_sha256={}g{}", &h[..10], &h[11..]), &new)),
        ("an empty hash", four(P_TICKET, P_OK, "old_ac_sha256=", &new)),
        ("no equal sign", four("ticket ac-t1", P_OK, &old, &new)),
    ];
    for (name, bytes) in shapes {
        refused_pcp(name, bytes);
    }
    // Planted twin: a pcp named by a hard link is a regular file and approves.
    let c = case(&ONE_TWO);
    assert_eq!(write(&c).code, 0);
    set_ac(&c, &one_two_three());
    put(&c.t.0, "elsewhere/hard.pcp", &good);
    fs::hard_link(c.t.0.join("elsewhere/hard.pcp"), &c.pcp).unwrap();
    passed("a pcp named by a hard link", check_pcp_at(&c, &c.pcp), &format!("ac-lock: changed-approved ticket=ac-t1 pcp=WAITING-42 now={H_ONE_TWO_THREE}"));
}

/// A setup error: exit 2, nothing on stdout, one stderr line that starts with `harness: error: ` and
/// holds no path.
fn error(name: &str, o: Out) {
    assert_eq!(o.code, 2, "{name}: stdout {:?} stderr {:?}", o.stdout, o.stderr);
    assert_eq!(o.stdout, "", "{name}: nothing on stdout");
    assert_eq!(o.stderr.lines().count(), 1, "{name}: one stderr line, got {:?}", o.stderr);
    assert!(o.stderr.starts_with("harness: error: "), "{name}: {:?}", o.stderr);
    assert!(!o.stderr.contains('/'), "{name}: no path in the line: {:?}", o.stderr);
}

/// Criterion 10: `--write` is create-only and leaves no partial lock.
#[test]
fn ac_lock_write_is_create_only() {
    let good = lock_bytes("ac-t1", H_ONE_TWO);
    let c = case(&ONE_TWO);

    // Something already has the lock name: refused, and the path is byte-identical or as it was.
    put(&c.t.0, "logs/ac-t1.ac-lock", "keep me\n");
    let before = listing(&c.t.0.join("logs"));
    refused("an existing regular file", write(&c), "lock-exists");
    assert_eq!(listing(&c.t.0.join("logs")), before, "the file is left byte-identical and no .part is made");

    let c = case(&ONE_TWO);
    fs::create_dir(&c.lock).unwrap();
    let before = listing(&c.t.0.join("logs"));
    refused("a folder", write(&c), "lock-exists");
    assert_eq!(listing(&c.t.0.join("logs")), before, "the folder is left as it was");

    let c = case(&ONE_TWO);
    let real = put(&c.t.0, "elsewhere/real.lock", &good);
    std::os::unix::fs::symlink(&real, &c.lock).unwrap();
    let before = listing(&c.t.0.join("logs"));
    refused("a symbolic link to a file", write(&c), "lock-exists");
    assert_eq!(listing(&c.t.0.join("logs")), before, "the link is left as it was");
    assert_eq!(fs::read_link(&c.lock).unwrap(), real);
    assert_eq!(fs::read(&real).unwrap(), good, "the file behind the link is left as it was");

    let c = case(&ONE_TWO);
    std::os::unix::fs::symlink(c.t.0.join("elsewhere/nothing"), &c.lock).unwrap();
    let before = listing(&c.t.0.join("logs"));
    refused("a dangling symbolic link", write(&c), "lock-exists");
    assert_eq!(listing(&c.t.0.join("logs")), before, "the dangling link is left as it was");
    assert_eq!(fs::read_link(&c.lock).unwrap(), c.t.0.join("elsewhere/nothing"));
    assert!(!c.t.0.join("elsewhere/nothing").exists(), "the target of the dangling link is not made");

    // A leftover `<lock>.part` of any kind: refused, left as it was, and no lock is made.
    let leftovers: [Leftover; 5] = [
        ("a regular file", |c| put(&c.t.0, "logs/ac-t1.ac-lock.part", "left over\n")),
        ("a folder", |c| {
            fs::create_dir(part_of(&c.lock)).unwrap();
            part_of(&c.lock)
        }),
        ("a symbolic link to a file", |c| {
            std::os::unix::fs::symlink(c.t.0.join("in/ticket.json"), part_of(&c.lock)).unwrap();
            part_of(&c.lock)
        }),
        ("a dangling symbolic link", |c| {
            std::os::unix::fs::symlink(c.t.0.join("elsewhere/nothing"), part_of(&c.lock)).unwrap();
            part_of(&c.lock)
        }),
        ("a fifo", |c| {
            assert!(Command::new("mkfifo").arg(part_of(&c.lock)).status().unwrap().success());
            part_of(&c.lock)
        }),
    ];
    for (name, make) in leftovers {
        let c = case(&ONE_TWO);
        let at = make(&c);
        assert!(fs::symlink_metadata(&at).is_ok(), "{name}: the leftover exists");
        let before = listing(&c.t.0.join("logs"));
        refused(&format!("a leftover .part that is {name}"), write(&c), "lock-part-exists");
        assert_eq!(listing(&c.t.0.join("logs")), before, "{name}: the leftover is left as it was and no lock is made");
        assert!(!c.lock.exists(), "{name}: no lock is made");
    }

    // Both: the lock name is taken and a .part is left over. The lock name answers, the .part stays.
    let c = case(&ONE_TWO);
    put(&c.t.0, "logs/ac-t1.ac-lock", "keep me\n");
    put(&c.t.0, "logs/ac-t1.ac-lock.part", "left over\n");
    let before = listing(&c.t.0.join("logs"));
    refused("a lock and a leftover .part", write(&c), "lock-exists");
    assert_eq!(listing(&c.t.0.join("logs")), before);

    // A missing parent folder: a setup error, and nothing is made.
    let t = Tmp::new();
    let ticket = put(&t.0, "in/ticket.json", ticket_text("ac-t1", &ONE_TWO));
    let lock = t.0.join("no-such-dir/ac-t1.ac-lock");
    error("a missing parent folder", write_at(&ticket, &lock));
    assert!(!t.0.join("no-such-dir").exists(), "the folder is not made");
    let plain = put(&t.0, "a-file", "x");
    error("a parent that is a plain file", write_at(&ticket, &PathBuf::from(format!("{}/ac-t1.ac-lock", plain.display()))));
    assert_eq!(fs::read_to_string(&plain).unwrap(), "x");

    // Planted twins: the same ticket with a free name writes, and no .part remains.
    let c = case(&ONE_TWO);
    passed("a free lock name", write(&c), &format!("ac-lock: written ticket=ac-t1 ac_sha256={H_ONE_TWO}"));
    assert_eq!(fs::read(&c.lock).unwrap(), good);
    assert!(!part_of(&c.lock).exists(), "no .part remains after a successful --write");
    let c = case(&ONE_TWO);
    put(&c.t.0, "logs/ac-t1.ac-lock.part", "left over\n");
    fs::remove_file(part_of(&c.lock)).unwrap();
    assert_eq!(write(&c).code, 0, "after the leftover is cleared by hand the same name writes");
    assert!(!part_of(&c.lock).exists());
    assert_eq!(fs::read(&c.lock).unwrap(), good);
}

/// Criterion 11: the ticket id must be a plain token, and a ticket the strict reader refuses is a setup
/// error, in both modes.
#[test]
fn ac_lock_ticket_id_and_ticket_errors() {
    let hex = "0123456789abcdef".repeat(4);
    let bad_ids: [(&str, String); 6] = [
        ("an id holding a record line after a line feed", format!("ac-t1\\nac_sha256={hex}")),
        ("capitals", "AC-T1".to_string()),
        ("a blank", "a b".to_string()),
        ("an equal sign", "a=b".to_string()),
        ("dot-dot", "..".to_string()),
        // 4014 bytes: the shortest id whose lock is one byte over the record cap (4013 passes, above).
        ("one byte over the longest id", "a".repeat(4014)),
    ];
    for (name, id) in &bad_ids {
        let t = Tmp::new();
        let (ticket, lock) = (put(&t.0, "in/ticket.json", ticket_text(id, &ONE_TWO)), t.0.join("logs/ac-t1.ac-lock"));
        refused(&format!("{name}, --write"), write_at(&ticket, &lock), "ticket-id");
        assert!(!lock.exists() && !part_of(&lock).exists(), "{name}: no lock or .part is made");
        refused(&format!("{name}, --check"), check_at(&ticket, &lock, None), "ticket-id");
        assert!(!lock.exists() && !part_of(&lock).exists(), "{name}: no lock or .part is made");
    }
    // Planted twin: a plain token passes, and its lock carries it.
    let t = Tmp::new();
    let (ticket, lock) = (put(&t.0, "in/plain.json", ticket_text("a.b_c-9", &ONE_TWO)), t.0.join("logs/a.b_c-9.ac-lock"));
    let o = write_at(&ticket, &lock);
    assert_eq!(o.stdout, format!("ac-lock: written ticket=a.b_c-9 ac_sha256={H_ONE_TWO}\n"));
    passed("a plain token, --check", check_at(&ticket, &lock, None), "ac-lock: unchanged ticket=a.b_c-9");

    // A ticket the strict reader refuses: exit 2 at both modes, and no lock is made.
    let c = case(&ONE_TWO);
    assert_eq!(write(&c).code, 0);
    let fresh = c.t.0.join("logs/fresh.ac-lock");
    // Round 3, note 1: the AC emptied after the lock. `json_list` wraps each item in its brackets, so an
    // item `[]` plants `[[]]`, a list of one list: that is the second case, named. The first is the real
    // empty list `[]`. The ticket text of each case is checked for the list its name says, and the stderr
    // line is written out per case from the reader's text for that shape (`ticket.rs`), not built with the
    // verb's rule.
    let emptied: [(&str, String, &str, &str); 2] = [
        ("the AC changed to an empty list after the lock", ticket_text("ac-t1", &[]), "\"acceptance_criteria\": []", "harness: error: the ticket file is refused: `acceptance_criteria`: must not be empty"),
        ("the AC changed to a list of one list after the lock", ticket_text("ac-t1", &["[]"]), "\"acceptance_criteria\": [[]]", "harness: error: the ticket file is refused: `acceptance_criteria`: expected '\"'"),
    ];
    let mut n = 0;
    for (name, text, list, line) in &emptied {
        n += 1;
        assert!(text.contains(list), "{name}: the ticket file holds {list}");
        let file = put(&c.t.0, &format!("in/empty-{n}.json"), text);
        error_line(&format!("{name}, --write"), write_at(&file, &fresh), line);
        error_line(&format!("{name}, --check"), check_at(&file, &c.lock, Some(&c.pcp)), line);
    }
    let bad: [(&str, String); 3] = [
        ("not JSON", "{not json".to_string()),
        ("a size the reader refuses", ticket_text("ac-t1", &ONE_TWO).replace("\"size\": \"S\"", "\"size\": \"XL\"")),
        ("no acceptance criteria key", ticket_text("ac-t1", &ONE_TWO).replace("\"acceptance_criteria\": [\"one\", \"two\"], ", "")),
    ];
    let mut n = 0;
    for (name, text) in &bad {
        n += 1;
        let file = put(&c.t.0, &format!("in/bad-{n}.json"), text);
        error(&format!("{name}, --write"), write_at(&file, &fresh));
        error(&format!("{name}, --check"), check_at(&file, &c.lock, Some(&c.pcp)));
    }
    assert!(!fresh.exists() && !part_of(&fresh).exists(), "no lock or .part is made for a refused ticket");
    let missing = c.t.0.join("in/no-such-ticket.json");
    error("a ticket file that is missing, --write", write_at(&missing, &fresh));
    error("a ticket file that is missing, --check", check_at(&missing, &c.lock, None));
    let folder = c.t.0.join("in");
    error("a folder for the ticket file, --check", check_at(&folder, &c.lock, None));
    // Planted twin: the lock of the case still passes for the good ticket.
    passed("the good ticket after the refused ones", check(&c), "ac-lock: unchanged ticket=ac-t1");
}

/// An exit 2 with exactly this stderr line, so one line, and nothing on stdout.
fn error_line(name: &str, o: Out, line: &str) {
    assert_eq!(o.code, 2, "{name}: stdout {:?} stderr {:?}", o.stdout, o.stderr);
    assert_eq!(o.stdout, "", "{name}: nothing on stdout");
    assert_eq!(o.stderr, format!("{line}\n"), "{name}: one stderr line");
}

/// Round 2, note 2: the exit 2 line of a ticket the strict reader refuses is one line, whatever the ticket
/// holds. The reader (`ticket.rs`) echoes a key into some of its texts; two are planted here, on both
/// paths: `unknown key `<key>`` for a key the contract does not name, and `` `<key>`: expected ':' `` for
/// a key that is not followed by a colon. A JSON escape puts a line break or any other control character
/// into a key. Each is printed as a space, in both modes. The expected line is written out per case here,
/// not built with the verb's rule. Mutant: print the reader's text unchanged, and this test turns red.
#[test]
fn ac_lock_refused_ticket_error_is_one_stderr_line() {
    // (the name, the key as the JSON spells it, the key as the one line prints it)
    let kinds: [(&str, &str, &str); 26] = [
        ("a line feed", "line\\nbreak", "line break"),
        ("a carriage return", "line\\rbreak", "line break"),
        ("a carriage return, then a line feed", "line\\r\\nbreak", "line  break"),
        ("a line feed, then a carriage return", "line\\n\\rbreak", "line  break"),
        ("a line feed twice", "line\\n\\nbreak", "line  break"),
        ("a tab", "line\\tbreak", "line break"),
        ("a line feed, then a tab", "line\\n\\tbreak", "line  break"),
        ("a null byte", "line\\u0000break", "line break"),
        ("a backspace", "line\\u0008break", "line break"),
        ("a vertical tab", "line\\u000bbreak", "line break"),
        ("a form feed", "line\\u000cbreak", "line break"),
        ("an escape byte", "line\\u001bbreak", "line break"),
        ("the last C0 byte", "line\\u001fbreak", "line break"),
        ("a delete byte", "line\\u007fbreak", "line break"),
        ("the first C1 byte", "line\\u0080break", "line break"),
        ("the next-line byte U+0085", "line\\u0085break", "line break"),
        ("the last C1 byte", "line\\u009fbreak", "line break"),
        ("the line separator U+2028", "line\\u2028break", "line break"),
        ("the paragraph separator U+2029", "line\\u2029break", "line break"),
        ("U+0085 as raw bytes", "line\u{85}break", "line break"),
        ("U+2028 as raw bytes", "line\u{2028}break", "line break"),
        ("U+2029 as raw bytes", "line\u{2029}break", "line break"),
        ("only a line feed", "\\n", " "),
        ("a line feed at the start", "\\nline", " line"),
        ("a line feed at the end", "line\\n", "line "),
        ("a line feed before the second line of a lock", "ticket=ac-t1\\nac_sha256=dead", "ticket=ac-t1 ac_sha256=dead"),
    ];
    let t = Tmp::new();
    let (lock, fresh, pcp) = (t.0.join("logs/ac-t1.ac-lock"), t.0.join("logs/fresh.ac-lock"), t.0.join("logs/ac-t1.pcp"));
    put(&t.0, "logs/ac-t1.ac-lock", lock_bytes("ac-t1", H_ONE_TWO));
    let base = ticket_text("ac-t1", &ONE_TWO);
    let head = "{\"id\": ";
    assert!(base.starts_with(head), "the bw-shaped ticket starts with its id key");
    // (the path, what follows the key in the ticket, the reader's text around `<key>`)
    let shapes: [(&str, &str, &str); 2] = [("an unknown key", ": 1", "unknown key `<key>`"), ("a key that is not followed by a colon", " 1", "`<key>`: expected ':'")];
    for (name, json, shown) in kinds {
        for (how, tail, text) in shapes {
            let file = put(&t.0, "in/refused.json", base.replacen(head, &format!("{{\"{json}\"{tail}, \"id\": "), 1));
            let want = format!("harness: error: the ticket file is refused: {}", text.replacen("<key>", shown, 1));
            error_line(&format!("{name}, {how}, --write"), write_at(&file, &fresh), &want);
            error_line(&format!("{name}, {how}, --check"), check_at(&file, &lock, Some(&pcp)), &want);
        }
    }
    assert!(!fresh.exists() && !part_of(&fresh).exists(), "no lock or .part is made for a refused ticket");

    // Planted twins: a key with no control character prints as it is, blanks and a non-ASCII letter
    // included; the good ticket still passes.
    for (json, shown) in [("extra", "extra"), ("a b", "a b"), ("caf\\u00e9 x", "caf\u{e9} x")] {
        let file = put(&t.0, "in/refused.json", base.replacen(head, &format!("{{\"{json}\": 1, \"id\": "), 1));
        error_line("a key with no control character", write_at(&file, &fresh), &format!("harness: error: the ticket file is refused: unknown key `{shown}`"));
    }
    let good = put(&t.0, "in/ticket.json", &base);
    passed("the good ticket after the refused ones", check_at(&good, &lock, None), "ac-lock: unchanged ticket=ac-t1");
}

/// Criterion 12: each flag-shape fault prints the usage line and exits 2 with stdout empty; nothing is
/// made. `harness ticket` with no sub-verb ends its usage line with the verb.
#[test]
fn ac_lock_usage_and_the_ticket_usage_line() {
    let c = case(&ONE_TWO);
    let (t, l, p) = (c.ticket.to_str().unwrap(), c.lock.to_str().unwrap(), c.pcp.to_str().unwrap());
    let fresh = c.t.0.join("logs/fresh.ac-lock");
    let f = fresh.to_str().unwrap();
    let logs = c.t.0.join("logs").display().to_string();
    let dotdot = format!("{logs}/../ac-t1.ac-lock");
    let link_dir = c.t.0.join("link-dir");
    std::os::unix::fs::symlink(c.t.0.join("in"), &link_dir).unwrap();
    let alias = link_dir.join("ticket.json").display().to_string();
    let usage = |name: &str, args: &[&str]| {
        let o = run_raw(args);
        assert_eq!(o.code, 2, "{name}: stdout {:?} stderr {:?}", o.stdout, o.stderr);
        assert_eq!(o.stdout, "", "{name}: nothing on stdout");
        assert_eq!(o.stderr, format!("{USAGE}\n"), "{name}");
    };
    usage("no mode", &[t]);
    usage("both --write and --check", &[t, "--write", f, "--check", l]);
    usage("--pcp with --write", &[t, "--write", f, "--pcp", p]);
    usage("a relative lock path", &[t, "--write", "logs/ac-t1.ac-lock"]);
    usage("a relative pcp path", &[t, "--check", l, "--pcp", "logs/ac-t1.pcp"]);
    usage("a lock path with a .. part", &[t, "--write", &dotdot]);
    usage("a pcp path with a .. part", &[t, "--check", l, "--pcp", &dotdot]);
    usage("--write twice", &[t, "--write", f, "--write", p]);
    usage("--check twice", &[t, "--check", l, "--check", f]);
    usage("--pcp twice", &[t, "--check", l, "--pcp", p, "--pcp", p]);
    usage("an unknown flag", &[t, "--check", l, "--force"]);
    usage("an equals form", &[t, &format!("--check={l}")]);
    usage("a flag with no value", &[t, "--write"]);
    usage("a value that is a flag", &[t, "--check", "--pcp"]);
    usage("two ticket files", &[t, t, "--check", l]);
    usage("no ticket file", &["--check", l]);
    usage("the lock path is the ticket file, --write", &[t, "--write", t]);
    usage("the lock path is the ticket file, --check", &[t, "--check", t]);
    usage("the lock path is the ticket file through a symbolic link, --check", &[&alias, "--check", t]);
    usage("--pcp is the lock path", &[t, "--check", l, "--pcp", l]);
    usage("--pcp is the ticket file", &[t, "--check", l, "--pcp", t]);
    usage("--pcp is the ticket file through a symbolic link", &[t, "--check", l, "--pcp", &alias]);
    usage("no arguments", &[]);
    assert!(!fresh.exists() && !part_of(&fresh).exists(), "no usage error makes a lock or a .part");
    assert!(!c.lock.exists(), "no usage error makes a lock");

    // Planted twins: each fault removed, the same flags run.
    passed("--write", write(&c), &format!("ac-lock: written ticket=ac-t1 ac_sha256={H_ONE_TWO}"));
    unchanged(check(&c));
    put(&c.t.0, "logs/ac-t1.pcp", pcp_bytes(H_ONE_TWO, H_ONE_TWO_THREE));
    passed("--check with --pcp on an unchanged AC", check_pcp_at(&c, &c.pcp), "ac-lock: unchanged ticket=ac-t1");

    // `harness ticket` with no sub-verb prints the ticket usage line, which ends with this verb.
    let o = Command::new(BIN).args(["ticket"]).stdin(Stdio::null()).output().unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(o.stdout.is_empty(), "stdout {:?}", String::from_utf8_lossy(&o.stdout));
    let e = String::from_utf8(o.stderr).unwrap();
    assert_eq!(e.lines().count(), 1, "one usage line: {e}");
    let e = e.trim_end_matches('\n');
    assert!(e.starts_with("usage: harness ticket intake <ticket-file> "), "{e}");
    assert!(e.ends_with(TICKET_USAGE_END), "{e}");
    assert_eq!(TICKET_USAGE_END, format!(" | ticket {}", USAGE.strip_prefix("usage: harness ticket ").unwrap()), "the ticket usage line ends with this verb's usage line");
}

/// Criterion 13: `docs/ac-lock.md` holds the contract: the usage line byte-equal, every refusal token of
/// criteria 4 to 11, the hash rule and its example, the pcp keys and the approval form, the rules the doc
/// must state, and a Not covered section that names the bw calls. The verb is wired: `cli.rs` names
/// `ac-lock` on at least 2 lines, and the module names every token the tests refuse with.
#[test]
fn ac_lock_doc_holds_the_contract() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let doc = fs::read_to_string(root.join("docs/ac-lock.md")).expect("the doc is committed");
    assert!(doc.lines().any(|l| l == USAGE), "the doc holds the usage line byte-equal");

    let tokens = [
        "ac-changed",
        "no-pcp",
        "pcp-ticket",
        "pcp-approval",
        "pcp-old",
        "pcp-new",
        "no-lock",
        "lock-not-regular",
        "lock-ticket",
        "lock-shape",
        "pcp-not-regular",
        "pcp-shape",
        "lock-exists",
        "lock-part-exists",
        "ticket-id",
    ];
    let src = fs::read_to_string(root.join("core/rust/harness/src/ac_lock.rs")).expect("ac_lock.rs is committed");
    for token in tokens {
        assert!(doc.contains(&format!("`{token}`")), "the doc names the token {token}");
        assert!(src.contains(&format!("\"{token}\"")), "the module names the token {token}");
    }
    for needle in [
        "harness: ac-lock refused: <token>",
        "ac-changed ticket=<id> locked=<hex> now=<hex>",
        "ac-lock: written ticket=<id> ac_sha256=<hex>",
        "ac-lock: unchanged ticket=<id>",
        "ac-lock: changed-approved ticket=<id> pcp=<approved_by> now=<hex>",
        // The hash rule and the example.
        "byte length in decimal",
        "one LF",
        "No Unicode normalisation, no trimming",
        "[\"one\",\"two\"]",
        H_ONE_TWO,
        // The pcp keys and the approval form.
        "ticket=<id>",
        "approved_by=WAITING-<n>",
        "old_ac_sha256=<hex>",
        "new_ac_sha256=<hex>",
        "1 to 9 digits",
        // The rules the doc must state.
        "never reads the pcp file",
        "ask ledger",
        "WAITING-464",
        "self-asserted deviation",
        "original lock hash",
        "replaces the first record",
        "every non-zero exit",
        "4096",
        "O_CREAT|O_EXCL",
        "create-only",
        "- `0`:",
        "- `1`:",
        "- `2`:",
        // The doc it names beside the ticket contract (round 3, note 3).
        "docs/plan-size.md",
    ] {
        assert!(doc.contains(needle), "the doc holds {needle}");
    }

    let (_, not_covered) = doc.split_once("## Not covered").expect("the doc has a Not covered section");
    for call in ["bw start", "bw seat", "bw seat --continue", "bw helper", "bw gate", "bw update-base", "bw finish", "pin list"] {
        assert!(not_covered.contains(call), "Not covered names {call}");
    }

    let cli = fs::read_to_string(root.join("core/rust/harness/src/cli.rs")).expect("cli.rs is committed");
    let named = cli.lines().filter(|l| l.contains("ac-lock")).count();
    assert!(named >= 2, "cli.rs names ac-lock on {named} lines");
    assert!(cli.contains(TICKET_USAGE_END), "the ticket usage line of cli.rs ends with the verb");
}

// ---- round 5: the setup lines written out exactly, the standard streams, and the exit 2 list of the
// doc against the list of the module

/// Does this process ignore file modes (the effective uid is 0)? Found by a probe, not by a library call
/// (the pattern of `scratch_clean_cli.rs`). The arms that need a refused permission are skipped by name
/// when this answers yes.
fn root_runner() -> bool {
    let t = Tmp::new();
    let p = t.0.join("probe");
    fs::write(&p, b"x").unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o000)).unwrap();
    fs::read(&p).is_ok()
}

/// A mode-restoring guard for an arm that lowers the mode of a folder or a file: the temp root must be
/// removable, also when an assertion fails. Make it after the `Tmp` it sits under, so it drops first.
struct Mode(PathBuf, u32);

impl Drop for Mode {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(self.1));
    }
}

/// Runs `harness ticket ac-lock <args>` with the standard streams named in the two flags closed before
/// the verb starts, as a caller leaves them that closed them: `sh -c` runs `exec` on the verb with `>&-`
/// for stdout and `2>&-` for stderr. A closed stream is no pipe to the test, so its text is empty in the
/// answer: nothing can be read there.
fn run_closed(args: &[&str], stdout_closed: bool, stderr_closed: bool) -> Out {
    let mut redirect = String::new();
    if stdout_closed {
        redirect.push_str(" >&-");
    }
    if stderr_closed {
        redirect.push_str(" 2>&-");
    }
    let mut c = Command::new("sh");
    c.arg("-c")
        .arg(format!("exec \"$0\" \"$@\"{redirect}"))
        .arg(BIN)
        .arg("ticket")
        .arg("ac-lock")
        .args(args)
        .stdin(Stdio::null())
        .stdout(if stdout_closed { Stdio::null() } else { Stdio::piped() })
        .stderr(if stderr_closed { Stdio::null() } else { Stdio::piped() });
    finish(c.spawn().unwrap(), &format!("{args:?} with a closed standard stream"))
}

/// Runs `harness ticket ac-lock <args>` with the standard streams named in the two flags set to a
/// socket shut down for writing, so a write to it fails as on a pipe with no reader (EPIPE). Not a pipe: a
/// process that another test is starting can hold a copy of the read end, and the write then succeeds. The
/// shutdown counts for all copies. A broken stream is no pipe to the test, so its text is empty.
fn run_broken(args: &[&str], stdout_broken: bool, stderr_broken: bool) -> Out {
    fn stream(broken: bool) -> Stdio {
        if !broken {
            return Stdio::piped();
        }
        let (stream, _peer) = UnixStream::pair().unwrap();
        stream.shutdown(std::net::Shutdown::Write).unwrap();
        assert_eq!(std::io::Write::write(&mut &stream, b"x").unwrap_err().kind(), std::io::ErrorKind::BrokenPipe);
        Stdio::from(std::os::fd::OwnedFd::from(stream))
    }
    let (out, err) = (stream(stdout_broken), stream(stderr_broken));
    let child = command(args).stdout(out).stderr(err).spawn().unwrap();
    finish(child, &format!("{args:?} with a broken standard stream"))
}

/// Round 5, B1: each setup line of the ticket file, written out exactly: exit 2, stdout empty and one
/// stderr line, in both modes. The kinds of the name, the size cap and a file this user cannot read. The
/// last four arms need a user that file modes stop; under root they are skipped by name. Mutant: change
/// a line, follow no link, drop the size cap or read a file the mode refuses, and an arm turns red.
#[test]
fn ac_lock_setup_errors_of_the_ticket_file_are_exact() {
    let c = case(&ONE_TWO);
    assert_eq!(write(&c).code, 0);
    let fresh = c.t.0.join("logs/fresh.ac-lock");
    let not_plain = "harness: error: the ticket file is missing or not a plain file";
    let missing = c.t.0.join("in/no-such-ticket.json");
    error_line("a missing ticket file, --write", write_at(&missing, &fresh), not_plain);
    error_line("a missing ticket file, --check", check_at(&missing, &c.lock, None), not_plain);
    let folder = c.t.0.join("in/a-folder");
    fs::create_dir(&folder).unwrap();
    error_line("a folder for the ticket file, --write", write_at(&folder, &fresh), not_plain);
    error_line("a folder for the ticket file, --check", check_at(&folder, &c.lock, None), not_plain);
    let fifo = c.t.0.join("in/ticket.fifo");
    assert!(Command::new("mkfifo").arg(&fifo).status().unwrap().success(), "mkfifo made the fifo");
    error_line("a fifo for the ticket file, --write", write_at(&fifo, &fresh), not_plain);
    error_line("a fifo for the ticket file, --check", check_at(&fifo, &c.lock, None), not_plain);
    let dangling = c.t.0.join("in/dangling.json");
    std::os::unix::fs::symlink(c.t.0.join("in/nothing"), &dangling).unwrap();
    error_line("a dangling symbolic link for the ticket file, --write", write_at(&dangling, &fresh), not_plain);
    error_line("a dangling symbolic link for the ticket file, --check", check_at(&dangling, &c.lock, None), not_plain);
    // Planted twin: a symbolic link to a plain file is followed and read.
    let link = c.t.0.join("in/link.json");
    std::os::unix::fs::symlink(&c.ticket, &link).unwrap();
    passed("a symbolic link to the ticket file, --check", check_at(&link, &c.lock, None), "ac-lock: unchanged ticket=ac-t1");

    let too_big = "harness: error: the ticket file is over 1 MiB";
    let over = put(&c.t.0, "in/over.json", vec![b' '; 1024 * 1024 + 1]);
    error_line("a ticket file of 1 MiB and one byte, --write", write_at(&over, &fresh), too_big);
    error_line("a ticket file of 1 MiB and one byte, --check", check_at(&over, &c.lock, None), too_big);
    // Planted twin: exactly 1 MiB is read whole and reaches the strict reader, which refuses it.
    let edge = put(&c.t.0, "in/edge.json", vec![b' '; 1024 * 1024]);
    let o = write_at(&edge, &fresh);
    assert!(o.stderr.starts_with("harness: error: the ticket file is refused: "), "the reader's text follows the prefix: {:?}", o.stderr);
    error("a ticket file of exactly 1 MiB", o);
    assert!(!fresh.exists() && !part_of(&fresh).exists(), "no lock or .part is made while the ticket file is not read");

    if root_runner() {
        eprintln!("skipped: the effective uid is 0 and file modes are ignored");
    } else {
        let unreadable = "harness: error: the ticket file cannot be read";
        let dark = put(&c.t.0, "in/dark.json", ticket_text("ac-t1", &ONE_TWO));
        fs::set_permissions(&dark, fs::Permissions::from_mode(0o000)).unwrap();
        let _m = Mode(dark.clone(), 0o600);
        error_line("a ticket file without read permission, --write", write_at(&dark, &fresh), unreadable);
        error_line("a ticket file without read permission, --check", check_at(&dark, &c.lock, None), unreadable);
        // A parent folder of mode 000 cannot be searched: the lookup of the ticket path fails, the same line.
        let shut = c.t.0.join("in/shut");
        fs::create_dir(&shut).unwrap();
        let inside = put(&shut, "ticket.json", ticket_text("ac-t1", &ONE_TWO));
        fs::set_permissions(&shut, fs::Permissions::from_mode(0o000)).unwrap();
        let _s = Mode(shut.clone(), 0o700);
        error_line("a ticket file under a parent folder of mode 000, --write", write_at(&inside, &fresh), not_plain);
        error_line("a ticket file under a parent folder of mode 000, --check", check_at(&inside, &c.lock, None), not_plain);
    }
    // Planted twin: the good ticket still passes.
    unchanged(check(&c));
}

/// Round 5, B1: the setup lines of `--write` that name the lock and its folder, written out exactly
/// (exit 2, stdout empty, one stderr line, nothing made), and what a folder this user cannot search and a
/// file this user cannot read give at `--check`: the not-regular token of the lock and of the pcp. The
/// arms of a mode need a user that file modes stop; under root they are skipped by name.
#[test]
fn ac_lock_setup_errors_of_the_lock_and_its_folder_are_exact() {
    let t = Tmp::new();
    let ticket = put(&t.0, "in/ticket.json", ticket_text("ac-t1", &ONE_TWO));
    let good_lock = put(&t.0, "logs/ac-t1.ac-lock", lock_bytes("ac-t1", H_ONE_TWO));
    let not_checked = "harness: error: the lock file cannot be checked";
    // A parent that is a plain file: the lookup of the lock name fails, and not because nothing has the name.
    let plain = put(&t.0, "a-file", "x");
    let lock = PathBuf::from(format!("{}/ac-t1.ac-lock", plain.display()));
    error_line("a parent that is a plain file", write_at(&ticket, &lock), not_checked);
    assert_eq!((fs::read_to_string(&plain).unwrap(), part_of(&lock).exists()), ("x".to_string(), false), "the file is left as it was and no .part is made");
    // The same lookup at `--check`: it fails, and does not say a regular file.
    refused("a lock under a parent that is a plain file, --check", check_at(&ticket, &lock, None), "lock-not-regular");
    // Nothing has the lock name, and the folder of the part is missing.
    let nowhere = t.0.join("no-such-dir/ac-t1.ac-lock");
    error_line("a missing parent folder", write_at(&ticket, &nowhere), "harness: error: the folder of the lock file is missing");
    assert!(!t.0.join("no-such-dir").exists(), "the folder is not made");

    if root_runner() {
        eprintln!("skipped: the effective uid is 0 and file modes are ignored");
        return;
    }
    // A parent folder of mode 000 cannot be searched: the lookup itself fails.
    let shut = t.0.join("shut");
    fs::create_dir(&shut).unwrap();
    fs::set_permissions(&shut, fs::Permissions::from_mode(0o000)).unwrap();
    let _m = Mode(shut.clone(), 0o700);
    error_line("a parent folder of mode 000, --write", write_at(&ticket, &shut.join("ac-t1.ac-lock")), not_checked);
    refused("a lock under a parent folder of mode 000, --check", check_at(&ticket, &shut.join("ac-t1.ac-lock"), None), "lock-not-regular");
    let three = put(&t.0, "in/three.json", ticket_text("ac-t1", &one_two_three()));
    refused("a pcp under a parent folder of mode 000, --check", check_at(&three, &good_lock, Some(&shut.join("ac-t1.pcp"))), "pcp-not-regular");
    // A regular file of mode 000 cannot be opened: the same two tokens.
    let dark_lock = put(&t.0, "logs/dark.ac-lock", lock_bytes("ac-t1", H_ONE_TWO));
    fs::set_permissions(&dark_lock, fs::Permissions::from_mode(0o000)).unwrap();
    let _d = Mode(dark_lock.clone(), 0o600);
    refused("a lock file without read permission, --check", check_at(&ticket, &dark_lock, None), "lock-not-regular");
    let dark_pcp = put(&t.0, "logs/dark.pcp", pcp_bytes(H_ONE_TWO, H_ONE_TWO_THREE));
    fs::set_permissions(&dark_pcp, fs::Permissions::from_mode(0o000)).unwrap();
    let _e = Mode(dark_pcp.clone(), 0o600);
    refused("a pcp file without read permission, --check", check_at(&three, &good_lock, Some(&dark_pcp)), "pcp-not-regular");
    // Planted twins: with read permission back, the same lock passes and the same pcp approves.
    for dark in [&dark_lock, &dark_pcp] {
        fs::set_permissions(dark, fs::Permissions::from_mode(0o600)).unwrap();
    }
    passed("the same lock with read permission, --check", check_at(&ticket, &dark_lock, None), "ac-lock: unchanged ticket=ac-t1");
    passed("the same pcp with read permission, --check", check_at(&three, &good_lock, Some(&dark_pcp)), &format!("ac-lock: changed-approved ticket=ac-t1 pcp=WAITING-42 now={H_ONE_TWO_THREE}"));
    // A folder without write permission: the lookup finds nothing, and the part cannot be made.
    let read_only = t.0.join("read-only");
    fs::create_dir(&read_only).unwrap();
    fs::set_permissions(&read_only, fs::Permissions::from_mode(0o500)).unwrap();
    let _r = Mode(read_only.clone(), 0o700);
    let lock = read_only.join("ac-t1.ac-lock");
    error_line("a lock folder without write permission, --write", write_at(&ticket, &lock), "harness: error: the lock file cannot be written");
    assert!(!lock.exists() && !part_of(&lock).exists(), "no lock or .part is made");
    // Planted twin: the same folder with write permission writes.
    fs::set_permissions(&read_only, fs::Permissions::from_mode(0o700)).unwrap();
    passed("the same folder with write permission, --write", write_at(&ticket, &lock), &format!("ac-lock: written ticket=ac-t1 ac_sha256={H_ONE_TWO}"));
    assert_eq!((fs::read(&lock).unwrap(), part_of(&lock).exists()), (lock_bytes("ac-t1", H_ONE_TWO), false), "the lock is whole and no .part remains");
}

/// Round 5, B3: a stdout that is closed before the verb starts is no error. Round 6, B1: it changes no
/// exit code. Only a pass prints no line, and exit 0 stays: written, unchanged and changed-approved. A
/// refusal still exits 1 with its stderr line, and a usage error and a setup error still exit 2 with
/// theirs. At `--write` the lock is made whole: the line it cannot print lands in no file.
#[test]
fn ac_lock_a_closed_stdout_is_no_error() {
    let c = case(&ONE_TWO);
    let (t, l) = (c.ticket.to_str().unwrap(), c.lock.to_str().unwrap());
    let good = lock_bytes("ac-t1", H_ONE_TWO);
    // Planted twin: a refusal prints nothing on stdout, so it still exits 1 and says it on stderr.
    let o = run_closed(&[t, "--check", l], true, false);
    assert_eq!((o.code, o.stderr.as_str()), (1, "harness: ac-lock refused: no-lock\n"), "a refusal with stdout closed still says it on stderr");
    // Round 6, B1: a usage error and a setup error keep exit 2, an empty stdout and their stderr line.
    let usage = run_closed(&[t, "--write"], true, false);
    assert_eq!((usage.code, usage.stdout.as_str()), (2, ""), "a usage error with stdout closed");
    assert_eq!(usage.stderr, format!("{USAGE}\n"), "a usage error with stdout closed: the usage line");
    let missing = c.t.0.join("in/no-such-ticket.json");
    error_line("a setup error with stdout closed", run_closed(&[missing.to_str().unwrap(), "--check", l], true, false), "harness: error: the ticket file is missing or not a plain file");
    let o = run_closed(&[t, "--write", l], true, false);
    assert_eq!((o.code, o.stdout.as_str(), o.stderr.as_str()), (0, "", ""), "--write with stdout closed");
    assert_eq!((fs::read(&c.lock).unwrap(), part_of(&c.lock).exists()), (good, false), "the lock is made whole, with no stdout line in it, and no .part remains");
    let o = run_closed(&[t, "--check", l], true, false);
    assert_eq!((o.code, o.stdout.as_str(), o.stderr.as_str()), (0, "", ""), "--check with stdout closed");
    // Round 6, B1: a changed AC is still refused with its line, and the third pass is exit 0 with no
    // line too.
    set_ac(&c, &one_two_three());
    refused(
        "the ac-changed refusal with stdout closed",
        run_closed(&[t, "--check", l], true, false),
        &format!("ac-changed ticket=ac-t1 locked={H_ONE_TWO} now={H_ONE_TWO_THREE}"),
    );
    put(&c.t.0, "logs/ac-t1.pcp", pcp_bytes(H_ONE_TWO, H_ONE_TWO_THREE));
    let o = run_closed(&[t, "--check", l, "--pcp", c.pcp.to_str().unwrap()], true, false);
    assert_eq!((o.code, o.stdout.as_str(), o.stderr.as_str()), (0, "", ""), "changed-approved with stdout closed");
    assert_eq!((fs::read(&c.lock).unwrap(), fs::read(&c.pcp).unwrap()), (lock_bytes("ac-t1", H_ONE_TWO), pcp_bytes(H_ONE_TWO, H_ONE_TWO_THREE)), "the pass writes nothing");
}

/// Round 5: a stderr that is closed before the verb starts is no error either. The refusal line, the
/// usage line and an error line are lost, and each exit code stays.
#[test]
fn ac_lock_a_closed_stderr_keeps_the_exit_code() {
    let c = case(&ONE_TWO);
    let (t, l) = (c.ticket.to_str().unwrap(), c.lock.to_str().unwrap());
    let missing = c.t.0.join("in/no-such-ticket.json");
    let lost = |name: &str, o: Out, code: i32| {
        assert_eq!((o.code, o.stdout.as_str()), (code, ""), "{name}: the exit code with stderr closed");
    };
    lost("a refusal with stderr closed", run_closed(&[t, "--check", l], false, true), 1);
    assert!(!c.lock.exists(), "the refusal (no lock) made none");
    lost("a usage error with stderr closed", run_closed(&[t, "--write"], false, true), 2);
    lost("a setup error with stderr closed", run_closed(&[missing.to_str().unwrap(), "--check", l], false, true), 2);
    // Planted twin: a pass with stderr closed still prints its whole stdout line.
    assert_eq!(write(&c).code, 0, "the lock for the twin");
    let o = run_closed(&[t, "--check", l], false, true);
    assert_eq!((o.code, o.stdout.as_str(), o.stderr.as_str()), (0, "ac-lock: unchanged ticket=ac-t1\n", ""), "--check with stderr closed");
}

/// Round 5, B1: a standard stream that exists but cannot be written to, a socket shut down for
/// writing before the verb starts. A stdout line that cannot be written is a setup error: exit 2, `harness:
/// error: stdout cannot be written`; the verdict was made before its line, so at `--write` the lock is
/// made and the part removed, and at `--check` nothing was written. A stderr line that cannot be written
/// ends the process with the exit 101 of a Rust panic, for a refusal, a usage error and a setup error
/// alike: non-zero, so a refusal for a caller.
#[test]
fn ac_lock_a_standard_stream_that_cannot_be_written() {
    let c = case(&ONE_TWO);
    let (t, l) = (c.ticket.to_str().unwrap(), c.lock.to_str().unwrap());
    let good = lock_bytes("ac-t1", H_ONE_TWO);
    let line = "harness: error: stdout cannot be written";
    error_line("--write, stdout cannot be written", run_broken(&[t, "--write", l], true, false), line);
    assert_eq!((fs::read(&c.lock).unwrap(), part_of(&c.lock).exists()), (good.clone(), false), "the verdict was made before its line: the lock is whole and no .part remains");
    error_line("--check, stdout cannot be written", run_broken(&[t, "--check", l], true, false), line);
    assert_eq!(fs::read(&c.lock).unwrap(), good, "--check writes nothing");
    // Planted twin: a refusal prints nothing on stdout, so a broken stdout changes nothing there.
    refused("a refusal with a broken stdout", run_broken(&[t, "--write", l], true, false), "lock-exists");

    // stderr cannot be written: the exit of a Rust panic, and nothing on stdout.
    let nowhere = c.t.0.join("logs/no-such.ac-lock");
    let missing = c.t.0.join("in/no-such-ticket.json");
    let panicked = |name: &str, args: &[&str]| {
        let o = run_broken(args, false, true);
        assert_eq!((o.code, o.stdout.as_str()), (101, ""), "{name} with a stderr that cannot be written");
    };
    panicked("a refusal", &[t, "--check", nowhere.to_str().unwrap()]);
    panicked("a usage error", &[t, "--write"]);
    panicked("a setup error", &[missing.to_str().unwrap(), "--check", l]);
}

/// Round 5, B1: the first of the two exit 2 lines of this verb that are not the verb's own (the second is
/// the line of `cli.rs` on a platform that is not Unix). The binary refuses an argument that is not
/// valid UTF-8 before any verb runs (`main.rs`): exit 2, stdout empty and one stderr line naming the
/// 1-based position of the argument, counted from the first one after the program name, and never the bad
/// bytes. That code is outside the scope of this ticket, so this arm pins and does not break it.
#[test]
fn ac_lock_an_argument_that_is_not_utf8_is_refused_by_the_binary() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    let c = case(&ONE_TWO);
    // The ticket path is the bad argument: position 3, after `ticket` and `ac-lock`.
    let mut cmd = Command::new(BIN);
    cmd.args(["ticket", "ac-lock"]).arg(OsString::from_vec(vec![0xFF, 0xFE])).args(["--check", c.lock.to_str().unwrap()]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let o = finish(cmd.spawn().unwrap(), "an argument that is not UTF-8");
    error_line("a ticket path that is not UTF-8", o, "harness: error: argument 3 is not valid UTF-8");
    assert!(!c.lock.exists(), "no lock is made");
}

/// Round 5, B1: the exit 2 list of the doc is the list of the module. Every string literal of a code line
/// of `ac_lock.rs` that starts a `harness: error: ` line of the verb's own is one of the nine lines
/// below, and each of the nine is a numbered line of the doc's list. So a tenth setup line in the module,
/// or one dropped from the doc, turns this red. The doc also says what the round asked for: which exit 2
/// paths leave the lock made and the two exit 2 lines that are not the verb's (B1), that the part is
/// removed once (B2), and what a closed standard stream does (B3). Round 6 and round 7 add their text
/// findings. The doc holds the words that replaced each false sentence, and neither the doc nor the module
/// holds that sentence again: a closed stdout changes no exit code, and only a pass prints no line (round
/// 6, B1); a link on the name fails the open, the open and the read wait on no fifo, and an open or read
/// error is the not-regular token (round 6, B2; round 7, B1).
#[test]
fn ac_lock_doc_exit_2_list_is_the_module_list() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let (doc, src) = (
        fs::read_to_string(root.join("docs/ac-lock.md")).expect("the doc is committed"),
        fs::read_to_string(root.join("core/rust/harness/src/ac_lock.rs")).expect("ac_lock.rs is committed"),
    );
    // (the literal of the module, `<what>` as the doc spells it)
    let setup: [(&str, &str); 9] = [
        ("the ticket file is missing or not a plain file", "the ticket file is missing or not a plain file"),
        ("the ticket file cannot be read", "the ticket file cannot be read"),
        ("the ticket file is over 1 MiB", "the ticket file is over 1 MiB"),
        ("the ticket file is refused: {e}", "the ticket file is refused: <text>"),
        ("the lock file cannot be checked", "the lock file cannot be checked"),
        ("the folder of the lock file is missing", "the folder of the lock file is missing"),
        ("the lock file cannot be written", "the lock file cannot be written"),
        ("the lock file is written but its part file cannot be removed", "the lock file is written but its part file cannot be removed"),
        ("stdout cannot be written", "stdout cannot be written"),
    ];
    assert!(doc.contains("`harness: error: <what>`"), "the doc says a setup error prints the prefix and a <what>");
    for (n, (literal, what)) in setup.iter().enumerate() {
        assert!(src.contains(&format!("\"{literal}\"")), "the module holds the setup line {literal}");
        assert!(doc.contains(&format!("\n{}. `{what}`", n + 1)), "the doc lists the setup line {what} as number {}", n + 1);
    }
    // Every string literal of a code line of the module that starts such a line is one of the nine.
    // Comment lines are left out. A literal is taken to end at the next double quote of its line, so a
    // literal with an escaped quote would be cut; no message may be spelled after one on a line.
    let starts = ["the ticket file", "the lock file", "the folder of the lock file", "stdout cannot"];
    let mut in_module: Vec<&str> = Vec::new();
    for line in src.lines().map(str::trim_start) {
        if line.starts_with("//") {
            continue;
        }
        let mut rest = line;
        while let Some((_, after)) = rest.split_once('"') {
            let Some((literal, tail)) = after.split_once('"') else { break };
            if starts.iter().any(|p| literal.starts_with(p)) {
                in_module.push(literal);
            }
            rest = tail;
        }
    }
    let mut listed: Vec<&str> = setup.iter().map(|(literal, _)| *literal).collect();
    in_module.sort_unstable();
    in_module.dedup();
    listed.sort_unstable();
    assert_eq!(in_module, listed, "the setup lines of the module are the nine of the doc, and no other");

    // B1: which exit 2 paths leave the lock made, and the two exit 2 lines that are not the verb's.
    for needle in ["The lock is made on two of the nine", "on 8, and the part stays; on 9, and the part is"] {
        assert!(doc.contains(needle), "the doc holds {needle}");
    }
    // Those two are the binary's (`main.rs`) and the command line's (`cli.rs`): the doc quotes each as its source spells it.
    let (binary, cli) = (
        fs::read_to_string(root.join("core/rust/harness/src/main.rs")).expect("main.rs is committed"),
        fs::read_to_string(root.join("core/rust/harness/src/cli.rs")).expect("cli.rs is committed"),
    );
    assert!(binary.contains("\"harness: error: argument {} is not valid UTF-8\""), "main.rs refuses an argument that is not UTF-8 with this line");
    assert!(cli.contains("\"ticket ac-lock is not available on this platform\""), "cli.rs answers the verb on a platform that is not Unix with this line");
    for line in ["`harness: error: argument <n> is not valid UTF-8`", "`harness: error: ticket ac-lock is not available on this platform`"] {
        assert!(doc.contains(line), "the doc holds {line}");
    }
    // B2: the part is removed once, and a failed removal after a made link is not retried.
    for needle in ["removed once, on every path, and never a", "second time", "not say so"] {
        assert!(doc.contains(needle), "the doc holds {needle}");
    }
    // B3: a closed standard stream, and one that cannot be written.
    for needle in ["## Standard streams", "closed before the verb starts", "each exit code stays", "exit 101"] {
        assert!(doc.contains(needle), "the doc holds {needle}");
    }
    // Round 6, B1: a closed stdout changes no exit code. Only a pass (exit 0) prints no line; a refusal,
    // a usage error and a setup error keep their exit code and their stderr line.
    for needle in [
        "the exit code is unchanged, and a pass (exit 0) prints no line",
        "error still exits 2 with its line",
        "nothing tells unchanged from changed-approved",
        "prints no line and keeps its exit 0",
    ] {
        assert!(doc.contains(needle), "the doc holds {needle}");
    }
    // The sentence B1 replaces, that the verb exits 0 with stdout closed, is in neither text again.
    for (name, text) in [("the doc", &doc), ("the module", &src)] {
        for old in ["exits 0 and prints nothing", "exits 0 with no line", "gives exit 0 with no line"] {
            assert!(!text.contains(old), "{name} holds a sentence of round 5 again: {old}");
        }
    }
    // Round 6, B2 and round 7, B1: a link on the name fails the open, the open and the read wait on no
    // fifo, and an open or read error is the not-regular token. Round 7 replaces the sentences on single
    // fifo states with that rule: one of them said that what a writer puts in a fifo is judged like the
    // bytes of a file, which holds only after the writer closed (the unit test of the module plants both).
    for needle in ["a link on the name fails the open", "neither the open nor the read waits on a fifo", "an open or a read that fails"] {
        assert!(doc.contains(needle), "the doc holds {needle}");
    }
    for needle in ["follows no link on the name and waits on no fifo", "error is `not_regular`"] {
        assert!(src.contains(needle), "the module holds {needle}");
    }
    // The sentences that said more, in neither text again: a link and a fifo fail the open alike (round 5);
    // what a writer puts in a fifo is read or judged like the bytes of a file (round 6).
    for (name, text) in [("the doc", &doc), ("the module", &src)] {
        for old in [
            "a fifo swapped in after the lookup fails",
            "so a link or a fifo swapped",
            "judged like those of a file",
            "read like the bytes of a file",
            "judged like the bytes of a file",
        ] {
            assert!(!text.contains(old), "{name} holds a sentence of an earlier round again: {old}");
        }
    }
}

/// Round 6, N1: the part is removed once. The end where a second removal matters, the link made and the
/// removal failed, no run of the binary can plant without a race: a second removal that worked would
/// delete the part the verb just said stays, and no output would tell. So the source is read. The code
/// lines of `ac_lock.rs` name `remove_file` once, and on a line inside `write_lock`. The unit test of the
/// module judges what `settled` answers for the results it is given; the doc test holds the sentence of
/// the doc. Mutant: put the second remove back after `settled`, in `write_lock` or in a helper of its
/// own, and this test turns red.
#[test]
fn ac_lock_the_part_is_removed_once() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let src = fs::read_to_string(root.join("core/rust/harness/src/ac_lock.rs")).expect("ac_lock.rs is committed");
    let lines: Vec<&str> = src.lines().collect();
    // The 1-based lines of the code that name `remove_file`, each use counted. A comment line may name it.
    let mut uses: Vec<usize> = Vec::new();
    for (n, l) in lines.iter().enumerate() {
        if l.trim_start().starts_with("//") {
            continue;
        }
        for _ in 0..l.matches("remove_file").count() {
            uses.push(n + 1);
        }
    }
    assert_eq!(uses.len(), 1, "ac_lock.rs names remove_file on the lines {uses:?}, once expected");
    let at = |head: &str| lines.iter().position(|l| l.starts_with(head)).unwrap_or_else(|| panic!("{head} is in the module"));
    let (from, to) = (at("fn write_lock("), at("fn settled("));
    assert!(from < uses[0] && uses[0] <= to, "the one removal, on line {}, is inside write_lock", uses[0]);
}
