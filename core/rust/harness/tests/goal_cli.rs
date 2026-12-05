//! Process-level tests for `harness goal add | list | show | close | reword | check` (ticket goal-store,
//! WAITING-228; reword is A63, WAITING-229 Q4 A). The checks run the real binary as a child process and read
//! the real store file, so the exit-code contract (0 ok, 1 a refused input, 2 usage, setup or a damaged
//! store) is tested end to end. Rows, markers and the deny words are synthetic; the privacy list is injected
//! on the child only, and no test reads a deny-list variable or path.
#![cfg(unix)]
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_harness");
/// A synthetic deny word: the ONLY entry of the injected list. No clean fixture may contain it.
const DENY: &str = "zzdenyzz";
/// A synthetic word that is clean under `DENY`, so a row may hold it, and is a deny word under its own list.
const LATE_DENY: &str = "zqlatezq";
static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

const T0: &str = "2026-11-26T23:49:00Z";
const T1: &str = "2026-11-27T01:16:00Z";
const T2: &str = "2026-11-27T02:00:00Z";
const PTR: &str = "pr:owner/repo#7";
const PTR2: &str = "pr:owner/repo#9";
const TOKEN_LINE: &str = "harness: goal refused: id must be a plain token: lowercase letters, digits, dash, underscore or dot, at most 64 bytes, not . or ..";
const KEY_SET_LINE: &str = "harness: error: the goal store has a bad row at line 1: the keys are not the key set of its op";
const NOT_REGULAR: &str = "harness: error: the goal store is not a regular file";
const TOKEN_RULE: &str = "id must be a plain token: lowercase letters, digits, dash, underscore or dot, at most 64 bytes, not . or ..";
const BY_RULE: &str = "by must be a plain token: lowercase letters, digits, dash, underscore or dot, at most 64 bytes, not . or ..";
const DONE_LINE: &str = "done_when must be one non-blank line of at most 500 bytes";
const PLACE_LINE: &str = "done_when must be one non-blank line of at most 500 bytes, not only -, tbd or ?";
const REASON_LINE: &str = "reason must be one non-blank line of at most 500 bytes";
/// A time between `T0` and `T1`.
const T05: &str = "2026-11-27T00:30:00Z";

/// The head of the top-level usage line, pinned before this ticket's verb was registered: the text of
/// cli.rs from `usage: harness --version` up to and including `owed add|list|close ...`.
const USAGE_HEAD: &str = "usage: harness --version | privacy classes | privacy scan|explain <mode> | friction add|lint|patterns|close-check | status <ticket-file> ... | process start|stop|check|step <ticket> ... | evidence show|check|quote <ticket> ... | workspace create <ticket-file> ... | workspace check <ticket> ... | controls approval-message|write ... | permission approval-message|write ... | session check-name|record-start ... | lesson lint <path> ... | lesson lookup <lessons-dir> --ticket <ticket-file> --scope-file <file> | lane claim|release|list|admission-check ... | friction open|sweep|rank|suggest|triage|bind|page|controls-check|set-status ... | owed add|list|close ...";

/// The goal verbs named by the top-level usage line after `owed add|list|close ...`.
const USAGE_GOAL: &str = "| goal add|list|show|close|reword|check|mark|unmark|status ...";

const GOAL_USAGE: &str = "usage: harness goal add --store <absolute-file> --id <id> --at <YYYY-MM-DDTHH:MM:SSZ> --by <tag> --title <text> --done-when <line> --source <pointers> | goal list --store <absolute-file> [--open] | goal show --store <absolute-file> --id <id> | goal close --store <absolute-file> --id <id> --at <YYYY-MM-DDTHH:MM:SSZ> --by <tag> --status <met|dropped> (--ref <pointers> | --reason <text>) | goal reword --store <absolute-file> --id <id> --at <YYYY-MM-DDTHH:MM:SSZ> --by <tag> --done-when <line> --reason <line> | goal check --store <absolute-file> --id <id> | goal mark --store <absolute-file> --id <id> --at <YYYY-MM-DDTHH:MM:SSZ> --by <tag> --kind block --waiting <WAITING-n> --until <YYYY-MM-DDTHH:MM:SSZ> | goal mark --store <absolute-file> --id <id> --at <YYYY-MM-DDTHH:MM:SSZ> --by <tag> --kind pause --ref <pointers> | goal unmark --store <absolute-file> --id <id> --at <YYYY-MM-DDTHH:MM:SSZ> --by <tag> --kind <block|pause> | goal status --store <absolute-file> --lanes-dir <absolute-dir> --config <file> --tickets-dir <absolute-dir> --done-dir <absolute-dir> --groups <absolute-file> --at <YYYY-MM-DDTHH:MM:SSZ>";

struct Tmp(PathBuf);

