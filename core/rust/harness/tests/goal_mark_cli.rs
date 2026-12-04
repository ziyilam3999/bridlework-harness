//! Process-level tests for `harness goal mark | unmark`, the mark rows of the goal store and the cap on active
//! goals (ticket a72-goal-marks: WAITING-343 A, WAITING-337 A, WAITING-335 A). Each test builds its store and
//! its privacy list in a temp folder at run time and runs the real binary as a child process; times arrive by
//! `--at`. A refusal also checks that the store is byte for byte unchanged. Rows and the deny word are synthetic;
//! the privacy list is injected on the child only, and no test reads a deny-list variable or path.
#![cfg(unix)]
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_harness");
/// A synthetic deny word: the ONLY entry of the injected list. No clean fixture may contain it.
const DENY: &str = "zzdenyzz";
static SEQ: AtomicUsize = AtomicUsize::new(0);

const REPO_ID: &str = "scratch-1";
/// The add time of every goal the binary adds.
const TA: &str = "2026-12-04T01:00:00Z";
const M1: &str = "2026-12-04T02:00:00Z";
const M2: &str = "2026-12-04T02:10:00Z";
const M3: &str = "2026-12-04T02:20:00Z";
const M4: &str = "2026-12-04T02:30:00Z";
const M5: &str = "2026-12-04T02:40:00Z";
/// One second before `M1`, and one second before `U1`.
const M1_LESS: &str = "2026-12-04T01:59:59Z";
const U1_LESS: &str = "2026-12-04T02:59:59Z";
/// `M1` plus one hour, and `M1` plus four hours exactly.
const U1: &str = "2026-12-04T03:00:00Z";
const U4: &str = "2026-12-04T06:00:00Z";
/// `M5` plus ten minutes, and `M5` plus four hours.
const U5: &str = "2026-12-04T02:50:00Z";
const U6: &str = "2026-12-04T06:40:00Z";
/// A mark time of the field cases, with four hours after it and one second more.
const M9: &str = "2026-12-04T09:00:00Z";
const M9_4H: &str = "2026-12-04T13:00:00Z";
const M9_4H_1S: &str = "2026-12-04T13:00:01Z";
const PTR: &str = "pr:owner/repo#7";
const PTR2: &str = "pr:owner/repo#9";
const WAITING: &str = "WAITING-343";

const REFUSED: &str = "harness: goal refused: ";
const NOT_IN_STORE: &str = "harness: goal refused: id is not in the store";
const ALREADY_CLOSED: &str = "harness: goal refused: id is already closed";
const REPEATED: &str = "harness: goal refused: id is already in the store";
const BEFORE_LAST: &str = "harness: goal refused: at is before the last row of the id";
const WAITING_RULE: &str = "waiting must be WAITING- then 1 to 9 digits with no leading zero";
const UNTIL_TIME_RULE: &str = "until must be a UTC time written YYYY-MM-DDTHH:MM:SSZ";
const UNTIL_SPAN_RULE: &str = "until must be later than at and at most 4 hours after it";
const REF_RULE: &str = "ref is not a valid pointer list";
const KIND_RULE: &str = "kind must be block or pause";
const BLOCK_OPEN: &str = "harness: goal refused: a block mark of the id is open";
const PAUSED: &str = "harness: goal refused: the id is paused";
const NO_BLOCK: &str = "harness: goal refused: no block mark of the id is open";
const NO_PAUSE: &str = "harness: goal refused: no pause mark of the id is open";
const KEY_SET: &str = "the keys are not the key set of its op";
const OP_RULE: &str = "op must be add, close, reword, mark or unmark";
const UNMARK_RULE: &str = "unmark names no open mark of its kind";

/// The add row of g-a, as the binary writes it (without its newline).
const ADD_A: &str = r#"{"op":"add","id":"g-a","at":"2026-12-04T01:00:00Z","by":"orch-a","title":"goal g-a","done_when":"the line is done","source":"pr:owner/repo#7"}"#;
/// The first block mark of criterion 1: `until` is `at` plus four hours exactly.
const BLOCK_ROW_1: &str = r#"{"op":"mark","id":"g-a","at":"2026-12-04T02:00:00Z","by":"orch-a","kind":"block","waiting":"WAITING-343","until":"2026-12-04T06:00:00Z"}"#;
const UNMARK_BLOCK_ROW: &str = r#"{"op":"unmark","id":"g-a","at":"2026-12-04T02:10:00Z","by":"orch-a","kind":"block"}"#;
const PAUSE_ROW: &str = r#"{"op":"mark","id":"g-a","at":"2026-12-04T02:20:00Z","by":"orch-a","kind":"pause","ref":"pr:owner/repo#9"}"#;
const UNMARK_PAUSE_ROW: &str = r#"{"op":"unmark","id":"g-a","at":"2026-12-04T02:30:00Z","by":"orch-a","kind":"pause"}"#;
const BLOCK_ROW_5: &str = r#"{"op":"mark","id":"g-a","at":"2026-12-04T02:40:00Z","by":"orch-a","kind":"block","waiting":"WAITING-335","until":"2026-12-04T02:50:00Z"}"#;
/// The renewal: the block mark before it ends at its own `until`, which is this row's `at`.
const BLOCK_ROW_RENEW: &str = r#"{"op":"mark","id":"g-a","at":"2026-12-04T02:50:00Z","by":"orch-b","kind":"block","waiting":"WAITING-336","until":"2026-12-04T06:50:00Z"}"#;
const BLOCK_ROW_U1: &str = r#"{"op":"mark","id":"g-a","at":"2026-12-04T02:00:00Z","by":"orch-a","kind":"block","waiting":"WAITING-343","until":"2026-12-04T03:00:00Z"}"#;
const REWORD_ROW: &str = r#"{"op":"reword","id":"g-a","at":"2026-12-04T02:00:00Z","by":"orch-a","done_when":"the line moved","reason":"the operator moved it"}"#;
const CLOSE_ROW: &str = r#"{"op":"close","id":"g-a","at":"2026-12-04T02:00:00Z","by":"orch-a","status":"met","ref":"pr:owner/repo#9","reason":""}"#;

struct Tmp(PathBuf);

