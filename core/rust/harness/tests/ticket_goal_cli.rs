//! Process-level tests of the goal step of `harness ticket intake --goal-store <file> [--goal-before <file>]` (the ticket side of the
//! goal store, `docs/goal.md`). Each test builds its own temp folder, a scratch git repo and a goal store through the real `goal add`,
//! `close` and `reword` verbs, then runs the real binary. The privacy list is injected on the child only; no test reads a list variable
//! or path. Refusals are pinned as one exact stderr line and an empty stdout, and no line ever names the store, the before-list or a folder.
#![cfg(unix)]
mod lock_queue;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_harness");
/// A synthetic deny word: the ONLY entry of the injected list. No clean fixture may contain it.
const DENY: &str = "zzdenyzz";
/// A synthetic word that is clean under `DENY`, so a stored row may hold it, and is a deny word under its own list.
const LATE_DENY: &str = "zqlatezq";
static SEQ: AtomicUsize = AtomicUsize::new(0);

const REPO_ID: &str = "scratch-1";
const T0: &str = "2026-11-26T23:49:00Z";
const T1: &str = "2026-11-27T01:16:00Z";
const T2: &str = "2026-11-27T02:00:00Z";
const PTR: &str = "pr:owner/repo#7";
const PTR2: &str = "pr:owner/repo#9";

const REFUSED: &str = "harness: ticket refused: ";
const NO_LIST: &str = "no privacy list configured: an unscanned store is never read";
const NO_STORE: &str = "the goal store does not exist";
const NOT_REGULAR: &str = "the goal store is not a regular file";
const CANNOT_OPEN: &str = "the goal store cannot be opened";
const SAME_FILE: &str = "harness: error: --goal-store and --goal-before must not name the same file";
const CHANGED: &str = "harness: ticket refused: goal: changed since the before-list";

/// The ticket JSON as ordered (key, raw JSON value) pairs: the eleven keys, then `extra`. A key of `extra` that is one of the eleven
/// replaces that key's value in place, so a ticket differs from the control in one field.
fn body(id: &str, extra: &[(&str, &str)]) -> String {
    let mut pairs: Vec<(&str, String)> = vec![
        ("id", format!("\"{id}\"")),
        ("repo_id", format!("\"{REPO_ID}\"")),
        ("title", "\"A title\"".to_string()),
        ("group", "\"grp\"".to_string()),
        ("size", "\"M\"".to_string()),
        ("objective", "\"An objective\"".to_string()),
        ("acceptance_criteria", "[\"one\"]".to_string()),
        ("dependencies", "[]".to_string()),
        ("risk", "\"normal\"".to_string()),
        ("owner_role", "\"execution_verification\"".to_string()),
        ("evidence_links", "[]".to_string()),
    ];
    for (k, v) in extra {
        match pairs.iter_mut().find(|(name, _)| name == k) {
            Some(slot) => slot.1 = v.to_string(),
            None => pairs.push((k, v.to_string())),
        }
    }
    let fields: Vec<String> = pairs.iter().map(|(k, v)| format!("\"{k}\":{v}")).collect();
    format!("{{{}}}", fields.join(","))
}

/// One ticket file, with its closing newline: `id` is the id inside the JSON, `name` its file name.
fn ticket_bytes(id: &str, extra: &[(&str, &str)]) -> Vec<u8> {
    format!("{}\n", body(id, extra)).into_bytes()
}

fn s(v: &str) -> String {
    v.to_string()
}

fn ss(p: &Path) -> String {
    p.to_str().unwrap().to_string()
}

struct Fx {
    root: PathBuf,
    repo: PathBuf,
    head: String,
    /// The goal store, created once by hand as an empty file (no verb may create it).
    store: PathBuf,
}

impl Drop for Fx {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.store, fs::Permissions::from_mode(0o644));
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let mut c = Command::new("git");
    let contact = format!("user.email=t{}scratch", '@');
    c.arg("-C").arg(dir).args(["-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false", "-c", "user.name=t", "-c", contact.as_str()]).args(args);
    for k in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR"] {
        c.env_remove(k);
    }
    let out = c.stdin(Stdio::null()).output().unwrap();
    assert!(out.status.success(), "scratch git call failed");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

impl Fx {
    /// A temp folder with a scratch repo of one commit and an empty store.
    fn new() -> Fx {
        let p = std::env::temp_dir().join(format!("hgoal-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::SeqCst)));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        let root = p.canonicalize().unwrap();
        let repo = root.join("repo");
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        for (k, v) in [("maintenance.auto", "false"), ("gc.auto", "0"), ("gc.autoDetach", "false")] {
            git(&repo, &["config", k, v]);
        }
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "first"]);
        let head = git(&repo, &["rev-parse", "HEAD"]);
        let store = root.join("goal.jsonl");
        fs::write(&store, "").unwrap();
        Fx { root, repo, head, store }
    }

    fn file(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let f = self.root.join(name);
        fs::write(&f, bytes).unwrap();
        f
    }

    fn ticket(&self, name: &str, id: &str, extra: &[(&str, &str)]) -> PathBuf {
        self.file(name, ticket_bytes(id, extra))
    }

    /// A ticket under the goal `goal`.
    fn under(&self, name: &str, id: &str, goal: &str) -> PathBuf {
        self.ticket(name, id, &[("goal", &format!("\"{goal}\""))])
    }

    fn ok_line(&self, id: &str) -> String {
        format!("ticket={id} repo_id={REPO_ID} head={}\n", self.head)
    }
}

/// The child with no config, list or repo-redirecting name inherited: inputs arrive as flags or an explicit `.env`.
fn bare() -> Command {
    let mut c = Command::new(BIN);
    for k in ["HARNESS_CONFIG", "HARNESS_PRIVACY_LIST", "HARNESS_PRIVACY_OLD_LIST", "HARNESS_PRIVACY_LIST_SECRET", "GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR"] {
        c.env_remove(k);
    }
    c.stdin(Stdio::null());
    c
}

fn run(args: &[String]) -> Output {
    let mut c = bare();
    c.args(args).env("HARNESS_PRIVACY_LIST_SECRET", DENY).output().unwrap()
}

fn run_with(args: &[String], list: &str) -> Output {
    let mut c = bare();
    c.args(args).env("HARNESS_PRIVACY_LIST_SECRET", list).output().unwrap()
}

/// The child with no privacy list at all.
fn run_no_list(args: &[String]) -> Output {
    bare().args(args).output().unwrap()
}

fn code(o: &Output) -> i32 {
    o.status.code().unwrap_or(-1)
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).to_string()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).to_string()
}

/// The number of times the text holds `needle`.
fn count(text: &str, needle: &str) -> usize {
    text.matches(needle).count()
}

/// Exit 2, one exact stderr line, nothing on stdout.
fn refused2(o: &Output, line: &str) {
    assert_eq!(code(o), 2, "stderr: {}", err(o));
    assert!(out(o).is_empty(), "stdout must be empty: {}", out(o));
    assert_eq!(err(o), format!("{line}\n"), "stderr must be one exact line");
}