impl Tmp {
    fn new() -> Tmp {
        let p = std::env::temp_dir().join(format!("goal-{}-{}", std::process::id(), SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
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

    /// A byte copy of the store made before a call, to compare the store against afterwards.
    fn copy_of(&self, store: &Path) -> Vec<u8> {
        let c = self.0.join("copy.jsonl");
        fs::copy(store, &c).unwrap();
        fs::read(&c).unwrap()
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The child with no config or list variable inherited: inputs arrive as flags or an explicit `.env`.
fn bare(program: &str) -> Command {
    let mut c = Command::new(program);
    c.env_remove("HARNESS_CONFIG")
        .env_remove("HARNESS_PRIVACY_LIST")
        .env_remove("HARNESS_PRIVACY_OLD_LIST")
        .env_remove("HARNESS_PRIVACY_LIST_SECRET");
    c
}

/// The usual child program: the harness binary.
fn base() -> Command {
    bare(BIN)
}

/// The usual child: the synthetic deny list injected as the secret.
fn run(args: &[String]) -> Output {
    run_with(args, DENY)
}

fn run_with(args: &[String], list: &str) -> Output {
    let mut c = base();
    c.args(args).env("HARNESS_PRIVACY_LIST_SECRET", list).stdin(Stdio::null());
    c.output().unwrap()
}

/// The child with no privacy list at all.
fn run_no_list(args: &[String]) -> Output {
    let mut c = base();
    c.args(args).stdin(Stdio::null());
    c.output().unwrap()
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

/// The store is byte-identical to the copy made before the call.
fn cmp(store: &Path, copy: &[u8]) {
    assert_eq!(fs::read(store).ok(), Some(copy.to_vec()), "a refused call changed the store");
}

/// A refused call: the exit code and one exact stderr line, and the store byte-identical to its copy.
fn refused_unchanged(store: &Path, o: &Output, want: i32, line: &str, copy: &[u8]) {
    if want == 1 {
        refused1(o, line);
    } else {
        refused2(o, line);
    }
    cmp(store, copy);
}

fn add_args(store: &Path, id: &str, at: &str, by: &str, title: &str, done: &str, source: &str) -> Vec<String> {
    vec![
        s("goal"), s("add"), s("--store"), ss(store), s("--id"), s(id), s("--at"), s(at), s("--by"), s(by), s("--title"), s(title), s("--done-when"), s(done), s("--source"), s(source),
    ]
}

fn close_args(store: &Path, id: &str, at: &str, by: &str, status: &str, r: &str, reason: &str) -> Vec<String> {
    let mut a = vec![s("goal"), s("close"), s("--store"), ss(store), s("--id"), s(id), s("--at"), s(at), s("--by"), s(by), s("--status"), s(status)];
    if !r.is_empty() || !reason.is_empty() {
        // an empty value is still a given flag (the pairing is judged on values)
        a.push(s(if reason.is_empty() { "--ref" } else { "--reason" }));
        a.push(s(if reason.is_empty() { r } else { reason }));
    }
    a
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

fn reword_args(store: &Path, id: &str, at: &str, by: &str, done: &str, reason: &str) -> Vec<String> {
    vec![
        s("goal"), s("reword"), s("--store"), ss(store), s("--id"), s(id), s("--at"), s(at), s("--by"), s(by), s("--done-when"), s(done), s("--reason"), s(reason),
    ]
}

/// A valid add of `gs-video-1` (the id every planted store holds).
fn seed(store: &Path) -> Output {
    run(&add_args(store, "gs-video-1", T0, "orch-a", "video 1 ships", "the first video is published", PTR))
}

/// The six verbs, each called with valid flags, on one store path, under one injected list.
fn every_verb(store: &Path, list: &str) -> Vec<Output> {
    let calls = [
        add_args(store, "gs-new", T2, "orch-a", "a second goal", "the line is done", PTR),
        list_args(store),
        show_args(store, "gs-video-1"),
        close_args(store, "gs-video-1", T2, "orch-a", "met", PTR2, ""),
        reword_args(store, "gs-video-1", T2, "orch-a", "the line moved", "the operator moved it"),
        check_args(store, "gs-video-1"),
    ];
    calls.iter().map(|a| run_with(a, list)).collect()
}

/// Every verb on a damaged store: exit 2, the one exact stderr line, nothing on stdout (so `check` never
/// prints `goal ok`), and the store byte-identical to what it held before the calls. The bytes are compared
/// only for a regular file: reading a fifo or a folder would block or fail for its own reason.
fn all_verbs_refused(store: &Path, line: &str) {
    let regular = fs::symlink_metadata(store).is_ok_and(|m| m.is_file());
    let before = if regular { Some(fs::read(store).unwrap()) } else { None };
    for (i, o) in every_verb(store, DENY).iter().enumerate() {
        assert_eq!(code(o), 2, "verb {i}: {}", err(o));
        assert_eq!(err(o), format!("{line}\n"), "verb {i}");
        assert!(out(o).is_empty(), "verb {i} printed on a damaged store: {}", out(o));
    }
    if regular {
        assert_eq!(Some(fs::read(store).unwrap()), before, "a refused call changed the store");
    }
}

/// One planted add row (with its newline) for a hand-written store.
fn planted_add(id: &str, at: &str, title: &str, done: &str, source: &str) -> String {
    format!("{{\"op\":\"add\",\"id\":\"{id}\",\"at\":\"{at}\",\"by\":\"orch-a\",\"title\":\"{title}\",\"done_when\":\"{done}\",\"source\":\"{source}\"}}\n")
}

/// One planted close row (with its newline) for a hand-written store.
fn planted_close(id: &str, at: &str, status: &str, r: &str, reason: &str) -> String {
    format!("{{\"op\":\"close\",\"id\":\"{id}\",\"at\":\"{at}\",\"by\":\"orch-a\",\"status\":\"{status}\",\"ref\":\"{r}\",\"reason\":\"{reason}\"}}\n")
}

/// One planted reword row (with its newline) for a hand-written store.
fn planted_reword(id: &str, at: &str, done: &str, reason: &str) -> String {
    format!("{{\"op\":\"reword\",\"id\":\"{id}\",\"at\":\"{at}\",\"by\":\"orch-a\",\"done_when\":\"{done}\",\"reason\":\"{reason}\"}}\n")
}

/// One good planted reword row of `gs-video-1`, written as the binary writes it.
fn reword1() -> String {
    planted_reword("gs-video-1", T1, "the line moved once", "the operator asked for it")
}

/// The number of stored rows of one op, counted on the bytes of the store.
fn rows_of(body: &str, op: &str) -> usize {
    body.lines().filter(|l| l.contains(&format!("{{\"op\":\"{op}\",\"id\":\"gs-video-1\""))).count()
}

/// The show lines of a goal with no reword row: the text the goal-store tests pinned before reword existed.
const SHOW_OPEN_1: &str = "goal id=gs-video-1 state=open\ntitle: video 1 ships\ndone_when: the first video is published\nadded 2026-11-26T23:49:00Z by orch-a source: pr:owner/repo#7\n";
const SHOW_MET: &str = "goal id=gs-harness state=met\ntitle: harness runs clean\ndone_when: the gate passes on the new head\nadded 2026-11-26T23:49:00Z by orch-a source: ~/notes/ask-228\nclosed 2026-11-27T01:16:00Z by orch-a ref: pr:owner/repo#9\n";
const SHOW_DROPPED: &str =
    "goal id=bw-harness-running state=dropped\ntitle: bw keeps a seat running\ndone_when: a seat ends by itself\nadded 2026-11-26T23:49:00Z by orch-a source: cmd:harness goal list\nclosed 2026-11-27T01:16:00Z by orch-a reason: folded into the harness goal\n";
const LIST_THREE: &str = "goal id=gs-video-1 state=open\ngoal id=gs-harness state=met\ngoal id=bw-harness-running state=dropped\ngoal open=1 met=1 dropped=1\n";
const LIST_OPEN_THREE: &str = "goal id=gs-video-1 state=open\ngoal open=1\n";

const ADD1: &str = r#"{"op":"add","id":"gs-video-1","at":"2026-11-26T23:49:00Z","by":"orch-a","title":"video 1 ships","done_when":"the first video is published","source":"pr:owner/repo#7"}"#;

/// One good planted add row.
fn add1() -> String {
    format!("{ADD1}\n")
}

/// A home-path shape, assembled at run time so the file holds no literal one.
fn home_path() -> String {
    ["/Us", "ers/", "zztester", "/proj"].concat()
}

/// A store of three goals (open, met, dropped), built through the binary.
fn three_goals(store: &Path) {
    assert_eq!(code(&seed(store)), 0);
    let o = run(&add_args(store, "gs-harness", T0, "orch-a", "harness runs clean", "the gate passes on the new head", "~/notes/ask-228"));
    assert_eq!(code(&o), 0, "{}", err(&o));
    let o = run(&add_args(store, "bw-harness-running", T0, "orch-a", "bw keeps a seat running", "a seat ends by itself", "cmd:harness goal list"));
    assert_eq!(code(&o), 0, "{}", err(&o));
    let o = run(&close_args(store, "gs-harness", T1, "orch-a", "met", PTR2, ""));
    assert_eq!(code(&o), 0, "{}", err(&o));
    let o = run(&close_args(store, "bw-harness-running", T1, "orch-a", "dropped", "", "folded into the harness goal"));
    assert_eq!(code(&o), 0, "{}", err(&o));
}

// ---------------------------------------------------------------- the pinned usage line

/// The bare binary prints the top-level usage line and exits 2; the pinned head must survive this ticket's
/// verb byte for byte, and the line names the goal verbs.
#[test]
fn usage_line_names_the_goal_verbs() {
    let o = Command::new(BIN).stdin(Stdio::null()).output().unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(out(&o).is_empty());
    let e = err(&o);
    assert!(e.starts_with(USAGE_HEAD), "stderr: {e}");
    assert!(e.contains(USAGE_GOAL), "stderr: {e}");
}

// ---------------------------------------------------------------- the worked case (exact bytes)

#[test]
fn worked_case_bytes() {
    let t = Tmp::new();
    let store = t.store();
    let o = run(&add_args(&store, "gs-video-1", T0, "orch-a", "video 1 ships", "the first video is published", PTR));
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(out(&o), "goal added id=gs-video-1 state=open\n");
    assert!(err(&o).is_empty());
    assert_eq!(fs::read_to_string(&store).unwrap(), add1());
    let o = run(&check_args(&store, "gs-video-1"));
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(out(&o), "goal ok id=gs-video-1 state=open\n");
    assert!(err(&o).is_empty());
    let o = run(&close_args(&store, "gs-video-1", T1, "orch-a", "met", PTR2, ""));
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(out(&o), "goal closed id=gs-video-1 state=met\n");
    assert!(err(&o).is_empty());
    let body = fs::read_to_string(&store).unwrap();
    let lines: Vec<&str> = body.lines().collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0], ADD1);
    assert_eq!(lines[1], r#"{"op":"close","id":"gs-video-1","at":"2026-11-27T01:16:00Z","by":"orch-a","status":"met","ref":"pr:owner/repo#9","reason":""}"#);
    let o = run(&show_args(&store, "gs-video-1"));
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(out(&o), "goal id=gs-video-1 state=met\ntitle: video 1 ships\ndone_when: the first video is published\nadded 2026-11-26T23:49:00Z by orch-a source: pr:owner/repo#7\nclosed 2026-11-27T01:16:00Z by orch-a ref: pr:owner/repo#9\n");
    assert!(err(&o).is_empty());
}

// ---------------------------------------------------------------- list and show (exact stdout)

/// A byte-exact stdout: exit 0, the whole text, nothing on stderr.
fn stdout_is(o: &Output, want: &str) {
    assert_eq!(code(o), 0, "{}", err(o));
    assert_eq!(out(o), want);
    assert!(err(o).is_empty());
}

#[test]
fn list_and_show_of_three_goals() {
    let t = Tmp::new();
    let store = t.store();
    three_goals(&store);
    stdout_is(&run(&list_args(&store)), LIST_THREE);
    let mut a = list_args(&store);
    a.push(s("--open"));
    stdout_is(&run(&a), LIST_OPEN_THREE);
    stdout_is(&run(&show_args(&store, "gs-video-1")), SHOW_OPEN_1);
    stdout_is(&run(&show_args(&store, "gs-harness")), SHOW_MET);
    stdout_is(&run(&show_args(&store, "bw-harness-running")), SHOW_DROPPED);
    // an unknown id: the refusal line is on stdout, stderr is empty
    let o = run(&show_args(&store, "gs-nope"));
    assert_eq!(code(&o), 1, "{}", err(&o));
    assert_eq!(out(&o), "goal refused id=gs-nope reason=unknown\n");
    assert!(err(&o).is_empty());
}

#[test]
fn list_of_an_empty_store() {
    let t = Tmp::new();
    let store = t.store();
    let o = run(&list_args(&store));
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(out(&o), "goal open=0 met=0 dropped=0\n");
    assert!(err(&o).is_empty());
    let mut a = list_args(&store);
    a.push(s("--open"));
    let o = run(&a);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(out(&o), "goal open=0\n");
    assert!(err(&o).is_empty());
}

// ---------------------------------------------------------------- check

#[test]
fn check_of_an_open_goal() {
    let t = Tmp::new();
    let store = t.store();
    assert_eq!(code(&seed(&store)), 0);
    let copy = t.copy_of(&store);
    let o = run(&check_args(&store, "gs-video-1"));
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(out(&o), "goal ok id=gs-video-1 state=open\n");
    assert!(err(&o).is_empty());
    cmp(&store, &copy);
}

#[test]
fn check_refuses_a_closed_goal() {
    let t = Tmp::new();
    let store = t.store();
    assert_eq!(code(&seed(&store)), 0);
    let o = run(&close_args(&store, "gs-video-1", T1, "orch-a", "dropped", "", "set aside"));
    assert_eq!(code(&o), 0, "{}", err(&o));
    let copy = t.copy_of(&store);
    let o = run(&check_args(&store, "gs-video-1"));
    assert_eq!(code(&o), 1, "{}", err(&o));
    assert_eq!(out(&o), "goal refused id=gs-video-1 reason=closed\n");
    assert!(err(&o).is_empty());
    cmp(&store, &copy);
}

#[test]
fn check_refuses_an_unknown_goal() {
    let t = Tmp::new();
    let store = t.store();
    assert_eq!(code(&seed(&store)), 0);
    let o = run(&check_args(&store, "gs-nope"));
    assert_eq!(code(&o), 1, "{}", err(&o));
    assert_eq!(out(&o), "goal refused id=gs-nope reason=unknown\n");
    assert!(err(&o).is_empty());
}

/// A malformed id is refused on stderr, the value not echoed, before the store is read: the store path names
/// no file, and the id refusal comes first.
#[test]
fn a_malformed_id_is_refused_before_the_store_is_read() {
    let t = Tmp::new();
    let missing = t.0.join("nope.jsonl");
    let o = run(&check_args(&missing, "A63"));
    refused1(&o, TOKEN_LINE);
    assert!(!err(&o).contains("A63"), "the value is echoed: {}", err(&o));
    let o = run(&show_args(&missing, "A63"));
    refused1(&o, TOKEN_LINE);
    assert!(!missing.exists(), "no file is created");
}

/// An id that holds a deny token is never printed.
#[test]
fn a_deny_token_in_the_id_is_never_printed() {
    let t = Tmp::new();
    let store = t.store();
    let o = run(&check_args(&store, DENY));
    refused1(&o, "harness: goal refused: field id has a privacy hit (deny-token)");
    let o = run(&show_args(&store, DENY));
    refused1(&o, "harness: goal refused: field id has a privacy hit (deny-token)");
}

// ---------------------------------------------------------------- add: the field rules

#[test]
fn add_bad_id() {
    let t = Tmp::new();
    let store = t.store();
    let copy = t.copy_of(&store);
    for id in ["GS-Video-1", "A63", "..", ""] {
        let o = run(&add_args(&store, id, T0, "orch-a", "t", "a line", PTR));
        refused_unchanged(&store, &o, 1, TOKEN_LINE, &copy);
    }
    let long = "a".repeat(65);
    let o = run(&add_args(&store, &long, T0, "orch-a", "t", "a line", PTR));
    refused_unchanged(&store, &o, 1, TOKEN_LINE, &copy);
    // 64 bytes and the id convention (one id per focus group) are accepted
    let ok = "a".repeat(64);
    for id in [ok.as_str(), "gs-video-1", "bw-harness-running"] {
        let o = run(&add_args(&store, id, T0, "orch-a", "t", "a line", PTR));
        assert_eq!(code(&o), 0, "{}", err(&o));
    }
}

#[test]
fn add_bad_by() {
    let t = Tmp::new();
    let store = t.store();
    let copy = t.copy_of(&store);
    let line = "harness: goal refused: by must be a plain token: lowercase letters, digits, dash, underscore or dot, at most 64 bytes, not . or ..";
    let long_by = "a".repeat(65);
    for by in ["Orch-A", "..", "", long_by.as_str()] {
        let o = run(&add_args(&store, "gs-video-1", T0, by, "t", "a line", PTR));
        refused_unchanged(&store, &o, 1, line, &copy);
    }
}

#[test]
fn add_bad_at() {
    let t = Tmp::new();
    let store = t.store();
    let copy = t.copy_of(&store);
    let line = "harness: goal refused: at must be a UTC time written YYYY-MM-DDTHH:MM:SSZ";
    for at in ["2026-02-30T00:00:00Z", "2026-11-26 23:49:00", "2026-11-26T24:00:00Z", ""] {
        let o = run(&add_args(&store, "gs-video-1", at, "orch-a", "t", "a line", PTR));
        refused_unchanged(&store, &o, 1, line, &copy);
    }
}

#[test]
fn add_bad_title() {
    let t = Tmp::new();
    let store = t.store();
    let copy = t.copy_of(&store);
    let line = "harness: goal refused: title must be one non-blank line of at most 500 bytes";
    let long = "a".repeat(501);
    for title in ["   ", "a\nb", "a\u{2028}b", "a\rb", long.as_str()] {
        let o = run(&add_args(&store, "gs-video-1", T0, "orch-a", title, "a line", PTR));
        refused_unchanged(&store, &o, 1, line, &copy);
    }
    // 500 bytes is accepted, in title and in done_when
    let (five, five2) = ("a".repeat(500), "b".repeat(500));
    let o = run(&add_args(&store, "gs-video-1", T0, "orch-a", &five, &five2, PTR));
    assert_eq!(code(&o), 0, "{}", err(&o));
}

/// A goal needs a finish line (WAITING-229: a line-less goal is refused).
#[test]
fn add_refuses_a_lineless_done_when() {
    let t = Tmp::new();
    let store = t.store();
    let copy = t.copy_of(&store);
    let blank = "harness: goal refused: done_when must be one non-blank line of at most 500 bytes";
    let long = "a".repeat(501);
    for done in ["", "   ", "a\nb", long.as_str()] {
        let o = run(&add_args(&store, "gs-video-1", T0, "orch-a", "t", done, PTR));
        refused_unchanged(&store, &o, 1, blank, &copy);
    }
    let placeholder = "harness: goal refused: done_when must be one non-blank line of at most 500 bytes, not only -, tbd or ?";
    for done in ["-", "tbd", "?", " TBD ", "Tbd", "? "] {
        let o = run(&add_args(&store, "gs-video-1", T0, "orch-a", "t", done, PTR));
        refused_unchanged(&store, &o, 1, placeholder, &copy);
    }
    // a line that holds one of those words is a line
    let o = run(&add_args(&store, "gs-video-1", T0, "orch-a", "t", "the tbd list is empty", PTR));
    assert_eq!(code(&o), 0, "{}", err(&o));
}

#[test]
fn add_bad_source() {
    let t = Tmp::new();
    let store = t.store();
    let copy = t.copy_of(&store);
    let line = "harness: goal refused: source is not a valid pointer list";
    for source in ["not-a-pointer", "", "ask A63", "pr:owner/repo"] {
        let o = run(&add_args(&store, "gs-video-1", T0, "orch-a", "t", "a line", source));
        refused_unchanged(&store, &o, 1, line, &copy);
    }
    // a pointer list is accepted
    let o = run(&add_args(&store, "gs-video-1", T0, "orch-a", "t", "a line", "pr:owner/repo#7; session:abc123"));
    assert_eq!(code(&o), 0, "{}", err(&o));
}

#[test]
fn add_repeated_id() {
    let t = Tmp::new();
    let store = t.store();
    assert_eq!(code(&seed(&store)), 0);
    let copy = t.copy_of(&store);
    let line = "harness: goal refused: id is already in the store";
    let o = run(&add_args(&store, "gs-video-1", T1, "orch-a", "t", "a line", PTR));
    refused_unchanged(&store, &o, 1, line, &copy);
    // a closed id is still in the store
    let o = run(&close_args(&store, "gs-video-1", T1, "orch-a", "met", PTR, ""));
    assert_eq!(code(&o), 0, "{}", err(&o));
    let copy = t.copy_of(&store);
    let o = run(&add_args(&store, "gs-video-1", T2, "orch-a", "t", "a line", PTR));
    refused_unchanged(&store, &o, 1, line, &copy);
}

/// There is no `--ask` and no `--group` flag (WAITING-232 A, WAITING-233 A): each is an unknown option.
#[test]
fn add_has_no_ask_and_no_group_flag() {
    let t = Tmp::new();
    let store = t.store();
    let copy = t.copy_of(&store);
    for flag in ["--ask", "--group"] {
        let mut a = add_args(&store, "gs-video-1", T0, "orch-a", "t", "a line", PTR);
        a.push(s(flag));
        a.push(s("g"));
        let o = run(&a);
        refused_unchanged(&store, &o, 2, "harness: error: unknown option", &copy);
    }
}

/// One word for `sh -c`, single-quoted.
fn q(p: &str) -> String {
    format!("'{}'", p.replace('\'', "'\\''"))
}

/// A child of the race waits on the start flag for at most this many spins. The wait is a busy one, so the
/// children start together; the bound is for a run that dies before the flag is written (a spawn or the
/// flag write that panics): no child spins forever, and one that outlives the bound exits 99 without
/// running the verb, which the test reports as a loser that is not a refusal. The flag is written right
/// after the last spawn: a fraction of a second, some hundred thousand spins, far from the bound.
const SPINS: u32 = 50_000_000;

/// One child of a race: wait on the start flag (bounded by `SPINS`), then run the verb. The verb replaces
/// the shell, so the child's exit code and stderr are the verb's own.
fn wait_script(flag: &Path, cmd: &str) -> String {
    format!("i=0; while [ ! -e {flag} ] && [ $i -lt {spins} ]; do i=$((i+1)); done; [ -e {flag} ] || exit 99; exec {cmd}", flag = q(&ss(flag)), spins = SPINS, cmd = cmd)
}

/// Spawn one child per script, then start them all at once (the flag is written after the last spawn). The
/// children are in flight together: spawned one after another, a child is done before the next one reaches
/// its read, and no race is ever made.
fn spawn_together(flag: &Path, scripts: &[String]) -> Vec<std::process::Child> {
    let kids: Vec<_> = scripts
        .iter()
        .map(|script| {
            let mut c = bare("sh");
            c.args(["-c", script])
                .env("HARNESS_PRIVACY_LIST_SECRET", DENY)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            c.spawn().unwrap()
        })
        .collect();
    // every child is started at once
    fs::write(flag, "").unwrap();
    kids
}

/// Wait for every child: (exit code, stderr) per child, in spawn order.
fn wait_all(kids: Vec<std::process::Child>) -> Vec<(Option<i32>, String)> {
    kids.into_iter()
        .map(|k| {
            let o = k.wait_with_output().unwrap();
            (o.status.code(), String::from_utf8_lossy(&o.stderr).to_string())
        })
        .collect()
}

/// Start N child adds of one id at once, then wait for all: (exit code, stderr) per child.
fn race_adds(flag: &Path, store: &Path, id: &str, n: usize) -> Vec<(Option<i32>, String)> {
    let script = wait_script(
        flag,
        &format!(
            "{bin} goal add --store {store} --id {id} --at {at} --by orch-a --title 'one goal' --done-when 'the line is done' --source {ptr}",
            bin = q(BIN),
            store = q(&ss(store)),
            id = q(id),
            at = T0,
            ptr = q(PTR)
        ),
    );
    wait_all(spawn_together(flag, &vec![script; n]))
}

#[test]
fn racing_adds_of_one_id_store_one_row() {
    let t = Tmp::new();
    for round in 0..4 {
        let store = t.named(&format!("goal-{round}.jsonl"), "");
        let flag = t.0.join(format!("start-{round}"));
        let res = race_adds(&flag, &store, "gs-same", 48);
        assert_eq!(res.iter().filter(|r| r.0 == Some(0)).count(), 1, "round {round}: exactly one add may store: {res:?}");
        for r in res.iter().filter(|r| r.0 != Some(0)) {
            assert_eq!(r.0, Some(1), "round {round}: a loser is a refusal: {r:?}");
            assert_eq!(r.1, "harness: goal refused: id is already in the store\n", "round {round}: {r:?}");
        }
        assert_eq!(fs::read_to_string(&store).unwrap().lines().count(), 1, "round {round}: one row stored");
    }
}

// ---------------------------------------------------------------- close

#[test]
fn close_met_needs_ref() {
    let t = Tmp::new();
    let store = t.store();
    assert_eq!(code(&seed(&store)), 0);
    let copy = t.copy_of(&store);
    let line = "harness: goal refused: status met needs --ref and takes no --reason";
    let head = vec![
        s("goal"), s("close"), s("--store"), ss(&store), s("--id"), s("gs-video-1"),
        s("--at"), s(T1), s("--by"), s("orch-a"), s("--status"), s("met"),
    ];
    // met with no --ref: WAITING-229, the goal closes only with a proof pointer
    let o = run(&head);
    refused_unchanged(&store, &o, 1, line, &copy);
    // met with --reason
    let o = run(&close_args(&store, "gs-video-1", T1, "orch-a", "met", "", "a reason"));
    refused_unchanged(&store, &o, 1, line, &copy);
    // met with an empty --ref
    let mut a = head.clone();
    a.push(s("--ref"));
    a.push(s(""));
    let o = run(&a);
    refused_unchanged(&store, &o, 1, line, &copy);
}

#[test]
fn close_dropped_needs_reason() {
    let t = Tmp::new();
    let store = t.store();
    assert_eq!(code(&seed(&store)), 0);
    let copy = t.copy_of(&store);
    let line = "harness: goal refused: status dropped needs --reason and takes no --ref";
    let head = vec![
        s("goal"), s("close"), s("--store"), ss(&store), s("--id"), s("gs-video-1"),
        s("--at"), s(T1), s("--by"), s("orch-a"), s("--status"), s("dropped"),
    ];
    let o = run(&head);
    refused_unchanged(&store, &o, 1, line, &copy);
    let o = run(&close_args(&store, "gs-video-1", T1, "orch-a", "dropped", PTR, ""));
    refused_unchanged(&store, &o, 1, line, &copy);
    let mut a = head;
    a.push(s("--reason"));
    a.push(s(""));
    let o = run(&a);
    refused_unchanged(&store, &o, 1, line, &copy);
}

#[test]
fn close_bad_ref() {
    let t = Tmp::new();
    let store = t.store();
    assert_eq!(code(&seed(&store)), 0);
    let copy = t.copy_of(&store);
    let line = "harness: goal refused: ref is not a valid pointer list";
    for r in ["not-a-pointer", "pr:owner/repo#7; zz"] {
        let o = run(&close_args(&store, "gs-video-1", T1, "orch-a", "met", r, ""));
        refused_unchanged(&store, &o, 1, line, &copy);
    }
}

#[test]
fn close_bad_status() {
    let t = Tmp::new();
    let store = t.store();
    assert_eq!(code(&seed(&store)), 0);
    let copy = t.copy_of(&store);
    let line = "harness: goal refused: status must be met or dropped";
    for status in ["open", "done", "met ", ""] {
        let o = run(&close_args(&store, "gs-video-1", T1, "orch-a", status, PTR, ""));
        refused_unchanged(&store, &o, 1, line, &copy);
    }
}

/// `--reason` takes the line rule of `title`: one non-blank line of at most 500 bytes, no control character.
/// The pairing is judged on values, so a reason of only blanks is a given `--reason` and passes the pairing;
/// the line rule then refuses it, naming `reason`.
#[test]
fn close_bad_reason() {
    let t = Tmp::new();
    let store = t.store();
    assert_eq!(code(&seed(&store)), 0);
    let copy = t.copy_of(&store);
    let line = "harness: goal refused: reason must be one non-blank line of at most 500 bytes";
    let long = "a".repeat(501);
    for reason in ["a\nb", "   ", "a\rb", "a\tb", "a\u{2028}b", long.as_str()] {
        let o = run(&close_args(&store, "gs-video-1", T1, "orch-a", "dropped", "", reason));
        refused_unchanged(&store, &o, 1, line, &copy);
    }
    // 500 bytes is accepted, and the stored reason is shown whole
    let five = "r".repeat(500);
    let o = run(&close_args(&store, "gs-video-1", T1, "orch-a", "dropped", "", &five));
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(out(&o), "goal closed id=gs-video-1 state=dropped\n");
    assert!(err(&o).is_empty());
    let o = run(&show_args(&store, "gs-video-1"));
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(out(&o), format!("goal id=gs-video-1 state=dropped\ntitle: video 1 ships\ndone_when: the first video is published\nadded {T0} by orch-a source: {PTR}\nclosed {T1} by orch-a reason: {five}\n"));
    assert!(err(&o).is_empty());
}

#[test]
fn close_unknown_early_and_double() {
    let t = Tmp::new();
    let store = t.store();
    assert_eq!(code(&seed(&store)), 0);
    let copy = t.copy_of(&store);
    let o = run(&close_args(&store, "gs-nope", T1, "orch-a", "met", PTR, ""));
    refused_unchanged(&store, &o, 1, "harness: goal refused: id is not in the store", &copy);
    // earlier than the add row, the last row of the id
    let o = run(&close_args(&store, "gs-video-1", "2026-11-26T23:00:00Z", "orch-a", "met", PTR, ""));
    refused_unchanged(&store, &o, 1, "harness: goal refused: at is before the last row of the id", &copy);
    let o = run(&close_args(&store, "gs-video-1", T1, "orch-a", "met", PTR, ""));
    assert_eq!(code(&o), 0, "{}", err(&o));
    let copy = t.copy_of(&store);
    let o = run(&close_args(&store, "gs-video-1", T2, "orch-a", "dropped", "", "again"));
    refused_unchanged(&store, &o, 1, "harness: goal refused: id is already closed", &copy);
}

// ---------------------------------------------------------------- privacy

#[test]
fn add_and_close_refuse_a_privacy_hit() {
    let t = Tmp::new();
    let store = t.store();
    let copy = t.copy_of(&store);
    let o = run(&add_args(&store, "gs-video-1", T0, "orch-a", &format!("clean text, poisoned by {DENY}"), "a line", PTR));
    refused_unchanged(&store, &o, 1, "harness: goal refused: field title has a privacy hit (deny-token)", &copy);
    let o = run(&add_args(&store, "gs-video-1", T0, "orch-a", "t", &format!("see {}", home_path()), PTR));
    refused_unchanged(&store, &o, 1, "harness: goal refused: field done_when has a privacy hit (home-path)", &copy);
    // a pointer that is well-formed and holds the deny word: the field rule passes, the scan refuses
    let o = run(&add_args(&store, "gs-video-1", T0, "orch-a", "t", "a line", &format!("session:{DENY}")));
    refused_unchanged(&store, &o, 1, "harness: goal refused: field source has a privacy hit (deny-token)", &copy);
    let o = seed(&store);
    assert_eq!(code(&o), 0, "{}", err(&o));
    let copy = t.copy_of(&store);
    let o = run(&close_args(&store, "gs-video-1", T1, "orch-a", "dropped", "", &format!("see {}", home_path())));
    refused_unchanged(&store, &o, 1, "harness: goal refused: field reason has a privacy hit (home-path)", &copy);
    let o = run(&close_args(&store, "gs-video-1", T1, "orch-a", "met", &format!("session:{DENY}"), ""));
    refused_unchanged(&store, &o, 1, "harness: goal refused: field ref has a privacy hit (deny-token)", &copy);
}

#[test]
fn no_privacy_list_fails_closed() {
    let t = Tmp::new();
    let store = t.store();
    assert_eq!(code(&seed(&store)), 0);
    let copy = t.copy_of(&store);
    let stored = "harness: error: no privacy list configured: an unscanned row is never stored";
    let read = "harness: error: no privacy list configured: an unscanned store is never read";
    // the field rules come first, so these calls have valid flags and fields
    let o = run_no_list(&add_args(&store, "gs-new", T2, "orch-a", "t", "a line", PTR));
    refused_unchanged(&store, &o, 2, stored, &copy);
    let o = run_no_list(&list_args(&store));
    refused_unchanged(&store, &o, 2, read, &copy);
    let o = run_no_list(&show_args(&store, "gs-video-1"));
    refused_unchanged(&store, &o, 2, read, &copy);
    let o = run_no_list(&close_args(&store, "gs-video-1", T1, "orch-a", "met", PTR, ""));
    refused_unchanged(&store, &o, 2, stored, &copy);
    let o = run_no_list(&check_args(&store, "gs-video-1"));
    refused_unchanged(&store, &o, 2, read, &copy);
}

/// A stored row that holds a token listed after the row was written: every verb exits 2, naming the line and
/// the field, never the value, until the row is fixed by hand.
#[test]
fn a_newly_listed_token_stops_every_verb() {
    let t = Tmp::new();
    let store = t.store();
    // written under the first list, which does not hold the word
    let o = run(&add_args(&store, "gs-video-1", T0, "orch-a", &format!("ship it, says {LATE_DENY}"), "a line", PTR));
    assert_eq!(code(&o), 0, "{}", err(&o));
    let o = run(&check_args(&store, "gs-video-1"));
    assert_eq!(code(&o), 0, "the row is clean under the list it was written with");
    let copy = t.copy_of(&store);
    let line = "harness: error: the goal store has a privacy hit at line 1 in field title (deny-token)";
    for (i, o) in every_verb(&store, LATE_DENY).iter().enumerate() {
        assert_eq!(code(o), 2, "verb {i}: {}", err(o));
        assert_eq!(err(o), format!("{line}\n"), "verb {i}");
        assert!(out(o).is_empty(), "verb {i} printed: {}", out(o));
        assert!(!err(o).contains(LATE_DENY), "verb {i}: the value is echoed: {}", err(o));
    }
    cmp(&store, &copy);
}

// ---------------------------------------------------------------- damaged stores

#[test]
fn store_missing() {
    let t = Tmp::new();
    let missing = t.0.join("nope.jsonl");
    all_verbs_refused(&missing, "harness: error: the goal store does not exist");
    assert!(!missing.exists(), "no verb creates the store");
}

#[test]
fn store_parent_is_a_file() {
    let t = Tmp::new();
    let parent = t.named("afile", "x");
    let under = parent.join("goal.jsonl");
    all_verbs_refused(&under, "harness: error: the goal store does not exist");
}

#[test]
fn a_relative_store_is_refused() {
    let rel = Path::new("goal.jsonl");
    let line = "harness: error: --store must be an absolute path";
    for o in every_verb(rel, DENY) {
        refused2(&o, line);
    }
    // The child runs in this folder: no store file is created there.
    assert!(!std::env::current_dir().unwrap().join("goal.jsonl").exists());
}

#[test]
fn store_is_folder() {
    let t = Tmp::new();
    let dir = t.0.join("folder.jsonl");
    fs::create_dir_all(&dir).unwrap();
    all_verbs_refused(&dir, NOT_REGULAR);
    assert!(dir.is_dir() && fs::read_dir(&dir).unwrap().count() == 0, "the folder is unchanged");
}

#[test]
fn store_is_fifo() {
    let t = Tmp::new();
    let fifo = t.0.join("fifo.jsonl");
    let mk = Command::new("mkfifo").arg(&fifo).output().unwrap();
    assert!(mk.status.success(), "mkfifo must exist on this host");
    // Every verb returns at once: the stat refuses the fifo before any open.
    all_verbs_refused(&fifo, NOT_REGULAR);
    use std::os::unix::fs::FileTypeExt;
    assert!(fs::symlink_metadata(&fifo).unwrap().file_type().is_fifo(), "the fifo is unchanged");
}

#[test]
fn store_last_part_is_a_symlink() {
    let t = Tmp::new();
    let target = t.named("real.jsonl", add1());
    let link = t.0.join("link.jsonl");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let before = fs::read(&target).unwrap();
    all_verbs_refused(&link, NOT_REGULAR);
    assert_eq!(fs::read(&target).unwrap(), before, "the link target keeps its bytes");
    assert_eq!(lines(&link), 1, "nothing was appended through the link");
}

/// The number of lines of a file (0 for a missing file).
fn lines(p: &Path) -> usize {
    fs::read_to_string(p).map(|s| s.lines().count()).unwrap_or(0)
}

#[test]
fn store_is_a_dangling_symlink() {
    let t = Tmp::new();
    let target = t.0.join("nothing.jsonl");
    let link = t.0.join("link.jsonl");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    all_verbs_refused(&link, NOT_REGULAR);
    assert!(!target.exists(), "no file is created at the link target");
    assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "the link itself is unchanged");
}

#[test]
fn a_linked_parent_folder_is_accepted() {
    let t = Tmp::new();
    let real_dir = t.0.join("real-dir");
    fs::create_dir_all(&real_dir).unwrap();
    let store = real_dir.join("goal.jsonl");
    fs::write(&store, "").unwrap();
    let link_dir = t.0.join("link-dir");
    std::os::unix::fs::symlink(&real_dir, &link_dir).unwrap();
    let via = link_dir.join("goal.jsonl");
    let o = run(&add_args(&via, "gs-video-1", T0, "orch-a", "a linked parent folder is fine", "a line", PTR));
    assert_eq!(code(&o), 0, "{}", err(&o));
    let o = run(&list_args(&via));
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(out(&o), "goal id=gs-video-1 state=open\ngoal open=1 met=0 dropped=0\n");
    assert_eq!(lines(&store), 1);
}

#[test]
fn store_over_4_mib() {
    let t = Tmp::new();
    let store = t.named("big.jsonl", [b"a".repeat(4 * 1024 * 1024), b"\n".to_vec()].concat());
    all_verbs_refused(&store, "harness: error: the goal store is over 4194304 bytes");
}

#[test]
fn store_not_utf8() {
    let t = Tmp::new();
    let mut row = add1().into_bytes();
    let cut = row.len() - 3;
    row.splice(cut..cut, [0xFF]);
    let store = t.named("goal.jsonl", row);
    all_verbs_refused(&store, "harness: error: the goal store is not utf-8");
}

#[test]
fn store_torn_last_line() {
    let t = Tmp::new();
    let torn = format!("{}{{\"op\":\"add\",\"id\":\"gs-2\"", add1());
    let store = t.named("goal.jsonl", torn);
    all_verbs_refused(&store, "harness: error: the goal store has a torn last line at line 2");
}

#[test]
fn store_empty_file_is_accepted() {
    let t = Tmp::new();
    let store = t.store();
    let o = run(&check_args(&store, "gs-video-1"));
    assert_eq!(code(&o), 1, "{}", err(&o));
    assert_eq!(out(&o), "goal refused id=gs-video-1 reason=unknown\n");
    assert!(err(&o).is_empty());
}

/// One damaged store: its bytes and the one lint line every verb prints.
struct Bad {
    body: String,
    line: String,
}

fn bad(line: &str, body: String) -> Bad {
    Bad { body, line: line.to_string() }
}

fn bad_row(line: usize, reason: &str) -> String {
    format!("harness: error: the goal store has a bad row at line {line}: {reason}")
}

/// Every planted store of criterion 5: each one planted on its own, and every verb run on it.
#[test]
fn planted_bad_rows_refuse_every_verb() {
    const DONE: &str = "done_when must be one non-blank line of at most 500 bytes";
    const PLACE: &str = "done_when must be one non-blank line of at most 500 bytes, not only -, tbd or ?";
    const REASON: &str = "reason must be one non-blank line of at most 500 bytes";
    let mut v: Vec<Bad> = Vec::new();
    // an unknown op, and no op
    for row in [
        r#"{"op":"reopen","id":"gs-video-1","at":"2026-11-26T23:49:00Z","by":"orch-a","title":"t","done_when":"a line","source":"pr:owner/repo#7"}"#.to_string(),
        r#"{"id":"gs-video-1","at":"2026-11-26T23:49:00Z","by":"orch-a","title":"t","done_when":"a line","source":"pr:owner/repo#7"}"#.to_string(),
    ] {
        v.push(bad(&bad_row(1, "op must be add, close, reword, mark or unmark"), format!("{row}\n")));
    }
    // the keys are not the key set of its op: one key too many, one missing, on both ops
    v.push(bad(KEY_SET_LINE, format!("{}\n", ADD1.replace("\"source\":", "\"x\":\"\",\"source\":"))));
    v.push(bad(KEY_SET_LINE, format!("{}\n", ADD1.replace(",\"source\":\"pr:owner/repo#7\"", ""))));
    v.push(bad(&bad_row(2, "the keys are not the key set of its op"), format!("{}{}\n", add1(), r#"{"op":"close","id":"gs-video-1","at":"2026-11-27T01:16:00Z","by":"orch-a","status":"met","ref":"pr:owner/repo#7"}"#)));
    // an add row with a bad field
    v.push(bad(&bad_row(1, "title must be one non-blank line of at most 500 bytes"), format!("{}\n", ADD1.replace("video 1 ships", "   "))));
    v.push(bad(&bad_row(1, "source is not a valid pointer list"), format!("{}\n", ADD1.replace(PTR, "ask A63"))));
    v.push(bad(&bad_row(1, "at must be a UTC time written YYYY-MM-DDTHH:MM:SSZ"), format!("{}\n", ADD1.replace(T0, "2026-02-30T00:00:00Z"))));
    // a line-less add row (store damage: add never writes one)
    for done in ["", "   "] {
        v.push(bad(&bad_row(1, DONE), planted_add("gs-video-1", T0, "t", done, PTR)));
    }
    for done in ["-", "TBD", " ? "] {
        v.push(bad(&bad_row(1, PLACE), planted_add("gs-video-1", T0, "t", done, PTR)));
    }
    // the cross rules
    v.push(bad(&bad_row(2, "id is added twice"), format!("{}{}", add1(), planted_add("gs-video-1", T1, "two", "a line", PTR))));
    v.push(bad(&bad_row(1, "close names no earlier added id"), planted_close("gs-video-1", T1, "met", PTR, "")));
    v.push(bad(&bad_row(2, "close is before the last row of its id"), format!("{}{}", add1(), planted_close("gs-video-1", "2026-11-26T23:00:00Z", "met", PTR, ""))));
    v.push(bad(&bad_row(3, "id is closed twice"), format!("{}{}{}", add1(), planted_close("gs-video-1", T1, "met", PTR, ""), planted_close("gs-video-1", T2, "dropped", "", "again"))));
    // a stored close row that breaks the pairing, or carries a bad ref or status
    for (row, reason) in [
        (planted_close("gs-video-1", T1, "met", "", ""), "status met needs --ref and takes no --reason"),
        (planted_close("gs-video-1", T1, "met", PTR, "and a reason too"), "status met needs --ref and takes no --reason"),
        (planted_close("gs-video-1", T1, "dropped", PTR, "a reason"), "status dropped needs --reason and takes no --ref"),
        (planted_close("gs-video-1", T1, "met", "not-a-pointer", ""), "ref is not a valid pointer list"),
        (planted_close("gs-video-1", T1, "open", "", ""), "status must be met or dropped"),
    ] {
        v.push(bad(&bad_row(2, reason), format!("{}{row}", add1())));
    }
    // a stored close row with a bad reason (the line rule of title): only blanks, a control character
    // written as a JSON escape, or over 500 bytes
    for reason in ["   ", r#"a\nb"#, r#"a\u0009b"#] {
        v.push(bad(&bad_row(2, REASON), format!("{}{}", add1(), planted_close("gs-video-1", T1, "dropped", "", reason))));
    }
    v.push(bad(&bad_row(2, REASON), format!("{}{}", add1(), planted_close("gs-video-1", T1, "dropped", "", &"a".repeat(501)))));
    for b in &v {
        let t = Tmp::new();
        let store = t.named("goal.jsonl", &b.body);
        all_verbs_refused(&store, &b.line);
    }
}

// ---------------------------------------------------------------- usage and flags

#[test]
fn goal_no_verb_and_unknown_verb_print_usage() {
    for args in [vec![s("goal")], vec![s("goal"), s("nope")]] {
        let o = run(&args);
        assert_eq!(code(&o), 2);
        assert!(out(&o).is_empty());
        assert_eq!(err(&o), format!("{GOAL_USAGE}\n"));
    }
}

#[test]
fn flag_errors_exit_2() {
    let t = Tmp::new();
    let store = t.store();
    let head = vec![s("goal"), s("add"), s("--store"), ss(&store)];
    for a in [
        vec![s("goal"), s("add"), s("--store"), ss(&store), s("--done")],
        vec![s("goal"), s("add"), s("--store"), ss(&store), s("--open")],
        vec![s("goal"), s("list"), s("--store"), ss(&store), s("--id"), s("gs-video-1")],
        vec![s("goal"), s("show"), s("--store"), ss(&store), s("--open")],
        vec![s("goal"), s("check"), s("--store"), ss(&store), s("--ask"), s("A63")],
        // reword takes no --title and no --source: a finish line moves, the goal is not added again
        vec![s("goal"), s("reword"), s("--store"), ss(&store), s("--title"), s("t")],
        // the global flag takes only the first `--testmode` and its word: a second one reaches the verb
        vec![s("--testmode"), s("synthetic-test"), s("goal"), s("check"), s("--store"), ss(&store), s("--id"), s("gs-video-1"), s("--testmode"), s("synthetic-test")],
    ] {
        refused2(&run(&a), "harness: error: unknown option");
    }
    refused2(&run(&[s("goal"), s("add"), s("stray")]), "harness: error: an unexpected argument");
    refused2(&run(&[s("goal"), s("show"), s("--store")]), "harness: error: a flag is missing its value");
    refused2(&run(&[s("goal"), s("add"), s("--id"), s("a"), s("--id"), s("b")]), "harness: error: a flag was given twice");
    refused2(&run(&[s("goal"), s("list"), s("--store"), ss(&store), s("--open"), s("--open")]), "harness: error: a flag was given twice");
    // a missing required flag, in usage order
    for (args, name) in [
        (vec![s("goal"), s("add")], "--store is required"),
        (head.clone(), "--id is required"),
        (vec![s("goal"), s("list")], "--store is required"),
        (vec![s("goal"), s("show"), s("--store"), ss(&store)], "--id is required"),
        (vec![s("goal"), s("check"), s("--store"), ss(&store)], "--id is required"),
        (vec![s("goal"), s("close"), s("--store"), ss(&store), s("--id"), s("a"), s("--at"), s(T0), s("--by"), s("b")], "--status is required"),
        (vec![s("goal"), s("reword")], "--store is required"),
        (vec![s("goal"), s("reword"), s("--store"), ss(&store)], "--id is required"),
        (vec![s("goal"), s("reword"), s("--store"), ss(&store), s("--id"), s("a")], "--at is required"),
        (vec![s("goal"), s("reword"), s("--store"), ss(&store), s("--id"), s("a"), s("--at"), s(T0)], "--by is required"),
        (vec![s("goal"), s("reword"), s("--store"), ss(&store), s("--id"), s("a"), s("--at"), s(T0), s("--by"), s("b")], "--done-when is required"),
        (vec![s("goal"), s("reword"), s("--store"), ss(&store), s("--id"), s("a"), s("--at"), s(T0), s("--by"), s("b"), s("--done-when"), s("a line")], "--reason is required"),
    ] {
        refused2(&run(&args), &format!("harness: error: {name}"));
    }
    assert_eq!(fs::read(&store).unwrap(), b"", "nothing was stored");
}

// ---------------------------------------------------------------- reword (A63, WAITING-229 Q4 A)

const DONE1: &str = "the first video is published";
const DONE2: &str = "the first video is published and linked from the menu";
const DONE3: &str = "the first video is published, linked and reviewed";
const WHY1: &str = "the operator asked for a link";
const WHY2: &str = "the review step was added";
const ROW2: &str = r#"{"op":"reword","id":"gs-video-1","at":"2026-11-27T01:16:00Z","by":"orch-a","done_when":"the first video is published and linked from the menu","reason":"the operator asked for a link"}"#;
const ROW3: &str = r#"{"op":"reword","id":"gs-video-1","at":"2026-11-27T02:00:00Z","by":"orch-b","done_when":"the first video is published, linked and reviewed","reason":"the review step was added"}"#;

/// The store grew by exactly the given lines, each ending in a newline: every earlier byte is unchanged.
fn grew_by(before: &[u8], store: &Path, new_lines: &[&str]) {
    let after = fs::read(store).unwrap();
    assert!(after.starts_with(before), "an earlier byte of the store changed");
    let tail = String::from_utf8(after[before.len()..].to_vec()).unwrap();
    assert_eq!(tail, new_lines.iter().map(|l| format!("{l}\n")).collect::<String>(), "the appended bytes");
}

/// A goal with one add row and one reword row (T1), built through the binary.
fn seeded_with_one_reword(store: &Path) {
    assert_eq!(code(&seed(store)), 0, "{}", "the add did not store");
    let o = run(&reword_args(store, "gs-video-1", T1, "orch-a", "the line moved once", "the operator moved it"));
    assert_eq!(code(&o), 0, "{}", err(&o));
}

/// Criterion 1: two rewords of an open goal each append one row and count the changes; show prints the
/// current line, the count, and one `reworded` line per change that names the line it replaced.
#[test]
fn reword_ok() {
    let t = Tmp::new();
    let store = t.store();
    assert_eq!(code(&seed(&store)), 0);
    let before = t.copy_of(&store);
    let o = run(&reword_args(&store, "gs-video-1", T1, "orch-a", DONE2, WHY1));
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(out(&o), "goal reworded id=gs-video-1 changes=1\n");
    assert!(err(&o).is_empty());
    grew_by(&before, &store, &[ROW2]);
    let before = t.copy_of(&store);
    let o = run(&reword_args(&store, "gs-video-1", T2, "orch-b", DONE3, WHY2));
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(out(&o), "goal reworded id=gs-video-1 changes=2\n");
    assert!(err(&o).is_empty());
    grew_by(&before, &store, &[ROW3]);
    stdout_is(
        &run(&show_args(&store, "gs-video-1")),
        &format!(
            "goal id=gs-video-1 state=open\ntitle: video 1 ships\ndone_when: {DONE3}\ndone_when_changes: 2\nadded {T0} by orch-a source: {PTR}\nreworded {T1} by orch-a was: {DONE1} reason: {WHY1}\nreworded {T2} by orch-b was: {DONE2} reason: {WHY2}\n"
        ),
    );
    // list and check judge open or closed only: a reword row changes neither
    stdout_is(&run(&list_args(&store)), "goal id=gs-video-1 state=open\ngoal open=1 met=0 dropped=0\n");
    stdout_is(&run(&check_args(&store, "gs-video-1")), "goal ok id=gs-video-1 state=open\n");
    // the goal closes after a reword, at the time of the last reword or later, and show keeps the history
    let o = run(&close_args(&store, "gs-video-1", T2, "orch-a", "dropped", "", "set aside"));
    assert_eq!(code(&o), 0, "{}", err(&o));
    stdout_is(
        &run(&show_args(&store, "gs-video-1")),
        &format!(
            "goal id=gs-video-1 state=dropped\ntitle: video 1 ships\ndone_when: {DONE3}\ndone_when_changes: 2\nadded {T0} by orch-a source: {PTR}\nreworded {T1} by orch-a was: {DONE1} reason: {WHY1}\nreworded {T2} by orch-b was: {DONE2} reason: {WHY2}\nclosed {T2} by orch-a reason: set aside\n"
        ),
    );
    stdout_is(&run(&list_args(&store)), "goal id=gs-video-1 state=dropped\ngoal open=0 met=0 dropped=1\n");
}

/// Criterion 2: a goal with no reword row shows as it did before reword existed, and list does not count
/// changes: byte for byte the text the goal-store tests hold.
#[test]
fn reword_show_base() {
    let t = Tmp::new();
    let store = t.store();
    three_goals(&store);
    let mut open = list_args(&store);
    open.push(s("--open"));
    for (o, want) in [
        (run(&show_args(&store, "gs-video-1")), SHOW_OPEN_1),
        (run(&show_args(&store, "gs-harness")), SHOW_MET),
        (run(&show_args(&store, "bw-harness-running")), SHOW_DROPPED),
        (run(&list_args(&store)), LIST_THREE),
        (run(&open), LIST_OPEN_THREE),
    ] {
        stdout_is(&o, want);
        assert!(!out(&o).contains("done_when_changes:") && !out(&o).contains("reworded "), "a goal with no reword row printed a change line: {}", out(&o));
    }
    // a reword of one goal adds no list line and changes no other
    let o = run(&reword_args(&store, "gs-video-1", T2, "orch-a", DONE2, WHY1));
    assert_eq!(code(&o), 0, "{}", err(&o));
    stdout_is(&run(&list_args(&store)), LIST_THREE);
    stdout_is(&run(&show_args(&store, "gs-harness")), SHOW_MET);
}

/// Criterion 3: the field rules and the id checks of reword, each exit 1 with one stderr line that names
/// the field and never the value, and the store byte-identical. The goal has one reword at T1, so the last
/// row of the id is that reword row.
#[test]
fn reword_refused() {
    let t = Tmp::new();
    let store = t.store();
    seeded_with_one_reword(&store);
    let copy = t.copy_of(&store);
    let current = "the line moved once";
    let long = "a".repeat(501);
    for (done, line, value) in [
        ("", DONE_LINE, ""),
        ("tbd", PLACE_LINE, ""),
        ("-", PLACE_LINE, ""),
        (" ? ", PLACE_LINE, ""),
        (long.as_str(), DONE_LINE, long.as_str()),
        ("a\tb", DONE_LINE, "a\tb"),
        (current, "done_when is the current finish line of the id", current),
    ] {
        let o = run(&reword_args(&store, "gs-video-1", T2, "orch-a", done, WHY1));
        refused_unchanged(&store, &o, 1, &format!("harness: goal refused: {line}"), &copy);
        assert!(!err(&o).contains(value) || value.is_empty(), "the value is echoed: {}", err(&o));
    }
    let o = run(&reword_args(&store, "gs-video-1", T2, "orch-a", DONE2, ""));
    refused_unchanged(&store, &o, 1, &format!("harness: goal refused: {REASON_LINE}"), &copy);
    let o = run(&reword_args(&store, "gs-video-1", T2, "orch-a", DONE2, "   "));
    refused_unchanged(&store, &o, 1, &format!("harness: goal refused: {REASON_LINE}"), &copy);
    let bad_at = "2026-02-30T00:00:00Z";
    let o = run(&reword_args(&store, "gs-video-1", bad_at, "orch-a", DONE2, WHY1));
    refused_unchanged(&store, &o, 1, "harness: goal refused: at must be a UTC time written YYYY-MM-DDTHH:MM:SSZ", &copy);
    assert!(!err(&o).contains(bad_at), "the value is echoed");
    let o = run(&reword_args(&store, "gs-video-1", T2, "A63", DONE2, WHY1));
    refused_unchanged(&store, &o, 1, &format!("harness: goal refused: {BY_RULE}"), &copy);
    assert!(!err(&o).contains("A63"), "the value is echoed");
    let o = run(&reword_args(&store, "A63", T2, "orch-a", DONE2, WHY1));
    refused_unchanged(&store, &o, 1, &format!("harness: goal refused: {TOKEN_RULE}"), &copy);
    assert!(!err(&o).contains("A63"), "the value is echoed");
    // the id checks
    let unknown = "gs-unknown-goal";
    let o = run(&reword_args(&store, unknown, T2, "orch-a", DONE2, WHY1));
    refused_unchanged(&store, &o, 1, "harness: goal refused: id is not in the store", &copy);
    assert!(!err(&o).contains(unknown), "the value is echoed");
    // earlier than the last row of the id: the reword at T1, not the add row at T0
    let o = run(&reword_args(&store, "gs-video-1", T05, "orch-a", DONE2, WHY1));
    refused_unchanged(&store, &o, 1, "harness: goal refused: at is before the last row of the id", &copy);
    let o = run(&reword_args(&store, "gs-video-1", T0, "orch-a", DONE2, WHY1));
    refused_unchanged(&store, &o, 1, "harness: goal refused: at is before the last row of the id", &copy);
    // the same time as the last row is accepted
    let o = run(&reword_args(&store, "gs-video-1", T1, "orch-a", DONE2, WHY1));
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(out(&o), "goal reworded id=gs-video-1 changes=2\n");
    // a closed id, met and dropped
    let t = Tmp::new();
    let store = t.store();
    three_goals(&store);
    let copy = t.copy_of(&store);
    for id in ["gs-harness", "bw-harness-running"] {
        let o = run(&reword_args(&store, id, T2, "orch-a", DONE2, WHY1));
        refused_unchanged(&store, &o, 1, "harness: goal refused: id is already closed", &copy);
    }
}

/// Criterion 4: after a reword at T2 the `at` of a close is compared with the last row of the id, the
/// reword row, in the verb and in the store lint.
#[test]
fn reword_close_order() {
    let t = Tmp::new();
    let store = t.store();
    assert_eq!(code(&seed(&store)), 0);
    let o = run(&reword_args(&store, "gs-video-1", T2, "orch-a", DONE2, WHY1));
    assert_eq!(code(&o), 0, "{}", err(&o));
    let copy = t.copy_of(&store);
    // after the add row, before the reword row: refused by the verb
    let o = run(&close_args(&store, "gs-video-1", T1, "orch-a", "met", PTR2, ""));
    refused_unchanged(&store, &o, 1, "harness: goal refused: at is before the last row of the id", &copy);
    // the same time as the last reword row is accepted
    let o = run(&close_args(&store, "gs-video-1", T2, "orch-a", "met", PTR2, ""));
    assert_eq!(code(&o), 0, "{}", err(&o));
    // a planted store that holds that close row after the reword row is damaged for every verb
    let t = Tmp::new();
    let planted = t.named("goal.jsonl", format!("{}{}{}", add1(), reword1(), planted_close("gs-video-1", T05, "met", PTR2, "")));
    all_verbs_refused(&planted, &bad_row(3, "close is before the last row of its id"));
}

/// Criterion 5: a damaged reword row, a reword row out of order, or a torn line after one makes every verb
/// exit 2, and `check` never prints `goal ok`.
#[test]
fn reword_damage() {
    const REWORD_KEY_SET: &str = "the keys are not the key set of its op";
    let no_reason = format!("{}\n", planted_reword("gs-video-1", T1, DONE2, WHY1).trim_end_matches('\n').replace(",\"reason\":\"the operator asked for a link\"", ""));
    let with_title = format!("{}\n", planted_reword("gs-video-1", T1, DONE2, WHY1).trim_end_matches('\n').replace("\"by\":\"orch-a\",", "\"by\":\"orch-a\",\"title\":\"t\","));
    let early = planted_reword("gs-video-1", "2026-11-26T23:00:00Z", DONE2, WHY1);
    let v: Vec<Bad> = [
        (bad_row(2, "the keys are not the key set of its op"), format!("{}{no_reason}", add1())),
        (bad_row(2, REWORD_KEY_SET), format!("{}{with_title}", add1())),
        (bad_row(2, DONE_LINE), format!("{}{}", add1(), planted_reword("gs-video-1", T1, "   ", WHY1))),
        (bad_row(2, PLACE_LINE), format!("{}{}", add1(), planted_reword("gs-video-1", T1, "tbd", WHY1))),
        (bad_row(1, "reword names no earlier added id"), format!("{}{}", reword1(), add1())),
        (bad_row(3, "reword follows the close of its id"), format!("{}{}{}", add1(), planted_close("gs-video-1", T1, "met", PTR2, ""), reword1())),
        (bad_row(3, "reword is before the last row of its id"), format!("{}{}{}", add1(), planted_reword("gs-video-1", T2, "the line moved once", "the operator moved it"), planted_reword("gs-video-1", T1, DONE3, WHY2))),
        (bad_row(2, "reword is before the last row of its id"), format!("{}{early}", add1())),
        ("harness: error: the goal store has a torn last line at line 3".to_string(), format!("{}{}{{\"op\":\"rew", add1(), reword1())),
        (bad_row(2, REASON_LINE), format!("{}{}", add1(), planted_reword("gs-video-1", T1, DONE2, "   "))),
        (bad_row(2, REASON_LINE), format!("{}{}", add1(), planted_reword("gs-video-1", T1, DONE2, &"a".repeat(501)))),
        (bad_row(2, "reword names no earlier added id"), format!("{}{}", add1(), planted_reword("other-goal", T1, DONE2, WHY1))),
    ]
    .into_iter()
    .map(|(line, body)| Bad { body, line })
    .collect();
    for b in &v {
        let t = Tmp::new();
        let store = t.named("goal.jsonl", &b.body);
        all_verbs_refused(&store, &b.line);
    }
}

/// A store that holds a reword row is a store like any other for the path rules: a link in the last part
/// of the path is refused and nothing is written through it; a linked parent folder is accepted.
#[test]
fn reword_store_links() {
    let t = Tmp::new();
    let target = t.named("real.jsonl", format!("{}{}", add1(), reword1()));
    let before = fs::read(&target).unwrap();
    let link = t.0.join("link.jsonl");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    all_verbs_refused(&link, NOT_REGULAR);
    assert_eq!(fs::read(&target).unwrap(), before, "the link target keeps its bytes");
    assert_eq!(lines(&link), 2, "nothing was appended through the link");
    let t = Tmp::new();
    let real_dir = t.0.join("real-dir");
    fs::create_dir_all(&real_dir).unwrap();
    let store = real_dir.join("goal.jsonl");
    fs::write(&store, "").unwrap();
    let link_dir = t.0.join("link-dir");
    std::os::unix::fs::symlink(&real_dir, &link_dir).unwrap();
    let via = link_dir.join("goal.jsonl");
    assert_eq!(code(&run(&add_args(&via, "gs-video-1", T0, "orch-a", "video 1 ships", DONE1, PTR))), 0);
    assert_eq!(code(&run(&reword_args(&via, "gs-video-1", T1, "orch-a", DONE2, WHY1))), 0);
    stdout_is(&run(&show_args(&via, "gs-video-1")), &format!("goal id=gs-video-1 state=open\ntitle: video 1 ships\ndone_when: {DONE2}\ndone_when_changes: 1\nadded {T0} by orch-a source: {PTR}\nreworded {T1} by orch-a was: {DONE1} reason: {WHY1}\n"));
    assert_eq!(lines(&store), 2);
}

/// Criterion 6: reword fails closed without a privacy list, refuses a deny token in its text, and a stored
/// reword row that holds a token listed after it was written stops every verb, naming the line and the
/// field, never the value.
#[test]
fn reword_privacy() {
    let t = Tmp::new();
    let store = t.store();
    assert_eq!(code(&seed(&store)), 0);
    let copy = t.copy_of(&store);
    let o = run_no_list(&reword_args(&store, "gs-video-1", T1, "orch-a", DONE2, WHY1));
    refused_unchanged(&store, &o, 2, "harness: error: no privacy list configured: an unscanned row is never stored", &copy);
    let o = run(&reword_args(&store, "gs-video-1", T1, "orch-a", &format!("see {}", home_path()), WHY1));
    refused_unchanged(&store, &o, 1, "harness: goal refused: field done_when has a privacy hit (home-path)", &copy);
    let o = run(&reword_args(&store, "gs-video-1", T1, "orch-a", &format!("clean text, poisoned by {DENY}"), WHY1));
    refused_unchanged(&store, &o, 1, "harness: goal refused: field done_when has a privacy hit (deny-token)", &copy);
    let o = run(&reword_args(&store, "gs-video-1", T1, "orch-a", DONE2, &format!("see {}", home_path())));
    refused_unchanged(&store, &o, 1, "harness: goal refused: field reason has a privacy hit (home-path)", &copy);
    let o = run(&reword_args(&store, "gs-video-1", T1, "orch-a", DONE2, &format!("clean text, poisoned by {DENY}")));
    refused_unchanged(&store, &o, 1, "harness: goal refused: field reason has a privacy hit (deny-token)", &copy);
    // a stored reword row that holds a token added to the list after it was written
    for (done, reason, field) in [(format!("ship it, says {LATE_DENY}"), WHY1.to_string(), "done_when"), (DONE2.to_string(), format!("ship it, says {LATE_DENY}"), "reason")] {
        let t = Tmp::new();
        let store = t.store();
        assert_eq!(code(&seed(&store)), 0);
        // written under the first list, which does not hold the word
        let o = run(&reword_args(&store, "gs-video-1", T1, "orch-a", &done, &reason));
        assert_eq!(code(&o), 0, "{}", err(&o));
        assert_eq!(code(&run(&show_args(&store, "gs-video-1"))), 0, "the row is clean under the list it was written with");
        let copy = t.copy_of(&store);
        let line = format!("harness: error: the goal store has a privacy hit at line 2 in field {field} (deny-token)");
        for (i, o) in every_verb(&store, LATE_DENY).iter().enumerate() {
            assert_eq!(code(o), 2, "verb {i}: {}", err(o));
            assert_eq!(err(o), format!("{line}\n"), "verb {i}");
            assert!(out(o).is_empty(), "verb {i} printed: {}", out(o));
            assert!(!err(o).contains(LATE_DENY), "verb {i}: the value is echoed: {}", err(o));
        }
        cmp(&store, &copy);
    }
}

/// Criterion 7: rewords and a close of one id in flight together. All share one `--at`, so no row is
/// refused for its time and each writer reaches the lock: the reword rows are exactly the rewords that
/// exited 0, every other reword is the closed-id refusal, and no reword row follows the close row.
///
/// The test itself holds the exclusive lock of the store while the 48 children start, so that they all
/// reach the lock together instead of trickling in one after another (on a store of two rows the read and
/// the write of a reword are microseconds apart, and a race that trickles never bites). No child may get
/// through while that lock is held: a reword that wrote without the lock is red here, before the round's
/// other checks. The lock is then released and the 48 writers serialize through it.
#[test]
fn reword_race() {
    const CLOSED: &str = "harness: goal refused: id is already closed\n";
    /// How long the lock is held: a child that honours it waits, a child that skips it is long done.
    const HOLD: std::time::Duration = std::time::Duration::from_millis(1500);
    let t = Tmp::new();
    for round in 0..4 {
        let store = t.named(&format!("goal-{round}.jsonl"), "");
        assert_eq!(code(&seed(&store)), 0, "{}", "the add did not store");
        let flag = t.0.join(format!("start-{round}"));
        let mut scripts: Vec<String> = (0..47)
            .map(|k| {
                wait_script(
                    &flag,
                    &format!("{bin} goal reword --store {store} --id gs-video-1 --at {at} --by orch-a --done-when {done} --reason 'the operator moved the line'", bin = q(BIN), store = q(&ss(&store)), at = T2, done = q(&format!("the line number {k} of the finish"))),
                )
            })
            .collect();
        scripts.push(wait_script(
            &flag,
            &format!("{bin} goal close --store {store} --id gs-video-1 --at {at} --by orch-a --status dropped --reason 'set aside'", bin = q(BIN), store = q(&ss(&store)), at = T2),
        ));
        // another process holds the exclusive lock of the store: this one
        let holder = fs::OpenOptions::new().read(true).append(true).open(&store).unwrap();
        holder.lock().unwrap();
        let mut kids = spawn_together(&flag, &scripts);
        std::thread::sleep(HOLD);
        let copy = t.copy_of(&store);
        for (i, k) in kids.iter_mut().enumerate() {
            let done = k.try_wait().unwrap();
            assert!(done.is_none(), "round {round}: child {i} exited with {done:?} while another process held the exclusive lock of the store");
        }
        assert_eq!(fs::read(&store).unwrap(), copy, "round {round}: a child wrote while another process held the exclusive lock of the store");
        holder.unlock().unwrap();
        drop(holder);
        let res = wait_all(kids);
        let (rew, close) = res.split_at(res.len() - 1);
        let close = &close[0];
        assert_eq!(close.0, Some(0), "round {round}: the close did not store: {close:?}");
        let stored = fs::read_to_string(&store).unwrap();
        let stored_lines: Vec<&str> = stored.lines().collect();
        let ok = rew.iter().filter(|r| r.0 == Some(0)).count();
        assert_eq!(rows_of(&stored, "reword"), ok, "round {round}: the reword rows are not the rewords that exited 0: {rew:?}");
        let reword_lines: Vec<&str> = stored_lines.iter().copied().filter(|l| l.starts_with("{\"op\":\"reword\"")).collect();
        let texts: std::collections::BTreeSet<&str> = reword_lines.iter().map(|l| l.split("\"done_when\":\"").nth(1).unwrap()).collect();
        assert_eq!(texts.len(), ok, "round {round}: a reword row is stored twice");
        for r in rew {
            if r.0 == Some(0) {
                assert!(r.1.is_empty(), "round {round}: a stored reword printed on stderr: {r:?}");
            } else {
                assert_eq!(r.0, Some(1), "round {round}: a loser is a refusal: {r:?}");
                assert_eq!(r.1, CLOSED, "round {round}: {r:?}");
            }
        }
        // one close row, and no row of the id after it
        let closes: Vec<usize> = stored_lines.iter().enumerate().filter(|(_, l)| l.starts_with("{\"op\":\"close\"")).map(|(i, _)| i).collect();
        assert_eq!(closes.len(), 1, "round {round}: one close row");
        assert!(stored_lines[closes[0] + 1..].iter().all(|l| !l.starts_with("{\"op\":\"reword\"")), "round {round}: a reword row follows the close row");
        assert_eq!(stored_lines.len(), 2 + ok, "round {round}: the store holds the add row, the reword rows and the close row");
        // the store lints clean
        let o = run(&list_args(&store));
        assert_eq!(code(&o), 0, "round {round}: the store does not lint clean: {}", err(&o));
        // the store lints clean, and show counts the changes that stored. A round may store no reword at all
        // (the close took the lock before every reword): the goal then has no reword row, and show prints
        // its count line only for a goal that has one.
        let o = run(&show_args(&store, "gs-video-1"));
        assert_eq!(code(&o), 0, "round {round}: {}", err(&o));
        let shown = out(&o).lines().filter(|l| l.starts_with("reworded ")).count();
        assert_eq!(shown, ok, "round {round}: show does not list each stored reword: {}", out(&o));
        let count_lines = out(&o).lines().filter(|l| l.starts_with("done_when_changes:")).count();
        if ok == 0 {
            assert_eq!(count_lines, 0, "round {round}: a goal with no reword row printed a count line: {}", out(&o));
        } else {
            assert!(out(&o).contains(&format!("\ndone_when_changes: {ok}\n")), "round {round}: {}", out(&o));
        }
        // a second path to a new line is refused: the id is still in the store
        let copy = t.copy_of(&store);
        let o = run(&add_args(&store, "gs-video-1", T2, "orch-a", "t", "a line", PTR));
        refused_unchanged(&store, &o, 1, "harness: goal refused: id is already in the store", &copy);
    }
}