impl Tmp {
    fn new() -> Tmp {
        let p = std::env::temp_dir().join(format!("goalmark-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::SeqCst)));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        Tmp(p.canonicalize().unwrap())
    }

    /// The store, created once by hand as an empty file (no verb may create it).
    fn store(&self) -> PathBuf {
        self.named("goal.jsonl", "")
    }

    fn named(&self, name: &str, body: impl AsRef<[u8]>) -> PathBuf {
        let f = self.0.join(name);
        fs::write(&f, body).unwrap();
        f
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A temp folder with a scratch repo of one commit, for the `ticket intake --goal-store` calls.
struct Fx {
    root: PathBuf,
    repo: PathBuf,
    head: String,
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

impl Drop for Fx {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Fx {
    fn new() -> Fx {
        let p = std::env::temp_dir().join(format!("goalmark-intake-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::SeqCst)));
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
        Fx { root, repo, head }
    }

    /// A ticket file under `goal`.
    fn ticket(&self, goal: &str) -> PathBuf {
        let pairs = [
            ("id", "\"T-1\"".to_string()),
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
            ("goal", format!("\"{goal}\"")),
        ];
        let fields: Vec<String> = pairs.iter().map(|(k, v)| format!("\"{k}\":{v}")).collect();
        let f = self.root.join("t.json");
        fs::write(&f, format!("{{{}}}\n", fields.join(","))).unwrap();
        f
    }
}

/// The child with no config or list variable inherited: inputs arrive as flags, the list as the secret.
fn base() -> Command {
    let mut c = Command::new(BIN);
    c.env_remove("HARNESS_CONFIG").env_remove("HARNESS_PRIVACY_LIST").env_remove("HARNESS_PRIVACY_OLD_LIST").env_remove("HARNESS_PRIVACY_LIST_SECRET");
    for k in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR"] {
        c.env_remove(k);
    }
    c.stdin(Stdio::null());
    c
}

fn run(args: &[String]) -> Output {
    base().args(args).env("HARNESS_PRIVACY_LIST_SECRET", DENY).output().unwrap()
}

/// The child under another injected list.
fn run_with(args: &[String], list: &str) -> Output {
    base().args(args).env("HARNESS_PRIVACY_LIST_SECRET", list).output().unwrap()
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

fn s(v: &str) -> String {
    v.to_string()
}

fn ss(p: &Path) -> String {
    p.to_str().unwrap().to_string()
}

/// Exit 0, the whole stdout, nothing on stderr.
fn stdout_is(o: &Output, want: &str) {
    assert_eq!(code(o), 0, "stdout: {:?} stderr: {}", out(o), err(o));
    assert_eq!(out(o), want);
    assert!(err(o).is_empty(), "stderr: {}", err(o));
}

/// Exit 1, one exact stderr line, nothing on stdout.
fn refused1(o: &Output, line: &str) {
    assert_eq!(code(o), 1, "stderr: {}", err(o));
    assert!(out(o).is_empty(), "stdout must be empty: {}", out(o));
    assert_eq!(err(o), format!("{line}\n"), "stderr must be one exact line");
}

/// Exit 2, one exact stderr line, nothing on stdout.
fn refused2(o: &Output, line: &str) {
    assert_eq!(code(o), 2, "stderr: {}", err(o));
    assert!(out(o).is_empty(), "stdout must be empty: {}", out(o));
    assert_eq!(err(o), format!("{line}\n"), "stderr must be one exact line");
}

/// The bytes of the store before a call.
fn snap(store: &Path) -> Vec<u8> {
    fs::read(store).unwrap()
}

/// The store holds the same bytes as before the call.
fn unchanged(store: &Path, before: &[u8]) {
    assert_eq!(fs::read(store).ok(), Some(before.to_vec()), "a refused call changed the store");
}

/// A refused call: exit 1, one exact stderr line, nothing on stdout, the store byte for byte unchanged.
fn refused_unchanged(store: &Path, o: &Output, line: &str, before: &[u8]) {
    refused1(o, line);
    unchanged(store, before);
}

/// The lint line of a bad row.
fn bad_row(line: usize, reason: &str) -> String {
    format!("harness: error: the goal store has a bad row at line {line}: {reason}")
}

/// The store text.
fn text(store: &Path) -> String {
    fs::read_to_string(store).unwrap()
}

// ---------------------------------------------------------------- the calls

fn add_args(store: &Path, id: &str, at: &str) -> Vec<String> {
    vec![s("goal"), s("add"), s("--store"), ss(store), s("--id"), s(id), s("--at"), s(at), s("--by"), s("orch-a"), s("--title"), s(&format!("goal {id}")), s("--done-when"), s("the line is done"), s("--source"), s(PTR)]
}

fn close_args(store: &Path, id: &str, at: &str, status: &str, r: &str, reason: &str) -> Vec<String> {
    let mut a = vec![s("goal"), s("close"), s("--store"), ss(store), s("--id"), s(id), s("--at"), s(at), s("--by"), s("orch-a"), s("--status"), s(status)];
    // an empty value is still a given flag (the pairing is judged on values)
    a.push(s(if reason.is_empty() { "--ref" } else { "--reason" }));
    a.push(s(if reason.is_empty() { r } else { reason }));
    a
}

fn reword_args(store: &Path, id: &str, at: &str) -> Vec<String> {
    vec![s("goal"), s("reword"), s("--store"), ss(store), s("--id"), s(id), s("--at"), s(at), s("--by"), s("orch-a"), s("--done-when"), s("the line moved"), s("--reason"), s("the operator moved it")]
}

fn list_args(store: &Path) -> Vec<String> {
    vec![s("goal"), s("list"), s("--store"), ss(store)]
}

fn show_args(store: &Path, id: &str) -> Vec<String> {
    vec![s("goal"), s("show"), s("--store"), ss(store), s("--id"), s(id)]
}

fn check_args(store: &Path, id: &str) -> Vec<String> {
    vec![s("goal"), s("check"), s("--store"), ss(store), s("--id"), s(id)]
}

fn block_args(store: &Path, id: &str, at: &str, waiting: &str, until: &str) -> Vec<String> {
    vec![s("goal"), s("mark"), s("--store"), ss(store), s("--id"), s(id), s("--at"), s(at), s("--by"), s("orch-a"), s("--kind"), s("block"), s("--waiting"), s(waiting), s("--until"), s(until)]
}

fn pause_args(store: &Path, id: &str, at: &str, r: &str) -> Vec<String> {
    vec![s("goal"), s("mark"), s("--store"), ss(store), s("--id"), s(id), s("--at"), s(at), s("--by"), s("orch-a"), s("--kind"), s("pause"), s("--ref"), s(r)]
}

fn unmark_args(store: &Path, id: &str, at: &str, kind: &str) -> Vec<String> {
    vec![s("goal"), s("unmark"), s("--store"), ss(store), s("--id"), s(id), s("--at"), s(at), s("--by"), s("orch-a"), s("--kind"), s(kind)]
}

/// `ticket intake` of a ticket under `goal`, with `--goal-store` on `store`.
fn intake(fx: &Fx, goal: &str, store: &Path) -> Output {
    let t = fx.ticket(goal);
    run(&[s("ticket"), s("intake"), ss(&t), s("--repo-map"), format!("{REPO_ID}={}", fx.repo.display()), s("--goal-store"), ss(store)])
}

/// A ticket under `goal` passes intake: exit 0, the ok line on stdout, nothing on stderr.
fn accepted(fx: &Fx, o: &Output) {
    stdout_is(o, &format!("ticket=T-1 repo_id={REPO_ID} head={}\n", fx.head));
}

/// The goals `ids`, added at `TA` through the binary, each add checked.
fn seed(store: &Path, ids: &[&str]) {
    for id in ids {
        stdout_is(&run(&add_args(store, id, TA)), &format!("goal added id={id} state=open\n"));
    }
}

/// One block mark of `id` at `M1`, open until `U1`, through the binary.
fn block(store: &Path, id: &str) {
    stdout_is(&run(&block_args(store, id, M1, WAITING, U1)), &format!("goal marked id={id} kind=block\n"));
}

/// One pause mark of `id` at `at`, through the binary.
fn pause(store: &Path, id: &str, at: &str) {
    stdout_is(&run(&pause_args(store, id, at, PTR2)), &format!("goal marked id={id} kind=pause\n"));
}

// ---------------------------------------------------------------- planted rows (each with its newline)

fn planted_add(id: &str, at: &str) -> String {
    format!("{{\"op\":\"add\",\"id\":\"{id}\",\"at\":\"{at}\",\"by\":\"orch-a\",\"title\":\"goal {id}\",\"done_when\":\"the line is done\",\"source\":\"{PTR}\"}}\n")
}

fn planted_close(id: &str, at: &str, status: &str, r: &str, reason: &str) -> String {
    format!("{{\"op\":\"close\",\"id\":\"{id}\",\"at\":\"{at}\",\"by\":\"orch-a\",\"status\":\"{status}\",\"ref\":\"{r}\",\"reason\":\"{reason}\"}}\n")
}

fn planted_reword(id: &str, at: &str) -> String {
    format!("{{\"op\":\"reword\",\"id\":\"{id}\",\"at\":\"{at}\",\"by\":\"orch-a\",\"done_when\":\"the line moved\",\"reason\":\"the operator moved it\"}}\n")
}

fn planted_block(id: &str, at: &str, waiting: &str, until: &str) -> String {
    format!("{{\"op\":\"mark\",\"id\":\"{id}\",\"at\":\"{at}\",\"by\":\"orch-a\",\"kind\":\"block\",\"waiting\":\"{waiting}\",\"until\":\"{until}\"}}\n")
}

fn planted_pause(id: &str, at: &str, r: &str) -> String {
    format!("{{\"op\":\"mark\",\"id\":\"{id}\",\"at\":\"{at}\",\"by\":\"orch-a\",\"kind\":\"pause\",\"ref\":\"{r}\"}}\n")
}

fn planted_unmark(id: &str, at: &str, kind: &str) -> String {
    format!("{{\"op\":\"unmark\",\"id\":\"{id}\",\"at\":\"{at}\",\"by\":\"orch-a\",\"kind\":\"{kind}\"}}\n")
}

/// One planted block mark of `g-a` at `M1`, open until `U1`.
fn block1() -> String {
    BLOCK_ROW_U1.to_string() + "\n"
}

/// The add row of g-a as the binary writes it (title `goal g-a`), with its newline.
fn add_a() -> String {
    format!("{ADD_A}\n")
}

/// The six goal calls of criterion 3 on one store: the three reads, then three writes that are valid on a
/// store holding g-a with no open mark.
fn six_calls(store: &Path) -> Vec<Vec<String>> {
    vec![list_args(store), show_args(store, "g-a"), check_args(store, "g-a"), add_args(store, "g-new", M5), block_args(store, "g-a", M5, WAITING, U6), pause_args(store, "g-a", M5, PTR2)]
}

/// Every goal verb and `ticket intake --goal-store` on one store: each exits 2 with the one line, prints
/// nothing on stdout, and leaves the store byte for byte unchanged. The intake ticket is under `g-a`.
fn all_refused(fx: &Fx, store: &Path, line: &str) {
    let before = snap(store);
    for (i, a) in six_calls(store).iter().enumerate() {
        let o = run(a);
        assert_eq!(code(&o), 2, "call {i}: stderr: {}", err(&o));
        assert_eq!(err(&o), format!("{line}\n"), "call {i}");
        assert!(out(&o).is_empty(), "call {i} printed: {}", out(&o));
    }
    let o = intake(fx, "g-a", store);
    assert_eq!(code(&o), 2, "intake: stderr: {}", err(&o));
    assert_eq!(err(&o), format!("{line}\n"), "intake");
    assert!(out(&o).is_empty(), "intake printed: {}", out(&o));
    unchanged(store, &before);
}

// ---------------------------------------------------------------- criterion 1: mark and unmark writes

/// Criterion 1, the good cases: each verb exits 0 with its line and appends its row byte for byte, keys in the
/// written order; a block mark whose `until` is `at` plus four hours exactly is taken, and a block mark past
/// its `until` is renewed by a new mark.
#[test]
fn c1_mark_and_unmark_writes() {
    let t = Tmp::new();
    let store = t.store();
    seed(&store, &["g-a"]);
    stdout_is(&run(&block_args(&store, "g-a", M1, WAITING, U4)), "goal marked id=g-a kind=block\n");
    assert_eq!(text(&store), format!("{}{}\n", add_a(), BLOCK_ROW_1), "the block row");
    stdout_is(&run(&unmark_args(&store, "g-a", M2, "block")), "goal unmarked id=g-a kind=block\n");
    stdout_is(&run(&pause_args(&store, "g-a", M3, PTR2)), "goal marked id=g-a kind=pause\n");
    assert_eq!(text(&store), format!("{}{}\n{}\n{}\n", add_a(), BLOCK_ROW_1, UNMARK_BLOCK_ROW, PAUSE_ROW), "the pause row");
    stdout_is(&run(&unmark_args(&store, "g-a", M4, "pause")), "goal unmarked id=g-a kind=pause\n");
    // the renewal: the block of M5 ends at its own `until`, and a new mark starts there
    stdout_is(&run(&block_args(&store, "g-a", M5, "WAITING-335", U5)), "goal marked id=g-a kind=block\n");
    let mut renew = block_args(&store, "g-a", U5, "WAITING-336", "2026-12-04T06:50:00Z");
    renew[9] = s("orch-b");
    stdout_is(&run(&renew), "goal marked id=g-a kind=block\n");
    let want = [ADD_A, BLOCK_ROW_1, UNMARK_BLOCK_ROW, PAUSE_ROW, UNMARK_PAUSE_ROW, BLOCK_ROW_5, BLOCK_ROW_RENEW].iter().map(|l| format!("{l}\n")).collect::<String>();
    assert_eq!(text(&store), want, "the rows byte for byte, in key order");
}

/// Criterion 1, the hostile inputs judged on the store: each exits 1 with its one line, and the store is
/// unchanged. g-a holds an open block mark (until `U1`) and an open pause mark, g-b is closed, g-c is bare.
#[test]
fn c1_mark_and_unmark_refusals_of_the_store() {
    let t = Tmp::new();
    let store = t.store();
    seed(&store, &["g-a", "g-b", "g-c"]);
    stdout_is(&run(&close_args(&store, "g-b", M1, "dropped", "", "folded")), "goal closed id=g-b state=dropped\n");
    block(&store, "g-a");
    pause(&store, "g-a", M2);
    let before = snap(&store);
    let cases: Vec<(&str, Vec<String>, &str)> = vec![
        ("an id not in the store", block_args(&store, "g-zzz", M3, WAITING, U4), NOT_IN_STORE),
        ("an id not in the store, a pause mark", pause_args(&store, "g-zzz", M3, PTR2), NOT_IN_STORE),
        ("an id not in the store, an unmark", unmark_args(&store, "g-zzz", M3, "pause"), NOT_IN_STORE),
        ("a closed id", block_args(&store, "g-b", M3, WAITING, U4), ALREADY_CLOSED),
        ("a closed id, a pause mark", pause_args(&store, "g-b", M3, PTR2), ALREADY_CLOSED),
        ("a closed id, an unmark", unmark_args(&store, "g-b", M3, "block"), ALREADY_CLOSED),
        ("a time before the last row of the id, a pause mark", pause_args(&store, "g-a", M1_LESS, PTR2), BEFORE_LAST),
        ("a time before the last row of the id, an unmark", unmark_args(&store, "g-a", M1_LESS, "pause"), BEFORE_LAST),
        ("a block mark while a block mark is open", block_args(&store, "g-a", M2, WAITING, U4), BLOCK_OPEN),
        ("a block mark while a block mark is open, one second before it ends", block_args(&store, "g-a", U1_LESS, WAITING, U4), BLOCK_OPEN),
        ("a pause mark on a paused goal", pause_args(&store, "g-a", M3, PTR2), PAUSED),
        ("an unmark of a kind with no open mark", unmark_args(&store, "g-c", M3, "block"), NO_BLOCK),
        ("an unmark of a kind with no open mark, a pause", unmark_args(&store, "g-c", M3, "pause"), NO_PAUSE),
        ("an unmark of a block past its until", unmark_args(&store, "g-a", U1, "block"), NO_BLOCK),
    ];
    // every case is judged, and the failures are reported together, so a red names each case it caught
    let mut red: Vec<String> = Vec::new();
    for (label, args, line) in &cases {
        let o = run(args);
        if code(&o) != 1 || !out(&o).is_empty() || err(&o) != format!("{line}\n") {
            red.push(format!("{label}: exit {}, stdout {:?}, stderr {:?}", code(&o), out(&o), err(&o)));
        }
    }
    assert!(red.is_empty(), "a hostile input was not refused as pinned: {red:#?}");
    unchanged(&store, &before);
    // an unmark of a kind that is neither is a field rule
    refused_unchanged(&store, &run(&unmark_args(&store, "g-c", M3, "hold")), &format!("{REFUSED}{KIND_RULE}"), &before);
    // a block mark that was unmarked is no longer open: a second unmark of it is refused
    stdout_is(&run(&block_args(&store, "g-c", M1, "WAITING-1", U1)), "goal marked id=g-c kind=block\n");
    stdout_is(&run(&unmark_args(&store, "g-c", M2, "block")), "goal unmarked id=g-c kind=block\n");
    let before = snap(&store);
    refused_unchanged(&store, &run(&unmark_args(&store, "g-c", M3, "block")), NO_BLOCK, &before);
    // the control: the unmark of the pause of g-a is good once its time is not before the last row
    stdout_is(&run(&unmark_args(&store, "g-a", M3, "pause")), "goal unmarked id=g-a kind=pause\n");
}

/// Criterion 1, the hostile inputs judged on the fields and by the privacy scan: each exits 1 with its one
/// line, and the store is unchanged. Switch-off D (the write-time 4 h check removed) turns the 4 h + 1 s case
/// red; switch-off E (the privacy scan of the new fields removed) turns the `--ref` case red.
#[test]
fn c1_mark_field_rules() {
    let t = Tmp::new();
    let store = t.store();
    seed(&store, &["g-a"]);
    let before = snap(&store);
    let long = format!("WAITING-{}", "1".repeat(70));
    for w in ["WAITING-0", "WAITING-007", "waiting-5", "WAITING-1x", long.as_str()] {
        refused_unchanged(&store, &run(&block_args(&store, "g-a", M9, w, M9_4H)), &format!("{REFUSED}{WAITING_RULE}"), &before);
    }
    // until equal to at, before at, and at plus four hours and one second
    for u in [M9, "2026-12-04T08:59:59Z", M9_4H_1S] {
        refused_unchanged(&store, &run(&block_args(&store, "g-a", M9, WAITING, u)), &format!("{REFUSED}{UNTIL_SPAN_RULE}"), &before);
    }
    refused_unchanged(&store, &run(&block_args(&store, "g-a", M9, WAITING, "2026-12-04T25:00:00Z")), &format!("{REFUSED}{UNTIL_TIME_RULE}"), &before);
    refused_unchanged(&store, &run(&block_args(&store, "g-a", M9, WAITING, "2026-12-04 13:00:00Z")), &format!("{REFUSED}{UNTIL_TIME_RULE}"), &before);
    // a pause with an empty ref and with a ref that is not a pointer
    for r in ["", "ask A72"] {
        refused_unchanged(&store, &run(&pause_args(&store, "g-a", M9, r)), &format!("{REFUSED}{REF_RULE}"), &before);
    }
    // a well-formed pointer that holds the deny word: the field rule passes, the scan refuses and names the field
    refused_unchanged(&store, &run(&pause_args(&store, "g-a", M9, &format!("session:{DENY}"))), "harness: goal refused: field ref has a privacy hit (deny-token)", &before);
}

/// Criterion 1, usage (exit 2, the store unchanged): a missing `--kind`, an unknown `--kind`, a flag of the
/// other kind, a flag of the kind that is missing, and an unknown option.
#[test]
fn c1_mark_usage_errors() {
    let t = Tmp::new();
    let store = t.store();
    seed(&store, &["g-a"]);
    let before = snap(&store);
    let mut no_kind = block_args(&store, "g-a", M1, WAITING, U4);
    no_kind.truncate(10);
    refused2(&run(&no_kind), "harness: error: --kind is required");
    let mut hold = block_args(&store, "g-a", M1, WAITING, U4);
    hold[11] = s("hold");
    refused2(&run(&hold), "harness: error: kind must be block or pause");
    let mut pause_waiting = pause_args(&store, "g-a", M1, PTR2);
    pause_waiting.extend([s("--waiting"), s(WAITING)]);
    refused2(&run(&pause_waiting), "harness: error: --waiting is taken only with --kind block");
    let mut pause_until = pause_args(&store, "g-a", M1, PTR2);
    pause_until.extend([s("--until"), s(U4)]);
    refused2(&run(&pause_until), "harness: error: --until is taken only with --kind block");
    let mut block_ref = block_args(&store, "g-a", M1, WAITING, U4);
    block_ref.extend([s("--ref"), s(PTR2)]);
    refused2(&run(&block_ref), "harness: error: --ref is taken only with --kind pause");
    let mut no_waiting = block_args(&store, "g-a", M1, WAITING, U4);
    no_waiting.drain(12..14);
    refused2(&run(&no_waiting), "harness: error: --waiting is required");
    let mut no_until = block_args(&store, "g-a", M1, WAITING, U4);
    no_until.truncate(14);
    refused2(&run(&no_until), "harness: error: --until is required");
    let mut no_ref = pause_args(&store, "g-a", M1, PTR2);
    no_ref.truncate(12);
    refused2(&run(&no_ref), "harness: error: --ref is required");
    let mut no_kind_u = unmark_args(&store, "g-a", M1, "block");
    no_kind_u.truncate(10);
    refused2(&run(&no_kind_u), "harness: error: --kind is required");
    let mut extra = block_args(&store, "g-a", M1, WAITING, U4);
    extra.extend([s("--reason"), s("x")]);
    refused2(&run(&extra), "harness: error: unknown option");
    let mut extra_u = unmark_args(&store, "g-a", M1, "block");
    extra_u.extend([s("--ref"), s(PTR2)]);
    refused2(&run(&extra_u), "harness: error: unknown option");
    refused2(&run(&[s("goal"), s("mark")]), "harness: error: --store is required");
    refused2(&run(&[s("goal"), s("unmark")]), "harness: error: --store is required");
    // the flags complete, the store relative: the path rule follows the required flags
    let mut relative = block_args(&store, "g-a", M1, WAITING, U4);
    relative[3] = s("goal.jsonl");
    refused2(&run(&relative), "harness: error: --store must be an absolute path");
    unchanged(&store, &before);
}

// ---------------------------------------------------------------- criterion 2: time order with close and reword

/// Criterion 2: a close and a reword dated before a mark row of the id are refused; the same time is taken.
/// Switch-off F (last_at ignores mark rows) turns the one-second-before cases red.
#[test]
fn c2_time_order_with_close_and_reword() {
    let t = Tmp::new();
    let store = t.store();
    seed(&store, &["g-a"]);
    block(&store, "g-a");
    let before = snap(&store);
    refused_unchanged(&store, &run(&close_args(&store, "g-a", M1_LESS, "met", PTR2, "")), BEFORE_LAST, &before);
    refused_unchanged(&store, &run(&reword_args(&store, "g-a", M1_LESS)), BEFORE_LAST, &before);
    // the mark's own time is taken, by the reword and then by the close
    stdout_is(&run(&reword_args(&store, "g-a", M1)), "goal reworded id=g-a changes=1\n");
    stdout_is(&run(&close_args(&store, "g-a", M1, "met", PTR2, "")), "goal closed id=g-a state=met\n");
    assert_eq!(text(&store), format!("{}{}\n{}\n{}\n", add_a(), BLOCK_ROW_U1, REWORD_ROW, CLOSE_ROW), "the rows byte for byte");
    // an unmark row is a last row too
    let s2 = t.named("second.jsonl", "");
    seed(&s2, &["g-a"]);
    block(&s2, "g-a");
    stdout_is(&run(&unmark_args(&s2, "g-a", M2, "block")), "goal unmarked id=g-a kind=block\n");
    let before = snap(&s2);
    refused_unchanged(&s2, &run(&close_args(&s2, "g-a", M1, "met", PTR2, "")), BEFORE_LAST, &before);
    refused_unchanged(&s2, &run(&reword_args(&s2, "g-a", M1)), BEFORE_LAST, &before);
    stdout_is(&run(&close_args(&s2, "g-a", M2, "met", PTR2, "")), "goal closed id=g-a state=met\n");
    // a planted store with a close row dated before a mark row of its id
    let bad = t.named("bad.jsonl", format!("{}{}{}", add_a(), block1(), planted_close("g-a", "2026-12-04T01:30:00Z", "met", PTR2, "")));
    refused2(&run(&list_args(&bad)), &bad_row(3, "close is before the last row of its id"));
}

/// Criterion 2: a close of a paused goal exits 0, and the pause no longer counts against the cap.
#[test]
fn c2_close_of_a_paused_goal() {
    let t = Tmp::new();
    let store = t.store();
    seed(&store, &["g-a", "g-b", "g-c"]);
    pause(&store, "g-b", M1);
    stdout_is(&run(&add_args(&store, "g-d", M1)), "goal added id=g-d state=open\n");
    stdout_is(&run(&close_args(&store, "g-b", M2, "dropped", "", "folded")), "goal closed id=g-b state=dropped\n");
    let before = snap(&store);
    refused_unchanged(&store, &run(&add_args(&store, "g-e", M3)), &format!("{REFUSED}3 goals are active: g-a, g-c, g-d"), &before);
    // the closed goal takes no unmark, and shows its closed line after the pause mark
    refused_unchanged(&store, &run(&unmark_args(&store, "g-b", M3, "pause")), ALREADY_CLOSED, &before);
    stdout_is(
        &run(&show_args(&store, "g-b")),
        "goal id=g-b state=dropped\ntitle: goal g-b\ndone_when: the line is done\nadded 2026-12-04T01:00:00Z by orch-a source: pr:owner/repo#7\nmarked 2026-12-04T02:00:00Z by orch-a pause ref: pr:owner/repo#9\nclosed 2026-12-04T02:10:00Z by orch-a reason: folded\n",
    );
}

// ---------------------------------------------------------------- criterion 3: the store lint

/// Criterion 3: each planted hand-written store is exit 2 from `goal list`, `goal show`, `goal check`, `goal
/// add`, `goal mark` and `ticket intake --goal-store`, with an empty stdout and the one lint line, and nothing
/// is written. Switch-off C (the mark-before-add rule removed) turns the first case red.
#[test]
fn c3_planted_bad_mark_rows_refuse_every_verb() {
    let add = planted_add("g-a", TA);
    let block1 = block1();
    let close = planted_close("g-a", M1, "met", PTR2, "");
    let early = "2026-12-04T01:30:00Z";
    let cases: Vec<(&str, String, String)> = vec![
        ("a mark row before the add row of its id", format!("{}{add}", block1), bad_row(1, "mark names no earlier added id")),
        ("a mark row after the close of its id", format!("{add}{close}{}", planted_block("g-a", M2, WAITING, U4)), bad_row(3, "mark follows the close of its id")),
        ("a pause mark row after the close of its id", format!("{add}{close}{}", planted_pause("g-a", M2, PTR2)), bad_row(3, "mark follows the close of its id")),
        ("a mark row dated before the last row of its id", format!("{add}{}{}", planted_block("g-a", M2, WAITING, U4), planted_pause("g-a", M1, PTR2)), bad_row(3, "mark is before the last row of its id")),
        ("an unmark before the add row of its id", format!("{}{add}", planted_unmark("g-a", M1, "block")), bad_row(1, UNMARK_RULE)),
        ("an unmark with no open mark of its kind", format!("{add}{}", planted_unmark("g-a", M1, "block")), bad_row(2, UNMARK_RULE)),
        ("an unmark of a pause that was never marked", format!("{add}{}{}", block1, planted_unmark("g-a", M2, "pause")), bad_row(3, UNMARK_RULE)),
        ("an unmark after the close", format!("{add}{block1}{close}{}", planted_unmark("g-a", M2, "block")), bad_row(4, UNMARK_RULE)),
        ("an unmark of a block past its until", format!("{add}{block1}{}", planted_unmark("g-a", U1, "block")), bad_row(3, UNMARK_RULE)),
        ("an unmark dated before the last row of its id", format!("{add}{block1}{}", planted_unmark("g-a", M1_LESS, "block")), bad_row(3, UNMARK_RULE)),
        ("a second block mark while the first is open", format!("{add}{block1}{}", planted_block("g-a", M2, WAITING, U4)), bad_row(3, "a block mark while another block mark of its id is open")),
        ("a second pause mark on a paused id", format!("{add}{}{}", planted_pause("g-a", M1, PTR2), planted_pause("g-a", M2, PTR2)), bad_row(3, "a pause mark while its id is paused")),
        ("a block row with until 5 h after its at", format!("{add}{}", planted_block("g-a", M1, WAITING, "2026-12-04T07:00:00Z")), bad_row(2, UNTIL_SPAN_RULE)),
        ("a block row with until equal to its at", format!("{add}{}", planted_block("g-a", M1, WAITING, M1)), bad_row(2, UNTIL_SPAN_RULE)),
        ("a block row with waiting WAITING-007", format!("{add}{}", planted_block("g-a", M1, "WAITING-007", U1)), bad_row(2, WAITING_RULE)),
        ("a block row with waiting WAITING-0", format!("{add}{}", planted_block("g-a", M1, "WAITING-0", U1)), bad_row(2, WAITING_RULE)),
        ("a mark row with an extra key", format!("{add}{}", block1.replace("\"kind\":\"block\",", "\"kind\":\"block\",\"x\":\"1\",")), bad_row(2, KEY_SET)),
        ("a block mark row without its until", format!("{add}{}", block1.replace(",\"until\":\"2026-12-04T03:00:00Z\"", "")), bad_row(2, KEY_SET)),
        ("a mark row with a kind that is neither", format!("{add}{}", block1.replace("\"kind\":\"block\"", "\"kind\":\"hold\"")), bad_row(2, KIND_RULE)),
        ("a pause mark row with an empty ref", format!("{add}{}", planted_pause("g-a", M1, "")), bad_row(2, REF_RULE)),
        ("a pause mark row with a ref that is not a pointer", format!("{add}{}", planted_pause("g-a", M1, "ask A72")), bad_row(2, REF_RULE)),
        ("an unmark row with an extra key", format!("{add}{block1}{}", planted_unmark("g-a", M2, "block").replace("\"kind\":\"block\"", "\"kind\":\"block\",\"waiting\":\"WAITING-343\"")), bad_row(3, KEY_SET)),
        ("an unmark row with a kind that is neither", format!("{add}{block1}{}", planted_unmark("g-a", M2, "hold")), bad_row(3, KIND_RULE)),
        ("a close row dated before a mark row of its id", format!("{add}{block1}{}", planted_close("g-a", early, "met", PTR2, "")), bad_row(3, "close is before the last row of its id")),
        ("a reword row dated before a mark row of its id", format!("{add}{block1}{}", planted_reword("g-a", early)), bad_row(3, "reword is before the last row of its id")),
        ("op reopen", add.replace("\"op\":\"add\"", "\"op\":\"reopen\""), bad_row(1, OP_RULE)),
    ];
    // every case is judged, and the failures are reported together, so a red names each case it caught
    let fx = Fx::new();
    let mut red: Vec<String> = Vec::new();
    for (i, (label, body, line)) in cases.iter().enumerate() {
        let path = fx.root.join(format!("store-{i:02}.jsonl"));
        fs::write(&path, body).unwrap();
        let o = run(&list_args(&path));
        if code(&o) != 2 || !out(&o).is_empty() || err(&o) != format!("{line}\n") {
            red.push(format!("{label}: exit {}, stdout {:?}, stderr {:?}", code(&o), out(&o), err(&o)));
        }
    }
    assert!(red.is_empty(), "a bad mark row was not refused as pinned: {red:#?}");
    for (i, (_, _, line)) in cases.iter().enumerate() {
        all_refused(&fx, &fx.root.join(format!("store-{i:02}.jsonl")), line);
    }
    // the control: the same rows, each good, and every verb runs
    let good = format!("{add}{block1}{}{}{}{}", planted_unmark("g-a", M2, "block"), planted_pause("g-a", M3, PTR2), planted_unmark("g-a", M4, "pause"), planted_reword("g-a", M5));
    let path = fx.root.join("good.jsonl");
    fs::write(&path, &good).unwrap();
    for a in six_calls(&path) {
        let o = run(&a);
        assert_eq!(code(&o), 0, "{a:?}: {}", err(&o));
    }
    stdout_is(&run(&list_args(&path)), "goal id=g-a state=open\ngoal id=g-new state=open\ngoal open=2 met=0 dropped=0\n");
    accepted(&fx, &intake(&fx, "g-a", &path));
}

/// Criterion 3, privacy: a stored `ref` and a stored `waiting` field that hold a listed token make the reads
/// exit 2, naming the line and the field, never the value. Switch-off E (the privacy scan of the new fields
/// removed) turns both cases red.
#[test]
fn c3_privacy_hit_in_a_stored_mark_field() {
    let t = Tmp::new();
    let add = planted_add("g-a", TA);
    let store = t.named("ref.jsonl", format!("{add}{}", planted_pause("g-a", M1, &format!("session:{DENY}"))));
    let line = "harness: error: the goal store has a privacy hit at line 2 in field ref (deny-token)";
    refused2(&run(&list_args(&store)), line);
    refused2(&run(&show_args(&store, "g-a")), line);
    // the waiting value passes its field rule, and is listed only under the second list
    let store = t.named("waiting.jsonl", format!("{add}{}", planted_block("g-a", M1, "WAITING-5", U1)));
    stdout_is(&run(&list_args(&store)), "goal id=g-a state=open\ngoal open=1 met=0 dropped=0\n");
    let line = "harness: error: the goal store has a privacy hit at line 2 in field waiting (deny-token)";
    refused2(&run_with(&list_args(&store), "waiting-5"), line);
    refused2(&run_with(&check_args(&store, "g-a"), "waiting-5"), line);
}

// ---------------------------------------------------------------- criterion 4: the cap

const CAP3: &str = "harness: goal refused: 3 goals are active: g-a, g-b, g-c";

/// Criterion 4 (plan AC 4): with g-a, g-b and g-c open, an add of g-d exits 1, the store is unchanged and the
/// line names the three; a block mark frees no slot; a pause frees one. Switch-off A (the cap step in add
/// removed) turns this red.
#[test]
fn c4_add_refused_at_the_cap() {
    let t = Tmp::new();
    let store = t.store();
    seed(&store, &["g-a", "g-b", "g-c"]);
    let before = snap(&store);
    refused_unchanged(&store, &run(&add_args(&store, "g-d", M1)), CAP3, &before);
    // a block does not free a slot
    block(&store, "g-b");
    let before = snap(&store);
    refused_unchanged(&store, &run(&add_args(&store, "g-d", M2)), CAP3, &before);
    // a pause does
    pause(&store, "g-b", M2);
    stdout_is(&run(&add_args(&store, "g-d", M3)), "goal added id=g-d state=open\n");
}

/// Criterion 4, the second case: a close frees the slot; and a repeated id while the cap is full gets the
/// repeated-id refusal, not the cap text.
#[test]
fn c4_close_frees_a_slot_and_the_repeated_id_comes_first() {
    let t = Tmp::new();
    let store = t.store();
    seed(&store, &["g-a", "g-b", "g-c"]);
    let before = snap(&store);
    refused_unchanged(&store, &run(&add_args(&store, "g-a", M1)), REPEATED, &before);
    stdout_is(&run(&close_args(&store, "g-b", M1, "dropped", "", "folded")), "goal closed id=g-b state=dropped\n");
    stdout_is(&run(&add_args(&store, "g-d", M2)), "goal added id=g-d state=open\n");
}

/// Criterion 4: the cap is not a lint rule. A hand-written store with four active goals lints, `list` prints
/// four lines, and an add of a fifth exits 1 naming the four.
#[test]
fn c4_a_hand_written_store_of_four_active_goals_lints() {
    let t = Tmp::new();
    let ids = ["g-a", "g-b", "g-c", "g-d"];
    let body: String = ids.iter().map(|id| planted_add(id, TA)).collect();
    let store = t.named("four.jsonl", body);
    let listing = ids.iter().map(|id| format!("goal id={id} state=open\n")).collect::<String>();
    stdout_is(&run(&list_args(&store)), &format!("{listing}goal open=4 met=0 dropped=0\n"));
    let before = snap(&store);
    refused_unchanged(&store, &run(&add_args(&store, "g-e", M1)), "harness: goal refused: 4 goals are active: g-a, g-b, g-c, g-d", &before);
}

/// Criterion 4, the dodge: with g-a, g-c and g-d active and g-b paused, an unmark of the pause exits 1, the
/// store is unchanged and the line names the three; after a close of g-d it exits 0. Switch-off B (the cap
/// check in unmark removed) turns this red.
#[test]
fn c4_the_dodge_unmark_of_a_pause_at_the_cap() {
    let t = Tmp::new();
    let store = t.store();
    seed(&store, &["g-a", "g-b", "g-c"]);
    pause(&store, "g-b", M1);
    stdout_is(&run(&add_args(&store, "g-d", M1)), "goal added id=g-d state=open\n");
    let before = snap(&store);
    refused_unchanged(&store, &run(&unmark_args(&store, "g-b", M2, "pause")), "harness: goal refused: 3 goals are active: g-a, g-c, g-d", &before);
    stdout_is(&run(&close_args(&store, "g-d", M2, "dropped", "", "folded")), "goal closed id=g-d state=dropped\n");
    stdout_is(&run(&unmark_args(&store, "g-b", M3, "pause")), "goal unmarked id=g-b kind=pause\n");
}

// ---------------------------------------------------------------- criterion 5: a paused goal stays open

/// Criterion 5: with g-b paused and block-marked in one store, `list`, `check` and `ticket intake
/// --goal-store` still see an open goal; the same intake on a store with a bad mark row exits 2 with the lint
/// line of criterion 3.
#[test]
fn c5_a_paused_goal_stays_open() {
    let t = Tmp::new();
    let store = t.store();
    seed(&store, &["g-a", "g-b", "g-c"]);
    stdout_is(&run(&block_args(&store, "g-b", M1, WAITING, U4)), "goal marked id=g-b kind=block\n");
    pause(&store, "g-b", M2);
    stdout_is(&run(&list_args(&store)), "goal id=g-a state=open\ngoal id=g-b state=open\ngoal id=g-c state=open\ngoal open=3 met=0 dropped=0\n");
    stdout_is(&run(&check_args(&store, "g-b")), "goal ok id=g-b state=open\n");
    let fx = Fx::new();
    let before = snap(&store);
    accepted(&fx, &intake(&fx, "g-b", &store));
    unchanged(&store, &before);
    // the same intake on a store with a bad mark row
    let good = text(&store);
    let n = good.lines().count() + 1;
    let bad = t.named("bad.jsonl", format!("{good}{}", planted_pause("g-zzz", M3, PTR2)));
    let o = intake(&fx, "g-b", &bad);
    assert_eq!(code(&o), 2, "stderr: {}", err(&o));
    assert_eq!(err(&o), format!("{}\n", bad_row(n, "mark names no earlier added id")));
    assert!(out(&o).is_empty(), "intake printed: {}", out(&o));
}

/// The `added` line of a goal the binary adds at `TA`.
const ADDED_B: &str = "added 2026-12-04T01:00:00Z by orch-a source: pr:owner/repo#7\n";
const HEAD_B: &str = "goal id=g-b state=open\ntitle: goal g-b\ndone_when: the line is done\n";

/// Criterion 5: `show` prints the marked lines in store order, between the add line and any closed line.
#[test]
fn c5_show_prints_the_marked_lines_in_store_order() {
    let t = Tmp::new();
    let store = t.store();
    seed(&store, &["g-b"]);
    block(&store, "g-b");
    stdout_is(&run(&unmark_args(&store, "g-b", M2, "block")), "goal unmarked id=g-b kind=block\n");
    pause(&store, "g-b", M3);
    stdout_is(&run(&reword_args(&store, "g-b", M4)), "goal reworded id=g-b changes=1\n");
    stdout_is(&run(&unmark_args(&store, "g-b", M5, "pause")), "goal unmarked id=g-b kind=pause\n");
    stdout_is(
        &run(&show_args(&store, "g-b")),
        "goal id=g-b state=open\ntitle: goal g-b\ndone_when: the line moved\ndone_when_changes: 1\nadded 2026-12-04T01:00:00Z by orch-a source: pr:owner/repo#7\nmarked 2026-12-04T02:00:00Z by orch-a block waiting=WAITING-343 until=2026-12-04T03:00:00Z\nunmarked 2026-12-04T02:10:00Z by orch-a block\nmarked 2026-12-04T02:20:00Z by orch-a pause ref: pr:owner/repo#9\nreworded 2026-12-04T02:30:00Z by orch-a was: the line is done reason: the operator moved it\nunmarked 2026-12-04T02:40:00Z by orch-a pause\n",
    );
}

/// Criterion 5: a paused and blocked goal shows both marked lines and the closed line last; a goal with no
/// reword and no mark row shows the same bytes as at base.
#[test]
fn c5_show_of_a_paused_blocked_and_of_a_bare_goal() {
    let t = Tmp::new();
    let store = t.store();
    seed(&store, &["g-b", "g-c"]);
    stdout_is(&run(&block_args(&store, "g-b", M1, WAITING, U4)), "goal marked id=g-b kind=block\n");
    pause(&store, "g-b", M2);
    let marks = "marked 2026-12-04T02:00:00Z by orch-a block waiting=WAITING-343 until=2026-12-04T06:00:00Z\nmarked 2026-12-04T02:10:00Z by orch-a pause ref: pr:owner/repo#9\n";
    stdout_is(&run(&show_args(&store, "g-b")), &format!("{HEAD_B}{ADDED_B}{marks}"));
    stdout_is(&run(&show_args(&store, "g-c")), "goal id=g-c state=open\ntitle: goal g-c\ndone_when: the line is done\nadded 2026-12-04T01:00:00Z by orch-a source: pr:owner/repo#7\n");
    stdout_is(&run(&close_args(&store, "g-b", M3, "dropped", "", "folded")), "goal closed id=g-b state=dropped\n");
    stdout_is(&run(&show_args(&store, "g-b")), &format!("goal id=g-b state=dropped\ntitle: goal g-b\ndone_when: the line is done\n{ADDED_B}{marks}closed 2026-12-04T02:20:00Z by orch-a reason: folded\n"));
}

// ---------------------------------------------------------------- criterion 6: old stores

/// The three example rows of the doc's row section before this ticket, byte for byte.
const DOC_ROW_1: &str = r#"{"op":"add","id":"gs-video-1","at":"2026-11-26T23:49:00Z","by":"orch-a","title":"video 1 ships","done_when":"the first video is published","source":"pr:owner/repo#7"}"#;
const DOC_ROW_2: &str = r#"{"op":"reword","id":"gs-video-1","at":"2026-11-27T00:40:00Z","by":"orch-a","done_when":"the first video is published and linked from the menu","reason":"WAITING-229: the operator asked for a link"}"#;
const DOC_ROW_3: &str = r#"{"op":"close","id":"gs-harness","at":"2026-11-27T01:16:00Z","by":"orch-a","status":"met","ref":"pr:owner/repo#9","reason":""}"#;

/// A store of three goals (open, met, dropped) as the goal-store tests built it before this ticket, row for row.
const OLD_ADD_1: &str = r#"{"op":"add","id":"gs-video-1","at":"2026-11-26T23:49:00Z","by":"orch-a","title":"video 1 ships","done_when":"the first video is published","source":"pr:owner/repo#7"}"#;
const OLD_ADD_2: &str = r#"{"op":"add","id":"gs-harness","at":"2026-11-26T23:49:00Z","by":"orch-a","title":"harness runs clean","done_when":"the gate passes on the new head","source":"~/notes/ask-228"}"#;
const OLD_ADD_3: &str = r#"{"op":"add","id":"bw-harness-running","at":"2026-11-26T23:49:00Z","by":"orch-a","title":"bw keeps a seat running","done_when":"a seat ends by itself","source":"cmd:harness goal list"}"#;
const OLD_CLOSE_1: &str = r#"{"op":"close","id":"gs-harness","at":"2026-11-27T01:16:00Z","by":"orch-a","status":"met","ref":"pr:owner/repo#9","reason":""}"#;
const OLD_CLOSE_2: &str = r#"{"op":"close","id":"bw-harness-running","at":"2026-11-27T01:16:00Z","by":"orch-a","status":"dropped","ref":"","reason":"folded into the harness goal"}"#;

/// Criterion 6: a store written before this ticket reads as at base. The three goals the goal-store tests
/// pinned give the base `list` and `show` output and exit 0. The three example rows of the doc end with a close
/// of an id that has no add row, so that store is damaged at base as here, with the same line; with a CR LF
/// line end on the second row it is `not one JSON object of strings`, as at base.
#[test]
fn c6_old_stores_read_as_at_base() {
    let t = Tmp::new();
    let three = [OLD_ADD_1, OLD_ADD_2, OLD_ADD_3, OLD_CLOSE_1, OLD_CLOSE_2].iter().map(|l| format!("{l}\n")).collect::<String>();
    let store = t.named("three.jsonl", three);
    stdout_is(&run(&list_args(&store)), "goal id=gs-video-1 state=open\ngoal id=gs-harness state=met\ngoal id=bw-harness-running state=dropped\ngoal open=1 met=1 dropped=1\n");
    stdout_is(&run(&show_args(&store, "gs-video-1")), "goal id=gs-video-1 state=open\ntitle: video 1 ships\ndone_when: the first video is published\nadded 2026-11-26T23:49:00Z by orch-a source: pr:owner/repo#7\n");
    stdout_is(&run(&show_args(&store, "gs-harness")), "goal id=gs-harness state=met\ntitle: harness runs clean\ndone_when: the gate passes on the new head\nadded 2026-11-26T23:49:00Z by orch-a source: ~/notes/ask-228\nclosed 2026-11-27T01:16:00Z by orch-a ref: pr:owner/repo#9\n");
    stdout_is(
        &run(&show_args(&store, "bw-harness-running")),
        "goal id=bw-harness-running state=dropped\ntitle: bw keeps a seat running\ndone_when: a seat ends by itself\nadded 2026-11-26T23:49:00Z by orch-a source: cmd:harness goal list\nclosed 2026-11-27T01:16:00Z by orch-a reason: folded into the harness goal\n",
    );
    // the doc's three example rows: the third names an id with no add row
    let doc = format!("{DOC_ROW_1}\n{DOC_ROW_2}\n{DOC_ROW_3}\n");
    let store = t.named("doc.jsonl", &doc);
    let line = bad_row(3, "close names no earlier added id");
    refused2(&run(&list_args(&store)), &line);
    for id in ["gs-video-1", "gs-harness"] {
        refused2(&run(&show_args(&store, id)), &line);
    }
    // the hostile input: a CR LF line end on the second row
    let crlf = format!("{DOC_ROW_1}\n{DOC_ROW_2}\r\n{DOC_ROW_3}\n");
    let store = t.named("crlf.jsonl", crlf);
    let line = bad_row(2, "not one JSON object of strings");
    refused2(&run(&list_args(&store)), &line);
    for id in ["gs-video-1", "gs-harness"] {
        refused2(&run(&show_args(&store, id)), &line);
    }
}
