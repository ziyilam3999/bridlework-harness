//! `harness session packet-check`: real binary, synthetic packets written at run time. `check` asserts whole stdout, whole stderr,
//! the exact exit code and an equal snapshot of the scratch folder before and after the run.
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_harness");
const USAGE: &str = "usage: harness session packet-check --packet <abs file>";
const CAP: usize = 65536;
const FIELDS: [&str; 16] = ["objective", "focus_groups", "active_tickets", "acceptance_criteria", "completed_work", "decisions", "constraints", "blockers", "do_not_repeat", "wiki_pages", "controls", "git_state", "verification", "review_status", "main_plan", "next_action"];
static SEQ: AtomicUsize = AtomicUsize::new(0);

struct S(PathBuf);
impl S {
    fn new() -> S {
        let d = std::env::temp_dir().join(format!("pktchk-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::SeqCst)));
        fs::create_dir_all(&d).unwrap();
        S(d)
    }
    fn put(&self, name: &str, body: &[u8]) -> String {
        let p = self.0.join(name).to_str().unwrap().to_string();
        fs::write(&p, body).unwrap();
        p
    }
}
impl Drop for S {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// `v` and the 16 fields (`decisions` with a line feed, `blockers` none, the rest `text`), minus `drop`, with each pair of `over` as raw JSON.
fn packet(drop: &[&str], over: &[(&str, &str)]) -> String {
    let plain = |f: &str| match f { "v" => "1", "decisions" => "\"line one\\nline two\"", "blockers" => "\"none\"", _ => "\"text\"" };
    let mut kvs = Vec::new();
    for f in std::iter::once("v").chain(FIELDS.iter().copied()) {
        if !drop.contains(&f) {
            kvs.push(format!("\"{f}\":{}", over.iter().find(|(k, _)| *k == f).map_or(plain(f), |(_, v)| *v)));
        }
    }
    format!("{{{}}}", kvs.join(","))
}
fn plus(packet: &str, pair: &str) -> String {
    format!("{},{pair}}}", &packet[..packet.len() - 1])
}

/// Each entry of the scratch folder with its kind and, for a file, its bytes, so that a change to either shows (a link is not followed).
fn snap(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir).unwrap() {
        let e = e.unwrap();
        let kind = e.file_type().unwrap();
        let bytes = if kind.is_file() { format!("{:?}", fs::read(e.path())) } else { String::new() };
        out.push(format!("{:?} {kind:?} {bytes}", e.file_name()));
    }
    out.sort();
    out
}
/// Runs the binary with the arguments after the verb and makes the assertions common to the tests.
fn check(s: &S, args: &[&str], out: &str, err: &str, code: i32) {
    let before = snap(&s.0);
    let o = Command::new(BIN).args(["session", "packet-check"]).args(args).stdin(Stdio::null()).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout), out, "stdout");
    assert_eq!(String::from_utf8_lossy(&o.stderr), err, "stderr");
    assert_eq!(o.status.code(), Some(code), "exit code");
    assert_eq!(snap(&s.0), before, "the scratch folder changed");
}
fn refused(s: &S, body: &[u8], why: &str) {
    let p = s.put("p.json", body);
    check(s, &["--packet", &p], "", &format!("harness: packet-check refused: {why}\n"), 3);
}
/// `body` as the packet file: the packet line names the fields not filled (`missing`, joined with a comma).
fn whole(s: &S, body: &[u8], missing: &str) {
    let p = s.put("p.json", body);
    let out = format!("packet fields={} of=16 bytes={} missing={missing}\n", if missing == "none" { 16 } else { 16 - missing.split(',').count() }, body.len());
    check(s, &["--packet", &p], &out, "", if missing == "none" { 0 } else { 10 });
}