/// Exit 1, one exact stderr line, nothing on stdout.
fn refused1(o: &Output, line: &str) {
    assert_eq!(code(o), 1, "stderr: {}", err(o));
    assert!(out(o).is_empty(), "stdout must be empty: {}", out(o));
    assert_eq!(err(o), format!("{line}\n"), "stderr must be one exact line");
}

/// Exit 0, the ok line of `id` on stdout, nothing on stderr.
fn accepted(fx: &Fx, o: &Output, id: &str) {
    assert_eq!(code(o), 0, "stderr: {}", err(o));
    assert_eq!(out(o), fx.ok_line(id));
    assert!(err(o).is_empty());
}

/// The goal flags of one intake: `--goal-store`, plus `--goal-before` when `before` is given.
fn goal_flags(store: impl AsRef<Path>, before: Option<&Path>) -> Vec<String> {
    let mut a = vec![s("--goal-store"), ss(store.as_ref())];
    if let Some(b) = before {
        a.push(s("--goal-before"));
        a.push(ss(b));
    }
    a
}

/// Run intake on `ticket` with the repo map, then `more`.
fn intake(fx: &Fx, ticket: &Path, more: &[String]) -> Output {
    let mut a: Vec<String> = vec![s("ticket"), s("intake"), ss(ticket), s("--repo-map"), format!("{REPO_ID}={}", fx.repo.display())];
    a.extend_from_slice(more);
    run(&a)
}

fn add_args(store: &Path, id: &str, at: &str, title: &str, done: &str) -> Vec<String> {
    vec![s("goal"), s("add"), s("--store"), ss(store), s("--id"), s(id), s("--at"), s(at), s("--by"), s("orch-a"), s("--title"), s(title), s("--done-when"), s(done), s("--source"), s(PTR)]
}

fn close_args(store: &Path, id: &str, at: &str, status: &str, r: &str, reason: &str) -> Vec<String> {
    let mut a = vec![s("goal"), s("close"), s("--store"), ss(store), s("--id"), s(id), s("--at"), s(at), s("--by"), s("orch-a"), s("--status"), s(status)];
    if !r.is_empty() || !reason.is_empty() {
        // an empty value is still a given flag (the pairing is judged on values)
        a.push(s(if reason.is_empty() { "--ref" } else { "--reason" }));
        a.push(s(if reason.is_empty() { r } else { reason }));
    }
    a
}

fn reword_args(store: &Path, id: &str, at: &str, done: &str, reason: &str) -> Vec<String> {
    vec![s("goal"), s("reword"), s("--store"), ss(store), s("--id"), s(id), s("--at"), s(at), s("--by"), s("orch-a"), s("--done-when"), s(done), s("--reason"), s(reason)]
}

fn add(store: &Path, id: &str, at: &str, title: &str) {
    let o = run(&add_args(store, id, at, title, "the line is done"));
    assert_eq!(code(&o), 0, "the add did not store: {}", err(&o));
}

/// A store of three goals (open, met, dropped), built through the binary.
fn three_goals(fx: &Fx) {
    add(&fx.store, "gs-video-1", T0, "video 1 ships");
    add(&fx.store, "gs-harness", T0, "harness runs clean");
    add(&fx.store, "bw-harness-running", T0, "bw keeps a seat running");
    let o = run(&close_args(&fx.store, "gs-harness", T1, "met", PTR2, ""));
    assert_eq!(code(&o), 0, "{}", err(&o));
    let o = run(&close_args(&fx.store, "bw-harness-running", T1, "dropped", "", "folded into the harness goal"));
    assert_eq!(code(&o), 0, "{}", err(&o));
}

/// One planted add row (with its newline) for a hand-written store.
fn planted_add(id: &str, title: &str, done: &str) -> String {
    format!("{{\"op\":\"add\",\"id\":\"{id}\",\"at\":\"{T0}\",\"by\":\"orch-a\",\"title\":\"{title}\",\"done_when\":\"{done}\",\"source\":\"{PTR}\"}}\n")
}

/// A before-list of zero ids.
const EMPTY_BEFORE: &str = "";
/// One before-list line (with its newline).
fn line(id: &str, sha: &str) -> String {
    format!("{id} {sha}\n")
}

