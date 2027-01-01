//! `harness session packet-write`: the real binary on a made-up session, log, draft and out folder.
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::PathBuf;
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_harness");
const SID: &str = "11111111-2222-4333-8444-555555555555";
const NAME: &str = "11111111-2222-4333-8444-555555555555.json";
const START: &str = "1795190400000";
const NEXT_DAY: &str = "1795276800000";
const DUE: &str = "rotation due=yes reason=day compactions=0 start_day=2026-11-21 now_day=2026-11-22";
const FIELDS: &str = "objective focus_groups active_tickets acceptance_criteria completed_work decisions constraints blockers do_not_repeat wiki_pages controls git_state verification review_status main_plan next_action";
const USAGE: &str = "usage: harness session packet-write --draft <abs file> --out-dir <abs dir> <the flags of rotation-check>";
const TAKEN: &str = "out folder: 11111111-2222-4333-8444-555555555555.json is already there";

struct Case(PathBuf);
impl Case {
    /// A session with a peak context of 250000 that started at `START`, a whole draft and an empty out folder.
    fn new(tag: &str) -> Case {
        let c = Case(std::env::temp_dir().join(format!("packet-write-{tag}-{}", std::process::id())));
        fs::create_dir_all(c.p("out")).unwrap();
        fs::write(c.p("log"), format!("{{\"v\":2,\"kind\":\"session_started\",\"ts_ms\":{START},\"session_id\":\"{SID}\",\"source\":\"hook\"}}\n")).unwrap();
        let usage = "{\"input_tokens\":250000,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0,\"output_tokens\":1}";
        fs::write(c.p(&format!("{SID}.jsonl")), format!("{{\"type\":\"assistant\",\"message\":{{\"id\":\"m1\",\"usage\":{usage}}}}}\n")).unwrap();
        c.draft("x", 0);
        c
    }
    fn p(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_string()
    }
    /// Makes the draft a whole packet, each field `text`, with `pad` spaces at the end.
    fn draft(&self, text: &str, pad: usize) -> String {
        let rows: Vec<String> = FIELDS.split(' ').map(|f| format!("\"{f}\":\"{text}\"")).collect();
        let body = format!("{{\"v\":1,{}}}{}", rows.join(","), " ".repeat(pad));
        fs::write(self.p("draft"), &body).unwrap();
        body
    }
    fn args(&self, now: &str, draft: &str, out: &str) -> Vec<String> {
        let (d, o, l, t) = (self.p(draft), self.p(out), self.p("log"), self.p(&format!("{SID}.jsonl")));
        ["--draft", &d, "--out-dir", &o, "--log", &l, "--session-id", SID, "--transcript", &t, "--utc-offset", "+08:00", "--now-ms", now].map(String::from).to_vec()
    }
    fn names(&self) -> Vec<String> {
        fs::read_dir(self.p("out")).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect()
    }
    /// A run that leaves the out folder untouched, its time of change included.
    fn idle(&self, args: &[String], want: Answer) {
        let time = || fs::metadata(self.p("out")).unwrap().modified().unwrap();
        let before = time();
        assert_eq!(run(args), want, "{args:?}");
        assert_eq!(before, time(), "the out folder was touched: {args:?}");
    }
}
impl Drop for Case {
    fn drop(&mut self) {
        let _ = fs::set_permissions(self.p("out"), fs::Permissions::from_mode(0o755));
        let _ = fs::remove_dir_all(&self.0);
    }
}