#[test]
fn packet_with_v_and_the_16_fields_is_whole_up_to_the_cap() {
    let s = S::new();
    let good = packet(&[], &[]);
    assert!(good.contains("\"decisions\":\"line one\\nline two\",\"constraints\":\"text\",\"blockers\":\"none\""));
    whole(&s, good.as_bytes(), "none");
    whole(&s, packet(&[], &[("next_action", "\"none\"")]).as_bytes(), "none");
    let full = format!("{good}{}", " ".repeat(CAP - good.len()));
    assert_eq!(full.len(), CAP);
    whole(&s, full.as_bytes(), "none");
}
#[test]
fn each_field_absent_empty_or_white_is_not_filled() {
    let s = S::new();
    for f in FIELDS {
        whole(&s, packet(&[f], &[]).as_bytes(), f);
        whole(&s, packet(&[], &[(f, "\"\"")]).as_bytes(), f);
        for w in [" ", "\\n", "\\t", "\u{a0}"] {
            whole(&s, packet(&[], &[(f, &format!("\"{w}\""))]).as_bytes(), f);
        }
    }
    whole(&s, b"{\"v\":1}", &FIELDS.join(","));
}
#[test]
fn file_that_is_not_one_json_object_is_refused() {
    let s = S::new();
    let good = packet(&[], &[]);
    let mut bad_byte = good.clone().into_bytes();
    bad_byte[30] = 0xff;
    for body in [Vec::new(), b"[]".to_vec(), good.as_bytes()[..good.len() - 1].to_vec(), format!("{good}\n{good}").into_bytes(), bad_byte] { refused(&s, &body, "not one JSON object"); }
}
#[test]
fn keys_are_judged_twice_string_unknown_then_v() {
    let s = S::new();
    for (body, why) in [
        (plus(&packet(&[], &[]), "\"blockers\":null"), "a key is given twice"),
        (plus(&packet(&[], &[]), "\"blockers\":\"x\""), "a key is given twice"),
        (plus(&packet(&[], &[("blockers", "null")]), "\"blockers\":\"x\""), "a key is given twice"),
        (plus(&packet(&[], &[]), "\"v\":1"), "a key is given twice"),
        (plus(&plus(&packet(&[], &[]), "\"extra\":1"), "\"extra\":1"), "a key is given twice"),
        (packet(&[], &[("blockers", "null")]), "blockers is not a string"),
        (plus(&packet(&[], &[("blockers", "null")]), "\"extra\":1"), "blockers is not a string"),
        (packet(&[], &[("v", "2"), ("blockers", "null")]), "blockers is not a string"),
        (packet(&[], &[("blockers", "[]")]), "blockers is not a string"),
        (plus(&packet(&[], &[]), "\"extra\":\"zebrafish\""), "an unknown key"),
        (plus(&packet(&["blockers"], &[]), "\"extra\":\"zebrafish\""), "an unknown key"),
        (plus(&packet(&[], &[("v", "2")]), "\"extra\":1"), "an unknown key"),
        (packet(&["blockers"], &[("v", "2")]), "v is not 1"),
        (packet(&[], &[("v", "2"), ("next_action", "\"a\\nb\"")]), "v is not 1"),
        (packet(&["blockers"], &[("next_action", "\"a\\nb\"")]), "next_action is not one line"),
        (packet(&["v"], &[]), "v is not 1"),
        (packet(&[], &[("v", "\"1\"")]), "v is not 1"),
    ] {
        refused(&s, body.as_bytes(), why);
    }
}
#[test]
fn a_filled_next_action_with_a_break_is_refused_and_a_blank_one_is_not_filled() {
    let s = S::new();
    for v in ["\"a\\nb\"", "\"a\\n\"", "\"a\\rb\"", "\"a\\tb\"", "\"a\\u2028b\"", "\"a\u{2029}b\"", "\"a\u{85}b\""] { refused(&s, packet(&[], &[("next_action", v)]).as_bytes(), "next_action is not one line"); }
    whole(&s, packet(&[], &[("next_action", "\" \\n \"")]).as_bytes(), "next_action");
}
#[test]
fn link_folder_fifo_missing_and_unopenable_file_are_refused() {
    let s = S::new();
    let p = s.0.join("p.json").to_str().unwrap().to_string();
    let refused = |why: &str| check(&s, &["--packet", &p], "", &format!("harness: packet-check refused: {why}\n"), 3);
    symlink(s.put("real.json", packet(&[], &[]).as_bytes()), &p).unwrap();
    refused("the file is a symbolic link");
    fs::remove_file(&p).unwrap();
    fs::create_dir(&p).unwrap();
    refused("not a regular file");
    fs::remove_dir(&p).unwrap();
    assert!(Command::new("mkfifo").arg(&p).status().unwrap().success());
    refused("not a regular file");
    fs::remove_file(&p).unwrap();
    refused("the file cannot be opened: entity not found");
    s.put("p.json", packet(&[], &[]).as_bytes());
    fs::set_permissions(&p, fs::Permissions::from_mode(0o000)).unwrap();
    refused("the file cannot be opened: permission denied");
}
#[test]
fn file_over_the_cap_is_refused_before_its_shape_is_judged() {
    let s = S::new();
    let good = packet(&[], &[]);
    let over = format!("{good}{}", " ".repeat(CAP - good.len() + 1));
    assert_eq!(over.len(), CAP + 1);
    for body in [over.as_bytes(), &[b'x'; CAP + 1]] { refused(&s, body, "over 65536 bytes"); }
}
#[test]
fn bad_calls_print_the_usage_line_and_read_no_file() {
    let s = S::new();
    let p = s.put("p.json", &[b'x'; CAP + 1]);
    let slash = format!("{p}/");
    for args in [&[][..], &["--packet"][..], &["--packet", ""], &["--packet", "p.json"], &[p.as_str()], &["--other", &p], &["--packet", &p, "--packet", &p], &["--packet", &p, "stray"], &["--packet", &slash]] { check(&s, args, "", &format!("{USAGE}\n"), 2); }
}
#[test]
fn usage_line_of_the_session_verb_group_names_the_verb() {
    let o = Command::new(BIN).arg("session").output().unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("session packet-check --packet <abs file>"));
}
#[test]
fn white_is_judged_as_the_schema_pattern_judges_it() {
    let s = S::new();
    // U+FEFF is white to the schema `\S`, U+0085 is not; a field of only the first is not filled, of only the second is (next_action is the exception, tested after the loop).
    for f in FIELDS.iter().filter(|f| **f != "next_action") {
        for w in ["\u{feff}", "\\ufeff", " \u{feff}\u{a0}\\n"] { whole(&s, packet(&[], &[(f, &format!("\"{w}\""))]).as_bytes(), f); }
        for w in ["\u{85}", "\\u0085", "\u{85} "] { whole(&s, packet(&[], &[(f, &format!("\"{w}\""))]).as_bytes(), "none"); }
    }
    whole(&s, packet(&[], &[("next_action", "\"\u{feff}\"")]).as_bytes(), "next_action");
    refused(&s, packet(&[], &[("next_action", "\"\u{85}\"")]).as_bytes(), "next_action is not one line");
}
#[test]
fn a_closed_stdout_leaves_the_exit_code_and_stderr_as_they_are() {
    let s = S::new();
    for (body, code) in [(packet(&[], &[]), 0), (packet(&["blockers"], &[]), 10)] {
        let p = s.put("p.json", body.as_bytes());
        // Not a pipe: a process that another test is starting can hold a copy of its read end.
        let (w, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
        w.shutdown(std::net::Shutdown::Write).unwrap();
        assert_eq!(std::io::Write::write(&mut &w, b"x").unwrap_err().kind(), std::io::ErrorKind::BrokenPipe);
        let o = Command::new(BIN).args(["session", "packet-check", "--packet", &p]).stdout(Stdio::from(std::os::fd::OwnedFd::from(w))).output().unwrap();
        assert_eq!((o.status.code(), String::from_utf8_lossy(&o.stderr).into_owned()), (Some(code), String::new()));
    }
}