/// A second SHA-256 (FIPS 180-4), so that a case does not take the engine's hash on trust. `the_test_hash_matches_two_known_answers` pins it.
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
    assert_eq!(sha256(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    assert_eq!(sha256(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
}

/// The before-list lines of these tests are built from the test hash; the binary must agree with it, or every listed case would be
/// `goal: changed since the before-list`.
#[test]
fn the_engine_hash_is_the_test_hash() {
    let fx = Fx::new();
    let bytes = ticket_bytes("t-1", &[]);
    let t = fx.file("t-1.json", &bytes);
    let before = fx.file("before.txt", line("t-1", &sha256(&bytes)));
    accepted(&fx, &intake(&fx, &t, &goal_flags(&fx.store, Some(&before))), "t-1");
}

/// True when the tests run as root: a mode of 000 is then no bar, and the unreadable cases are skipped, as the other tests do.
fn is_root() -> bool {
    let id = Command::new("id").arg("-u").output().unwrap();
    String::from_utf8_lossy(&id.stdout).trim() == "0"
}

// ---------------------------------------------------------------- criterion 1: the goal key

/// Criterion 1: a goal key is read without `--goal-store`, and the ok line is the one of the same ticket without the key.
#[test]
fn parse_goal() {
    let fx = Fx::new();
    let plain = fx.ticket("plain.json", "T-1", &[]);
    let with = fx.under("with.json", "T-1", "bw-harness-running");
    let base = intake(&fx, &plain, &[]);
    accepted(&fx, &base, "T-1");
    let o = intake(&fx, &with, &[]);
    accepted(&fx, &o, "T-1");
    assert_eq!((code(&o), out(&o), err(&o)), (code(&base), out(&base), err(&base)), "the goal key changes no byte of a run without --goal-store");
    // the same ticket with a store that does not hold its goal: without --goal-store the goal is read and not judged
    let empty_store = fx.file("other-store.jsonl", "");
    let o = intake(&fx, &with, &goal_flags(&empty_store, None));
    assert_eq!(code(&o), 1, "{}", err(&o));
    assert_eq!(err(&o), "harness: ticket refused: goal: unknown\n");
}

/// Criterion 1: each bad goal value, a non-string and the key twice are exit 1 naming `goal` and no value, with a store and without.
#[test]
fn parse_goal_bad_values() {
    let fx = Fx::new();
    add(&fx.store, "gs-video-1", T0, "video 1 ships");
    let long = "a".repeat(65);
    let cases: Vec<(&str, String)> = vec![
        ("empty", s("\"\"")),
        ("upper case", s("\"BW\"")),
        ("a blank", s("\"a b\"")),
        ("dot", s("\".\"")),
        ("two dots", s("\"..\"")),
        ("a slash", s("\"a/b\"")),
        ("65 bytes", format!("\"{long}\"")),
        ("a number", s("5")),
        ("null", s("null")),
        ("an array", s("[\"x\"]")),
        ("an object", s("{}")),
    ];
    // every case is judged, and the failures are reported together, so a red names each case it caught
    let mut red: Vec<String> = Vec::new();
    for (label, raw) in &cases {
        let t = fx.file("bad.json", format!("{}\n", body("T-1", &[("goal", raw)])));
        for (where_, more) in [("no store", vec![]), ("a store", goal_flags(&fx.store, None))] {
            let o = intake(&fx, &t, &more);
            let rule = if raw.starts_with('"') { "must be a plain token" } else { "expected" };
            let e = err(&o);
            let clean = code(&o) == 1 && out(&o).is_empty() && e.lines().count() == 1 && e.starts_with(&format!("{REFUSED}`goal`: {rule}")) && !e.contains("BW") && !e.contains(&long);
            if !clean {
                red.push(format!("{label} ({where_}): exit {}, stdout {:?}, stderr {:?}", code(&o), out(&o), e));
            }
        }
    }
    assert!(red.is_empty(), "a bad goal value was not refused naming `goal`: {red:#?}");
    // 64 bytes is the limit: read without a store, and judged (here unknown) with one
    let ok = fx.under("edge.json", "T-1", &"a".repeat(64));
    accepted(&fx, &intake(&fx, &ok, &[]), "T-1");
    refused1(&intake(&fx, &ok, &goal_flags(&fx.store, None)), "harness: ticket refused: goal: unknown");
    // the key twice: the raw JSON holds it twice (the builder would fold the two into one)
    let once = body("T-1", &[("goal", "\"gs-video-1\"")]);
    let twice = fx.file("twice.json", format!("{}\n", once.replace("\"goal\":\"gs-video-1\"", "\"goal\":\"gs-video-1\",\"goal\":\"gs-video-1\"")));
    assert_eq!(count(&once.replace("\"goal\":\"gs-video-1\"", "\"goal\":\"gs-video-1\",\"goal\":\"gs-video-1\""), "\"goal\":"), 2);
    for more in [vec![], goal_flags(&fx.store, None)] {
        let o = intake(&fx, &twice, &more);
        refused1(&o, "harness: ticket refused: duplicate key `goal`");
    }
}

/// Criterion 1: without `--goal-store` a ticket with no goal key gives byte for byte the base output: the ok line the base printed for
/// it, exit 0 and an empty stderr.
#[test]
fn no_store_base() {
    let fx = Fx::new();
    let t = fx.ticket("t-1.json", "T-1", &[]);
    let o = intake(&fx, &t, &[]);
    assert_eq!(code(&o), 0);
    assert_eq!(out(&o), format!("ticket=T-1 repo_id={REPO_ID} head={}\n", git(&fx.repo, &["rev-parse", "HEAD"])));
    assert!(o.stderr.is_empty());
    // the base refusals are the same: an unknown repo id and an unknown option
    let a = vec![s("ticket"), s("intake"), ss(&t), s("--repo-map"), format!("nope={}", fx.repo.display())];
    refused1(&run(&a), &format!("harness: ticket refused: repo id `{REPO_ID}` is not in the repo map"));
    let a = vec![s("ticket"), s("intake"), ss(&t), s("--repo-map"), format!("{REPO_ID}={}", fx.repo.display()), s("--goal-list")];
    refused2(&run(&a), "harness: error: unknown option");
}

/// The usage line of the ticket verbs names both goal flags.
#[test]
fn usage_names_the_goal_flags() {
    let o = bare().args(["ticket", "intake"]).output().unwrap();
    assert_eq!(code(&o), 2);
    assert!(out(&o).is_empty());
    let e = err(&o);
    assert!(e.starts_with("usage: harness ticket intake <ticket-file> --repo-map <repo_id>=<absolute-dir> [--repo-map ...] [--plan-index <absolute-file>] [--goal-store <absolute-file> [--goal-before <absolute-file>]] | ticket gate "), "stderr: {e}");
}

// ---------------------------------------------------------------- criterion 2: open, closed, unknown

/// Criterion 2: a ticket under an open goal is accepted with the usual line; under a closed goal (met, and dropped) it is exit 1
/// `goal: closed`; under an id not in the store, `goal: unknown`. Each refusal is on stderr with an empty stdout.
#[test]
fn goal_open_closed_unknown() {
    let fx = Fx::new();
    three_goals(&fx);
    let before = fx.file("before.txt", EMPTY_BEFORE);
    let flags = goal_flags(&fx.store, Some(&before));
    accepted(&fx, &intake(&fx, &fx.under("open.json", "T-1", "gs-video-1"), &flags), "T-1");
    for id in ["gs-harness", "bw-harness-running"] {
        let o = intake(&fx, &fx.under("closed.json", "T-1", id), &flags);
        refused1(&o, "harness: ticket refused: goal: closed");
    }
    for id in ["gs-nope", "t-1", "gs-video-2"] {
        let o = intake(&fx, &fx.under("unknown.json", "T-1", id), &flags);
        refused1(&o, "harness: ticket refused: goal: unknown");
    }
    // the store is byte-identical after every call: intake writes nothing
    assert_eq!(fs::read_to_string(&fx.store).unwrap().lines().count(), 5);
}

/// Criterion 2: a store where the open goal was reworded admits a ticket under it; reworded then closed is `goal: closed`.
#[test]
fn reworded() {
    let fx = Fx::new();
    add(&fx.store, "gs-video-1", T0, "video 1 ships");
    let o = run(&reword_args(&fx.store, "gs-video-1", T1, "the first video is published and linked", "the operator asked for a link"));
    assert_eq!(code(&o), 0, "{}", err(&o));
    let t = fx.under("t.json", "T-1", "gs-video-1");
    accepted(&fx, &intake(&fx, &t, &goal_flags(&fx.store, None)), "T-1");
    let o = run(&close_args(&fx.store, "gs-video-1", T2, "met", PTR2, ""));
    assert_eq!(code(&o), 0, "{}", err(&o));
    refused1(&intake(&fx, &t, &goal_flags(&fx.store, None)), "harness: ticket refused: goal: closed");
}

/// A goal value that holds a deny token is exit 1 naming `goal`, never the value, and it is refused before the store is asked.
#[test]
fn a_goal_with_a_privacy_hit_is_refused() {
    let fx = Fx::new();
    add(&fx.store, "gs-video-1", T0, "video 1 ships");
    let id = format!("gs-{DENY}-1");
    let t = fx.under("t.json", "T-1", &id);
    let o = intake(&fx, &t, &goal_flags(&fx.store, None));
    refused1(&o, "harness: ticket refused: goal: privacy hit (deny-token)");
    assert!(!err(&o).contains(DENY), "the value is echoed");
    // the same goal id under a list that does not hold the word is an unknown goal
    let o = run_with(
        &[s("ticket"), s("intake"), ss(&t), s("--repo-map"), format!("{REPO_ID}={}", fx.repo.display()), s("--goal-store"), ss(&fx.store)],
        LATE_DENY,
    );
    refused1(&o, "harness: ticket refused: goal: unknown");
}

// ---------------------------------------------------------------- criterion 3: a ticket with no goal

/// Criterion 3: with `--goal-store` and no `--goal-before`, a goal-less ticket is `goal: none given`; with a list that does not hold
/// its id, `goal: not on the before-list`; listed with the right sha256 it is accepted; listed but one byte changed, `goal: changed
/// since the before-list`.
#[test]
fn no_goal() {
    let fx = Fx::new();
    add(&fx.store, "gs-video-1", T0, "video 1 ships");
    let bytes = ticket_bytes("t-1", &[]);
    let t = fx.file("t-1.json", &bytes);
    let o = intake(&fx, &t, &goal_flags(&fx.store, None));
    refused1(&o, "harness: ticket refused: goal: none given");
    let other = fx.file("other.txt", line("t-9", &sha256(&bytes)));
    let o = intake(&fx, &t, &goal_flags(&fx.store, Some(&other)));
    refused1(&o, "harness: ticket refused: goal: not on the before-list");
    // the right hash under a lower-case and an upper-case id is still not its id
    let before = fx.file("before.txt", line("t-1", &sha256(&bytes)));
    let flags = goal_flags(&fx.store, Some(&before));
    accepted(&fx, &intake(&fx, &t, &flags), "t-1");
    // the same ticket with a store that holds no goal at all: an old ticket is not judged by the store
    let empty_store = fx.file("none.jsonl", "");
    accepted(&fx, &intake(&fx, &t, &goal_flags(&empty_store, Some(&before))), "t-1");
    // one byte changed: a space added before the closing brace
    let mut changed = bytes.clone();
    let at = changed.len() - 2;
    changed.insert(at, b' ');
    assert_eq!(changed.len(), bytes.len() + 1);
    let t2 = fx.file("t-1.json", &changed);
    let o = intake(&fx, &t2, &flags);
    refused1(&o, CHANGED);
    // put back byte for byte, it passes again
    let t3 = fx.file("t-1.json", &bytes);
    accepted(&fx, &intake(&fx, &t3, &flags), "t-1");
}

// ---------------------------------------------------------------- criterion 4: matched by the id inside the ticket

/// Criterion 4: the before-list is matched by the id inside the ticket JSON, not by the file name. A listed old ticket copied byte for
/// byte to another file name is accepted; a new ticket that reuses a listed id with other bytes is `goal: changed since the
/// before-list`; a listed id whose ticket now holds a goal key of a closed goal is `goal: closed`.
#[test]
fn second_path() {
    let fx = Fx::new();
    three_goals(&fx);
    let bytes = ticket_bytes("old-1", &[]);
    let old = fx.file("old-1.json", &bytes);
    let before = fx.file("before.txt", line("old-1", &sha256(&bytes)));
    let flags = goal_flags(&fx.store, Some(&before));
    accepted(&fx, &intake(&fx, &old, &flags), "old-1");
    // the copy under another file name
    let copy = fx.file("renamed-copy.json", &bytes);
    accepted(&fx, &intake(&fx, &copy, &flags), "old-1");
    // a new ticket that reuses the id with other bytes, under a file name that is not the listed id
    let reuse = fx.file("new-ticket.json", ticket_bytes("old-1", &[("title", "\"Another title\"")]));
    let o = intake(&fx, &reuse, &flags);
    refused1(&o, CHANGED);
    // a listed id whose ticket now holds a goal key of a closed goal: the list does not excuse a goal
    let excused = fx.file("renamed-copy.json", ticket_bytes("old-1", &[("goal", "\"gs-harness\"")]));
    refused1(&intake(&fx, &excused, &flags), "harness: ticket refused: goal: closed");
    // and of an open goal: the goal is judged, the list is not asked
    let open = fx.file("renamed-copy.json", ticket_bytes("old-1", &[("goal", "\"gs-video-1\"")]));
    accepted(&fx, &intake(&fx, &open, &flags), "old-1");
    // a file named like a listed id whose JSON id is not listed
    let stray = fx.file("old-1.json", ticket_bytes("old-2", &[]));
    refused1(&intake(&fx, &stray, &flags), "harness: ticket refused: goal: not on the before-list");
}

// ---------------------------------------------------------------- criterion 5: the store fails closed

/// Each store case, with the stderr line every ticket gets: the message after `harness: error: `.
struct Bad {
    name: &'static str,
    line: &'static str,
    /// Makes the store path bad under `root`; returns the path to pass.
    plant: fn(&Fx) -> PathBuf,
}

fn store_cases() -> Vec<Bad> {
    fn plain(fx: &Fx) -> PathBuf {
        fx.store.clone()
    }
    fn missing(fx: &Fx) -> PathBuf {
        fx.root.join("nope.jsonl")
    }
    fn relative(_: &Fx) -> PathBuf {
        PathBuf::from("goal.jsonl")
    }
    fn parentdir(fx: &Fx) -> PathBuf {
        Path::new(&ss(&fx.root)).join("x/../goal.jsonl")
    }
    fn symlink(fx: &Fx) -> PathBuf {
        let real = fx.file("real.jsonl", planted_add("gs-video-1", "video 1 ships", "the first video is published"));
        let link = fx.root.join("link.jsonl");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        link
    }
    fn folder(fx: &Fx) -> PathBuf {
        let d = fx.root.join("folder.jsonl");
        fs::create_dir_all(&d).unwrap();
        d
    }
    fn fifo(fx: &Fx) -> PathBuf {
        let f = fx.root.join("fifo.jsonl");
        let mk = Command::new("mkfifo").arg(&f).output().unwrap();
        assert!(mk.status.success(), "mkfifo must exist on this host");
        f
    }
    fn unreadable(fx: &Fx) -> PathBuf {
        fs::set_permissions(&fx.store, fs::Permissions::from_mode(0o000)).unwrap();
        fx.store.clone()
    }
    vec![
        Bad { name: "missing", line: NO_STORE, plant: missing },
        Bad { name: "relative", line: "--goal-store must be an absolute path with no .. part", plant: relative },
        Bad { name: "a .. part", line: "--goal-store must be an absolute path with no .. part", plant: parentdir },
        Bad { name: "a symlink in the last part", line: NOT_REGULAR, plant: symlink },
        Bad { name: "a folder", line: NOT_REGULAR, plant: folder },
        Bad { name: "a fifo", line: NOT_REGULAR, plant: fifo },
        Bad { name: "unreadable", line: CANNOT_OPEN, plant: unreadable },
        Bad { name: "a good store, planted as a control", line: "", plant: plain },
    ]
}

/// The damaged-row stores: each one planted on its own, with the lint line it gets.
fn damaged_stores() -> Vec<(&'static str, String)> {
    let good = planted_add("gs-video-1", "video 1 ships", "the first video is published");
    vec![
        ("the goal store has a torn last line at line 2", format!("{good}{{\"op\":\"add\",\"id\":\"gs-2\"")),
        ("the goal store has a bad row at line 1: done_when must be one non-blank line of at most 500 bytes", planted_add("gs-video-1", "t", "")),
        ("the goal store has a bad row at line 1: op must be add, close, reword, mark or unmark", format!("{}\n", good.replace("\"op\":\"add\"", "\"op\":\"reopen\""))),
    ]
}

/// Criterion 5: each store case is exit 2, one stderr line, an empty stdout, whatever the ticket: one under an open goal and one on
/// the before-list. Each case ends with a twin: the same store made good admits the same tickets.
#[test]
fn store_fail_closed() {
    let root = is_root();
    for case in store_cases() {
        if case.name == "unreadable" && root {
            continue;
        }
        let fx = Fx::new();
        three_goals(&fx);
        let under = fx.under("t.json", "T-1", "gs-video-1");
        let bytes = ticket_bytes("old-1", &[]);
        let old = fx.file("old-1.json", &bytes);
        let before = fx.file("before.txt", line("old-1", &sha256(&bytes)));
        let path = (case.plant)(&fx);
        for (label, t, id) in [("under an open goal", &under, "T-1"), ("on the before-list", &old, "old-1")] {
            let o = intake(&fx, t, &goal_flags(&path, Some(&before)));
            if case.line.is_empty() {
                accepted(&fx, &o, id);
            } else {
                assert_eq!(code(&o), 2, "{}: {label}: {}", case.name, err(&o));
                refused2(&o, &format!("harness: error: {}", case.line));
                assert!(!err(&o).contains(&ss(&fx.root)), "{}: {label}: the line names a folder: {}", case.name, err(&o));
            }
        }
    }
    for (line, body) in damaged_stores() {
        let fx = Fx::new();
        let under = fx.under("t.json", "T-1", "gs-video-1");
        let damaged = fx.file("damaged.jsonl", &body);
        let before = fx.file("before.txt", EMPTY_BEFORE);
        refused2(&intake(&fx, &under, &goal_flags(&damaged, Some(&before))), &format!("harness: error: {line}"));
        // twin: the good first row of the same store admits it
        fx.file("damaged.jsonl", planted_add("gs-video-1", "video 1 ships", "the first video is published"));
        accepted(&fx, &intake(&fx, &under, &goal_flags(&damaged, Some(&before))), "T-1");
    }
    // the relative store created no file in the working folder
    assert!(!std::env::current_dir().unwrap().join("goal.jsonl").exists());
}

/// Criterion 5: without the privacy list the store is never read, whatever the ticket; a stored row that holds a newly listed token
/// stops the intake; and the flag rules of the goal step are exit 2.
#[test]
fn store_privacy_and_flags_fail_closed() {
    let fx = Fx::new();
    three_goals(&fx);
    let under = fx.under("t.json", "T-1", "gs-video-1");
    let bytes = ticket_bytes("old-1", &[]);
    let old = fx.file("old-1.json", &bytes);
    let before = fx.file("before.txt", line("old-1", &sha256(&bytes)));
    let map = format!("{REPO_ID}={}", fx.repo.display());
    for t in [&under, &old] {
        let a = vec![s("ticket"), s("intake"), ss(t), s("--repo-map"), map.clone(), s("--goal-store"), ss(&fx.store), s("--goal-before"), ss(&before)];
        let o = run_no_list(&a);
        refused2(&o, &format!("harness: error: {NO_LIST}"));
        // twin: the same call with the list is accepted
        let o = run(&a);
        accepted(&fx, &o, if t == &under { "T-1" } else { "old-1" });
    }
    // a stored row that holds a token listed after it was written: written under the first list, which does not hold the word
    let late_store = fx.file("late.jsonl", "");
    let o = run(&add_args(&late_store, "gs-video-1", T0, &format!("ship it, says {LATE_DENY}"), "a line"));
    assert_eq!(code(&o), 0, "the add did not store: {}", err(&o));
    let under_late = fx.under("late.json", "T-1", "gs-video-1");
    let o = run_with(
        &[s("ticket"), s("intake"), ss(&under_late), s("--repo-map"), map.clone(), s("--goal-store"), ss(&late_store)],
        LATE_DENY,
    );
    refused2(&o, "harness: error: the goal store has a privacy hit at line 1 in field title (deny-token)");
    assert!(!err(&o).contains(LATE_DENY), "the value is echoed");
    // the flag rules: each exit 2, and the store is not read first (the store of this fixture is good)
    let head = vec![s("ticket"), s("intake"), ss(&under), s("--repo-map"), map.clone()];
    let mut twice = head.clone();
    twice.extend([s("--goal-store"), ss(&fx.store), s("--goal-store"), ss(&fx.store)]);
    refused2(&run(&twice), "harness: error: --goal-store was given twice");
    // the before-list without the store, once and twice
    let mut twice = head.clone();
    twice.extend([s("--goal-before"), ss(&before), s("--goal-before"), ss(&before)]);
    refused2(&run(&twice), "harness: error: --goal-before was given twice");
    let mut no_store = head.clone();
    no_store.extend([s("--goal-before"), ss(&before)]);
    refused2(&run(&no_store), "harness: error: --goal-before needs --goal-store");
    // the same file twice, as the same word and as two words
    let mut same = head.clone();
    same.extend([s("--goal-store"), ss(&fx.store), s("--goal-before"), ss(&fx.store)]);
    refused2(&run(&same), SAME_FILE);
    let mut same = head.clone();
    same.extend([s("--goal-store"), format!("{}{}", fx.root.display(), "/./goal.jsonl"), s("--goal-before"), ss(&fx.store)]);
    refused2(&run(&same), SAME_FILE);
    // the missing value
    let mut no_value = head.clone();
    no_value.push(s("--goal-store"));
    refused2(&run(&no_value), "harness: error: --goal-store is missing its value");
    // the before-list path has the rule of the store path
    let mut rel = head.clone();
    rel.extend([s("--goal-store"), ss(&fx.store), s("--goal-before"), s("before.txt")]);
    refused2(&run(&rel), "harness: error: --goal-before must be an absolute path with no .. part");
    let mut dots = head.clone();
    dots.extend([s("--goal-store"), ss(&fx.store), s("--goal-before"), format!("{}/x/../before.txt", fx.root.display())]);
    refused2(&run(&dots), "harness: error: --goal-before must be an absolute path with no .. part");
    // a ticket file named twice is still the base refusal
    let mut two_files = head.clone();
    two_files.push(ss(&old));
    refused2(&run(&two_files), "harness: error: more than one ticket file given");
    assert_eq!(fs::read_to_string(&fx.store).unwrap().lines().count(), 5, "intake wrote nothing");
}

/// Criterion 5: a store or a before-list whose parent folder is a symlink is accepted, as for the goal store today.
#[test]
fn a_linked_parent_folder_is_accepted() {
    let fx = Fx::new();
    let real_dir = fx.root.join("real-dir");
    fs::create_dir_all(&real_dir).unwrap();
    fs::write(real_dir.join("goal.jsonl"), "").unwrap();
    let link_dir = fx.root.join("link-dir");
    std::os::unix::fs::symlink(&real_dir, &link_dir).unwrap();
    // the store, reached through the link
    let via_store = link_dir.join("goal.jsonl");
    add(&via_store, "gs-video-1", T0, "video 1 ships");
    add(&fx.store, "gs-video-1", T0, "video 1 ships");
    let under = fx.under("t.json", "T-1", "gs-video-1");
    accepted(&fx, &intake(&fx, &under, &goal_flags(&via_store, None)), "T-1");
    // the before-list, reached through the link
    let bytes = ticket_bytes("old-1", &[]);
    let old = fx.file("old-1.json", &bytes);
    fs::write(real_dir.join("before.txt"), line("old-1", &sha256(&bytes))).unwrap();
    let via_before = link_dir.join("before.txt");
    accepted(&fx, &intake(&fx, &old, &goal_flags(&via_store, Some(&via_before))), "old-1");
    // the same file as --goal-store and --goal-before, once by each road, is still one file
    let real_store = real_dir.join("goal.jsonl");
    let o = intake(&fx, &old, &[s("--goal-store"), ss(&real_store), s("--goal-before"), ss(&via_store)]);
    refused2(&o, SAME_FILE);
}

// ---------------------------------------------------------------- criterion 6: the before-list fails closed

/// One before-list case: a file under the fixture root, and the line it gets (after `harness: error: `).
struct BadBefore {
    name: &'static str,
    line: &'static str,
    plant: Box<dyn Fn(&Fx) -> PathBuf>,
}

fn before_cases() -> Vec<BadBefore> {
    let sha = "a".repeat(64);
    /// A before-list file of these bytes under the fixture root.
    fn file(name: &'static str, bytes: Vec<u8>) -> Box<dyn Fn(&Fx) -> PathBuf> {
        Box::new(move |fx: &Fx| fx.file(name, bytes.clone()))
    }
    fn b(plant: fn(&Fx) -> PathBuf) -> Box<dyn Fn(&Fx) -> PathBuf> {
        Box::new(plant)
    }
    fn symlink(fx: &Fx) -> PathBuf {
        let real = fx.file("real.txt", "");
        let link = fx.root.join("link.txt");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        link
    }
    fn folder(fx: &Fx) -> PathBuf {
        let d = fx.root.join("folder.txt");
        fs::create_dir_all(&d).unwrap();
        d
    }
    fn unreadable(fx: &Fx) -> PathBuf {
        let f = fx.file("unreadable.txt", "");
        fs::set_permissions(&f, fs::Permissions::from_mode(0o000)).unwrap();
        f
    }
    fn missing(fx: &Fx) -> PathBuf {
        fx.root.join("missing.txt")
    }
    fn relative(_: &Fx) -> PathBuf {
        PathBuf::from("before.txt")
    }
    let listed = line("T-1", &sha);
    vec![
        BadBefore { name: "one field", line: "the goal before-list has a bad line at line 1", plant: file("b.txt", b"T-1\n".to_vec()) },
        BadBefore { name: "63 hex", line: "the goal before-list has a bad line at line 1", plant: file("b.txt", line("T-1", &sha[..63]).into_bytes()) },
        BadBefore { name: "upper-case hex", line: "the goal before-list has a bad line at line 1", plant: file("b.txt", line("T-1", &sha.to_uppercase()).into_bytes()) },
        BadBefore { name: "two spaces", line: "the goal before-list has a bad line at line 1", plant: file("b.txt", format!("T-1  {sha}\n").into_bytes()) },
        BadBefore { name: "a trailing space", line: "the goal before-list has a bad line at line 1", plant: file("b.txt", format!("T-1 {sha} \n").into_bytes()) },
        BadBefore { name: "a tab for the space", line: "the goal before-list has a bad line at line 1", plant: file("b.txt", format!("T-1\t{sha}\n").into_bytes()) },
        BadBefore { name: "a blank id", line: "the goal before-list has a bad line at line 1", plant: file("b.txt", format!(" {sha}\n").into_bytes()) },
        BadBefore { name: "a CR LF line end", line: "the goal before-list has a bad line at line 1", plant: file("b.txt", format!("{}\r\n", listed.trim_end_matches('\n')).into_bytes()) },
        BadBefore { name: "a blank line", line: "the goal before-list has a bad line at line 2", plant: file("b.txt", format!("{listed}\n").into_bytes()) },
        BadBefore { name: "a torn last line", line: "the goal before-list has a torn last line at line 2", plant: file("b.txt", format!("{listed}{}", listed.trim_end_matches('\n')).into_bytes()) },
        BadBefore { name: "an id twice", line: "the goal before-list lists an id twice at line 2", plant: file("b.txt", format!("{listed}{}", line("T-1", &"b".repeat(64))).into_bytes()) },
        BadBefore { name: "a non-utf-8 byte", line: "the goal before-list is not utf-8", plant: file("b.txt", [listed.into_bytes(), vec![0xff, b'\n']].concat()) },
        BadBefore { name: "a symlink in the last part", line: "the goal before-list is not a regular file", plant: b(symlink) },
        BadBefore { name: "a folder", line: "the goal before-list is not a regular file", plant: b(folder) },
        BadBefore { name: "unreadable", line: "the goal before-list cannot be opened", plant: b(unreadable) },
        BadBefore { name: "missing", line: "the goal before-list does not exist", plant: b(missing) },
        BadBefore { name: "relative", line: "--goal-before must be an absolute path with no .. part", plant: b(relative) },
        BadBefore { name: "over 1 MiB", line: "the goal before-list is over 1048576 bytes", plant: file("b.txt", vec![b'x'; 1024 * 1024 + 1]) },
    ]
}

/// Criterion 6: an empty before-list is not damage (a goal-less ticket gets `goal: not on the before-list`); each damage case is exit
/// 2 with one stderr line, whatever the ticket, under an open goal or on a good list.
#[test]
fn before_list_fail_closed() {
    let root = is_root();
    let fx = Fx::new();
    three_goals(&fx);
    let goalless = fx.file("t-1.json", ticket_bytes("T-1", &[]));
    let empty = fx.file("empty.txt", EMPTY_BEFORE);
    refused1(&intake(&fx, &goalless, &goal_flags(&fx.store, Some(&empty))), "harness: ticket refused: goal: not on the before-list");
    let bytes = ticket_bytes("old-1", &[]);
    let old = fx.file("old-1.json", &bytes);
    let good = fx.file("before.txt", line("old-1", &sha256(&bytes)));
    accepted(&fx, &intake(&fx, &old, &goal_flags(&fx.store, Some(&good))), "old-1");
    // every case is judged, and the failures are reported together, so a red names each case it caught
    let mut red: Vec<String> = Vec::new();
    for case in before_cases() {
        if case.name == "unreadable" && root {
            continue;
        }
        let under = fx.under("t.json", "T-1", "gs-video-1");
        let bad = (case.plant)(&fx);
        for (label, t) in [("under an open goal", &under), ("on a good list", &old)] {
            let o = intake(&fx, t, &goal_flags(&fx.store, Some(&bad)));
            let e = err(&o);
            let text = format!("{}{}", out(&o), e);
            let clean = code(&o) == 2 && out(&o).is_empty() && e == format!("harness: error: {}\n", case.line);
            let clean = clean && !text.contains(&ss(&fx.root)) && !text.contains("before.txt") && !text.contains("goal.jsonl");
            if !clean {
                red.push(format!("{}: {label}: exit {}, stdout {:?}, stderr {:?}", case.name, code(&o), out(&o), e));
            }
        }
        // twin: with the good list again, the same call passes
        accepted(&fx, &intake(&fx, &under, &goal_flags(&fx.store, Some(&good))), "T-1");
        let _ = fs::set_permissions(fx.root.join("unreadable.txt"), fs::Permissions::from_mode(0o644));
        let _ = fs::remove_dir_all(fx.root.join("folder.txt"));
    }
    assert!(red.is_empty(), "a damaged before-list was not exit 2 with its one line: {red:#?}");
    // the bad files of the cases do not disturb one another: the last good call still passes
    accepted(&fx, &intake(&fx, &old, &goal_flags(&fx.store, Some(&good))), "old-1");
    assert!(!std::env::current_dir().unwrap().join("before.txt").exists(), "the relative list created no file");
}

// ---------------------------------------------------------------- criterion 7: two runs at once

/// One word for `sh -c`, single-quoted.
fn q(p: &str) -> String {
    format!("'{}'", p.replace('\'', "'\\''"))
}

/// A child of a race waits on the start flag for at most this many spins, so no child spins forever if the flag is never written.
const SPINS: u32 = 50_000_000;

/// One child of a race: wait on the start flag (bounded by `SPINS`), then run intake (or the verb given). The verb replaces the shell,
/// so the child's exit code and output are the verb's own.
fn wait_script(flag: &Path, cmd: &str) -> String {
    format!("i=0; while [ ! -e {flag} ] && [ $i -lt {spins} ]; do i=$((i+1)); done; [ -e {flag} ] || exit 99; exec {cmd}", flag = q(&ss(flag)), spins = SPINS, cmd = cmd)
}

/// Spawn one child per script, then start them all at once (the flag is written after the last spawn). The children are in flight
/// together: spawned one after another, a child is done before the next one reaches its read, and no race is ever made.
fn spawn_together(flag: &Path, scripts: &[String]) -> Vec<Child> {
    let mut kids = Vec::new();
    for script in scripts {
        let mut c = Command::new("sh");
        for k in ["HARNESS_CONFIG", "HARNESS_PRIVACY_LIST", "HARNESS_PRIVACY_OLD_LIST", "GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR"] {
            c.env_remove(k);
        }
        c.args(["-c", script]).env("HARNESS_PRIVACY_LIST_SECRET", DENY).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        kids.push(c.spawn().unwrap());
    }
    fs::write(flag, "").unwrap();
    kids
}

/// Wait for every child: (exit code, stdout, stderr) per child, in spawn order.
fn wait_all(kids: Vec<Child>) -> Vec<(Option<i32>, String, String)> {
    kids.into_iter()
        .map(|k| {
            let o = k.wait_with_output().unwrap();
            (o.status.code(), String::from_utf8_lossy(&o.stdout).to_string(), String::from_utf8_lossy(&o.stderr).to_string())
        })
        .collect()
}

/// The intake of `ticket` with `--goal-store <store>` and the before-list when given, as one shell command.
fn intake_cmd(fx: &Fx, store: &Path, ticket: &Path, before: Option<&Path>) -> String {
    let mut a = format!("{bin} ticket intake {t} --repo-map {map} --goal-store {store}", bin = q(BIN), t = q(&ss(ticket)), map = q(&format!("{REPO_ID}={}", fx.repo.display())), store = q(&ss(store)));
    if let Some(b) = before {
        a.push_str(&format!(" --goal-before {}", q(&ss(b))));
    }
    a
}

/// Criterion 7: 47 intakes of one ticket under an open goal and one close of that goal start at once, four rounds on a fresh store.
/// Each intake exits 0 with the ok line or 1 with exactly `goal: closed`, none exits 2, and an intake after the close exits 1.
///
/// The test holds the exclusive lock of the store itself while the children start, as the reword race does: an intake that reads the
/// store without the shared lock is done while that lock is held, which is red here. The store is copied before the children start,
/// so bytes that a child wrote before it queued for the lock differ from the copy, which is red here too.
#[test]
fn race() {
    // used only off Linux, where the test cannot see who waits for the lock
    const HOLD: std::time::Duration = std::time::Duration::from_millis(1500);
    const CLOSED: &str = "harness: ticket refused: goal: closed\n";
    let fx = Fx::new();
    for round in 0..4 {
        let store = fx.file(&format!("goal-{round}.jsonl"), "");
        add(&store, "gs-video-1", T0, "video 1 ships");
        let under = fx.under("t.json", "T-1", "gs-video-1");
        let flag = fx.root.join(format!("start-{round}"));
        let one = intake_cmd(&fx, &store, &under, None);
        let mut scripts: Vec<String> = (0..47).map(|_| wait_script(&flag, &one)).collect();
        scripts.push(wait_script(
            &flag,
            &format!("{bin} goal close --store {store} --id gs-video-1 --at {at} --by orch-a --status met --ref {r}", bin = q(BIN), store = q(&ss(&store)), at = T2, r = q(PTR2)),
        ));
        // another process holds the exclusive lock of the store: this one
        let holder = fs::OpenOptions::new().read(true).append(true).open(&store).unwrap();
        holder.lock().unwrap();
        let copy = fs::read(&store).unwrap();
        let mut kids = spawn_together(&flag, &scripts);
        lock_queue::wait_until_queued(&mut kids, &store, HOLD, &format!("round {round}"));
        assert_eq!(fs::read(&store).unwrap(), copy, "round {round}: a child wrote while another process held the exclusive lock of the store");
        holder.unlock().unwrap();
        drop(holder);
        let res = wait_all(kids);
        let (runs, close) = res.split_at(res.len() - 1);
        assert_eq!(close[0].0, Some(0), "round {round}: the close did not store: {close:?}");
        let mut ok = 0;
        let mut closed = 0;
        for r in runs {
            if r.0 == Some(0) {
                assert_eq!((r.1.as_str(), r.2.as_str()), (fx.ok_line("T-1").as_str(), ""), "round {round}: an accepted intake printed another text: {r:?}");
                ok += 1;
            } else {
                assert_eq!((r.0, r.1.as_str(), r.2.as_str()), (Some(1), "", CLOSED), "round {round}: a refused intake is not exactly the closed refusal: {r:?}");
                closed += 1;
            }
        }
        assert_eq!((ok, closed, ok + closed), (ok, 47 - ok, 47), "round {round}: every intake is the ok line or the one refusal");
        assert_eq!(fs::read_to_string(&store).unwrap().lines().count(), 2, "round {round}: the store holds the add row and the close row");
        // an intake after the close exits 1
        let o = intake(&fx, &under, &goal_flags(&store, None));
        refused1(&o, "harness: ticket refused: goal: closed");
    }
}

/// Criterion 7: two intakes of two old tickets at once with one before-list both exit 0 with their own ok line.
#[test]
fn race_two_old_tickets() {
    let fx = Fx::new();
    let a = fx.file("t-1.json", ticket_bytes("t-1", &[]));
    let b = fx.file("t-2.json", ticket_bytes("t-2", &[]));
    let before = fx.file("before.txt", format!("{}{}", line("t-1", &sha256(&fs::read(&a).unwrap())), line("t-2", &sha256(&fs::read(&b).unwrap()))));
    let flag = fx.root.join("start");
    let scripts = vec![wait_script(&flag, &intake_cmd(&fx, &fx.store, &a, Some(&before))), wait_script(&flag, &intake_cmd(&fx, &fx.store, &b, Some(&before)))];
    let res = wait_all(spawn_together(&flag, &scripts));
    for (r, id) in res.iter().zip(["t-1", "t-2"]) {
        assert_eq!((r.0, r.1.as_str(), r.2.as_str()), (Some(0), fx.ok_line(id).as_str(), ""), "{id}: {r:?}");
    }
    assert_eq!(fs::read_to_string(&fx.store).unwrap(), "", "intake wrote nothing to the store");
    assert_eq!(fs::read_to_string(&before).unwrap().lines().count(), 2, "intake wrote nothing to the list");
}

// ---------------------------------------------------------------- criterion 8: order

/// One plan index row as ordered (key, raw JSON value) pairs.
fn row(id: &str, state: &str) -> String {
    format!(
        "{{\"id\":\"{id}\",\"title\":\"t\",\"plan_line\":3,\"state\":\"{state}\",\"tickets\":[],\"deviation\":null,\"trigger\":null,\"code\":[]}}\n"
    )
}

/// Criterion 8: a ticket refused by the plan link and under a closed goal is named by the plan link (the plan link runs first); a
/// damaged store is exit 2 even for a ticket that fails parse; and no refusal line names the store, the before-list or a folder.
#[test]
fn order() {
    let fx = Fx::new();
    three_goals(&fx);
    let index = fx.file("index.jsonl", row("R-1", "unknown"));
    let base = vec![s("--plan-index"), ss(&index)];
    let under_closed = fx.under("t.json", "T-1", "gs-harness");
    // no plan link key: the plan link names it, with the store and without
    let mut more = base.clone();
    more.extend(goal_flags(&fx.store, None));
    let o = intake(&fx, &under_closed, &more);
    refused1(&o, "harness: ticket refused: no plan link: main_plan_ref or off_plan is required");
    refused1(&intake(&fx, &under_closed, &base), "harness: ticket refused: no plan link: main_plan_ref or off_plan is required");
    // a dropped row: the plan link names the row
    fx.file("index.jsonl", format!("{}{}", row("R-1", "unknown"), row("R-2", "dropped")));
    let dropped = fx.ticket("dropped.json", "T-1", &[("main_plan_ref", "[\"R-2\"]"), ("goal", "\"gs-harness\"")]);
    refused1(&intake(&fx, &dropped, &more), "harness: ticket refused: main_plan_ref names R-2, which is a dropped row of the plan index");
    // the goal comes after a passed plan link and before the repo map: the closed goal is named, not the unknown repo id
    let linked = fx.ticket("linked.json", "T-1", &[("main_plan_ref", "[\"R-1\"]"), ("goal", "\"gs-harness\"")]);
    let a = vec![s("ticket"), s("intake"), ss(&linked), s("--repo-map"), format!("nope={}", fx.repo.display())];
    let mut a = a;
    a.extend(goal_flags(&fx.store, None));
    let o = run(&a);
    assert_eq!(code(&o), 1, "{}", err(&o));
    assert!(out(&o).is_empty());
    assert!(err(&o).starts_with("harness: ticket refused: goal: closed"), "{}", err(&o));
    // and a listed old ticket with an unknown repo id is refused by the repo map
    let bytes = ticket_bytes("old-1", &[]);
    let old = fx.file("old-1.json", &bytes);
    let before = fx.file("before.txt", line("old-1", &sha256(&bytes)));
    let a = vec![s("ticket"), s("intake"), ss(&old), s("--repo-map"), format!("nope={}", fx.repo.display()), s("--goal-store"), ss(&fx.store), s("--goal-before"), ss(&before)];
    let o = run(&a);
    assert_eq!(code(&o), 1, "{}", err(&o));
    assert!(out(&o).is_empty());
    assert!(err(&o).starts_with(&format!("harness: ticket refused: repo id `{REPO_ID}` is not in the repo map")), "{}", err(&o));
    // a damaged store is exit 2 even for a ticket that fails parse; the same ticket with no store is the parse refusal (exit 1)
    let broken = fx.file("broken.json", "{\"id\":");
    let torn = fx.file("torn.jsonl", format!("{}{{\"op\":\"add\"", planted_add("gs-video-1", "video 1 ships", "a line")));
    let o = intake(&fx, &broken, &goal_flags(&torn, None));
    refused2(&o, "harness: error: the goal store has a torn last line at line 2");
    let o = intake(&fx, &broken, &goal_flags(&fx.store, None));
    refused1(&o, "harness: ticket refused: `id`: expected '\"'");
    refused1(&intake(&fx, &broken, &[]), "harness: ticket refused: `id`: expected '\"'");
    // a damaged before-list is exit 2 even for a ticket with a goal (the list is read whatever the ticket holds)
    let bad_before = fx.file("bad.txt", "T-1\n");
    let o = intake(&fx, &under_closed, &goal_flags(&fx.store, Some(&bad_before)));
    refused2(&o, "harness: error: the goal before-list has a bad line at line 1");
    // a missing ticket file with a damaged store: the store is read first
    let o = intake(&fx, &fx.root.join("no-ticket.json"), &goal_flags(&torn, None));
    refused2(&o, "harness: error: the goal store has a torn last line at line 2");
}

/// Criterion 8: the refusal lines never print the store path, the before-list path or a folder, for each exit 1 reason of the goal
/// step and the exit 2 lines that follow a path. The fixture lives under a folder whose name is planted as the needle.
#[test]
fn no_refusal_line_names_a_path() {
    let fx = Fx::new();
    let needle = ss(&fx.root);
    assert!(!needle.is_empty() && fx.root.is_absolute(), "the needle is a real folder");
    three_goals(&fx);
    let closed = fx.under("t.json", "T-1", "gs-harness");
    let unknown = fx.under("u.json", "T-1", "gs-nope");
    let goalless = fx.file("g.json", ticket_bytes("T-1", &[]));
    let other = fx.file("other.txt", line("t-9", &"a".repeat(64)));
    let missing_store = fx.root.join("sub/nope.jsonl");
    let runs = [
        intake(&fx, &closed, &goal_flags(&fx.store, None)),
        intake(&fx, &unknown, &goal_flags(&fx.store, None)),
        intake(&fx, &goalless, &goal_flags(&fx.store, None)),
        intake(&fx, &goalless, &goal_flags(&fx.store, Some(&other))),
        intake(&fx, &closed, &goal_flags(&missing_store, Some(&other))),
        intake(&fx, &closed, &goal_flags(&fx.store, Some(&missing_store.with_file_name("no-list.txt")))),
    ];
    let want = [
        "harness: ticket refused: goal: closed\n",
        "harness: ticket refused: goal: unknown\n",
        "harness: ticket refused: goal: none given\n",
        "harness: ticket refused: goal: not on the before-list\n",
        "harness: error: the goal store does not exist\n",
        "harness: error: the goal before-list does not exist\n",
    ];
    for (o, line) in runs.iter().zip(want) {
        assert_eq!(err(o), line);
        assert!(out(o).is_empty());
        let both = format!("{}{}", out(o), err(o));
        assert!(!both.contains(&needle) && !both.contains("nope.jsonl") && !both.contains("no-list.txt") && !both.contains("goal.jsonl"), "a line names a path: {both}");
    }
}