type Answer = (Option<i32>, String, String);
fn answer(c: &mut Command) -> Answer {
    let o = c.output().unwrap();
    (o.status.code(), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}
fn run(args: &[String]) -> Answer {
    answer(Command::new(BIN).args(["session", "packet-write"]).args(args))
}
fn refused(why: &str) -> Answer {
    (Some(3), String::new(), format!("harness: packet-write refused: {why}\n"))
}

#[test]
fn not_due_writes_nothing_and_reads_no_draft() {
    let c = Case::new("not-due");
    for (draft, out) in [("draft", "out"), ("gone", "out"), ("draft", "gone")] {
        c.idle(&c.args(START, draft, out), (Some(0), "rotation due=no reason=none compactions=0 start_day=2026-11-21 now_day=2026-11-21\n".into(), String::new()));
    }
}

#[test]
fn due_writes_the_draft_and_a_taken_name_stays() {
    let c = Case::new("due");
    let body = c.draft("x", 3);
    let out = format!("{DUE}\npacket written={NAME} bytes={}\n", body.len());
    assert_eq!(run(&c.args(NEXT_DAY, "draft", "out/")), (Some(10), out, String::new()));
    let file = c.p(&format!("out/{NAME}"));
    assert_eq!((c.names(), fs::read_to_string(&file).unwrap()), (vec![NAME.to_string()], body.clone()));
    assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    c.draft("y", 0);
    let again = c.args(NEXT_DAY, "draft", "out");
    assert_eq!(run(&again), refused(TAKEN));
    assert_eq!(run(&c.args(NEXT_DAY, "log", "out")), refused("draft: an unknown key"), "the draft before the name");
    assert_eq!((c.names(), fs::read_to_string(&file).unwrap()), (vec![NAME.to_string()], body));
    // A dangling link with the name is something with the name too.
    fs::remove_file(&file).unwrap();
    symlink("nowhere", &file).unwrap();
    assert_eq!(run(&again), refused(TAKEN));
    assert_eq!((c.names(), fs::read_link(&file).unwrap()), (vec![NAME.to_string()], PathBuf::from("nowhere")));
    // Eight runs at once, ten times: one writes.
    for _ in 0..10 {
        fs::remove_file(&file).unwrap();
        let runs: Vec<_> = (0..8).map(|_| again.clone()).map(|a| std::thread::spawn(move || run(&a).0)).collect();
        assert_eq!(runs.into_iter().map(|r| r.join().unwrap()).filter(|c| *c == Some(10)).count(), 1);
    }
}

#[test]
fn the_threshold_of_the_config_decides() {
    let c = Case::new("config");
    let example = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../config/harness.example.yaml")).unwrap();
    let args = [c.args(START, "draft", "out"), vec!["--config".to_string(), c.p("cfg")]].concat();
    for (limit, code, files) in [("250001", 0, 0), ("250000", 10, 1)] {
        fs::write(c.p("cfg"), example.replacen("  l_tokens: 1\n", &format!("  l_tokens: 1\n  rotate_context_tokens: {limit}\n"), 1)).unwrap();
        assert_eq!((run(&args).0, c.names().len()), (Some(code), files), "{limit}");
    }
}

/// A file size limit stops the write inside the packet: the signal kills the run, or the write fails when it is ignored.
#[test]
fn a_stop_half_way_leaves_no_packet() {
    let c = Case::new("half");
    c.draft("x", 60000);
    let args = c.args(NEXT_DAY, "draft", "out");
    let limited = |sh: &str| answer(Command::new("sh").args(["-c", sh, BIN, "session", "packet-write"]).args(&args));
    assert_eq!(limited("trap '' XFSZ; ulimit -f 8; exec \"$0\" \"$@\""), refused("out folder: the packet cannot be written: file too large"));
    assert!(c.names().is_empty(), "a write that failed takes its temp file away");
    assert_eq!(limited("ulimit -c 0; ulimit -f 8; exec \"$0\" \"$@\"").0, None, "killed by the signal");
    let left = c.names();
    assert!(left.len() == 1 && left[0].starts_with(&format!(".{NAME}.")), "stopped inside the write: {left:?}");
    // Something with the temp name (the shell's process id is the one of the run) is not written through or taken away.
    let planted = limited(&format!("cd '{}' && ln -s ../victim \".{NAME}.$$.tmp\" && exec \"$0\" \"$@\"", c.p("out")));
    assert_eq!(planted, refused("out folder: the packet cannot be written: entity already exists"));
    assert_eq!((c.names().len(), c.0.join("victim").exists()), (2, false));
    assert_eq!(run(&args).0, Some(10), "the next run writes");
}

#[test]
fn a_bad_draft_or_out_folder_is_refused() {
    let c = Case::new("bad");
    fs::write(c.p("part"), c.draft("x", 0).replace("\"blockers\":\"x\",", "").replace("\"main_plan\":\"x\"", "\"main_plan\":\" \"")).unwrap();
    symlink(c.p("out"), c.p("link")).unwrap();
    symlink(c.p("draft"), c.p("draft-link")).unwrap();
    for out in ["out", "gone"] {
        c.idle(&c.args(NEXT_DAY, "part", out), refused("draft: not filled: blockers,main_plan"));
        c.idle(&c.args(NEXT_DAY, "log", out), refused("draft: an unknown key"));
        c.idle(&c.args(NEXT_DAY, "draft-link", out), refused("draft: the file is a symbolic link"));
        c.idle(&c.args(NEXT_DAY, "gone", out), refused("draft: the file cannot be opened: entity not found"));
    }
    for out in ["gone", "link", "link/", "draft"] {
        c.idle(&c.args(NEXT_DAY, "draft", out), refused("out folder: missing, a link or not a folder"));
    }
    assert!(!c.0.join("gone").exists());
    fs::set_permissions(c.p("out"), fs::Permissions::from_mode(0o555)).unwrap();
    c.idle(&c.args(NEXT_DAY, "draft", "out"), refused("out folder: the packet cannot be written: permission denied"));
    fs::write(c.p("log"), "").unwrap();
    c.idle(&c.args(NEXT_DAY, "gone", "out"), (Some(3), String::new(), "harness: rotation-check refused: start record: no start row for the session\n".into()));
}

#[test]
fn a_bad_call_is_exit_2() {
    let c = Case::new("usage");
    let good = c.args(NEXT_DAY, "draft", "out");
    let with = |i: usize, v: &str| [&good[..i], &[v.to_string()], &good[i + 1..]].concat();
    for args in [vec![], good[2..].to_vec(), [&good[..2], &good[4..]].concat(), good[..1].to_vec(), with(1, "x"), with(3, "x"), with(3, "")] {
        c.idle(&args, (Some(2), String::new(), format!("{USAGE}\n")));
    }
    // The flags after the two are judged by rotation-check, so a flag given twice is one it does not know.
    for i in [1, 3] {
        assert_eq!(run(&[&with(i, "x")[..], &["--other".to_string()]].concat()).2, format!("{USAGE}\n"), "the own flags first: {i}");
    }
    for args in [with(4, "--other"), [&good[..], &good[..2]].concat()] {
        let o = run(&args);
        assert!(o.0 == Some(2) && o.1.is_empty() && o.2.starts_with("harness: error: bad arguments\nusage: harness session rotation-check "), "{o:?}");
    }
    assert!(answer(Command::new(BIN).arg("session")).2.contains(&USAGE["usage: harness ".len()..]));
}

/// A socket shut down for writing. Not a pipe: a process that another test is starting can hold a copy of its read end.
fn shut() -> std::process::Stdio {
    let (w, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
    w.shutdown(std::net::Shutdown::Write).unwrap();
    assert_eq!(std::io::Write::write(&mut &w, b"x").unwrap_err().kind(), std::io::ErrorKind::BrokenPipe);
    std::os::fd::OwnedFd::from(w).into()
}

#[test]
fn a_closed_stdout_still_writes_the_packet_and_exits_10() {
    let c = Case::new("closed");
    let o = Command::new(BIN).args(["session", "packet-write"]).args(c.args(NEXT_DAY, "draft", "out")).stdout(shut()).output().unwrap();
    assert_eq!((o.status.code(), String::from_utf8_lossy(&o.stderr).into_owned(), c.names()), (Some(10), String::new(), vec![NAME.to_string()]));
}

#[test]
fn a_closed_stdout_leaves_a_not_due_run_at_exit_0() {
    let c = Case::new("closed-idle");
    let o = Command::new(BIN).args(["session", "packet-write"]).args(c.args(START, "draft", "out")).stdout(shut()).output().unwrap();
    assert_eq!((o.status.code(), String::from_utf8_lossy(&o.stderr).into_owned(), c.names()), (Some(0), String::new(), Vec::<String>::new()));
}

#[test]
fn the_draft_is_judged_blank_as_the_schema_judges_it() {
    let c = Case::new("odd");
    let base = c.draft("x", 0);
    let with = |v: &str| fs::write(c.p("odd"), base.replace("\"blockers\":\"x\"", &format!("\"blockers\":\"{v}\""))).unwrap();
    with("\u{feff}");
    c.idle(&c.args(NEXT_DAY, "odd", "out"), refused("draft: not filled: blockers"));
    assert!(c.names().is_empty());
    with("\u{85}");
    let (code, _, err) = run(&c.args(NEXT_DAY, "odd", "out"));
    assert_eq!((code, err, c.names()), (Some(10), String::new(), vec![NAME.to_string()]));
}
