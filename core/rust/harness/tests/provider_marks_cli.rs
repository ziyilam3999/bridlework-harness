//! `harness provider out|back`: real binary, a marks file made at run time, made-up provider names.
use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const BIN: &str = env!("CARGO_BIN_EXE_harness");
static SEQ: AtomicUsize = AtomicUsize::new(0);
/// 2026-11-17T00:00:00Z
const NOW: &str = "1794873600000";
/// The words after `harness provider` of a valid call, split on `|`; `{m}` is the marks file.
const OUT_ARGS: &str = "out|--marks|{m}|--provider|aa|--until|2026-11-17T12:00:00Z|--code|1308|--now-ms|1794873600000";
const BACK_ARGS: &str = "back|--marks|{m}|--provider|aa|--now-ms|1794873600000";
const USAGE: &str = "usage: harness provider out --marks <abs file> --provider <name> --until <YYYY-MM-DDTHH:MM:SSZ|unknown> --code <token> [--now-ms <n>]\n       harness provider back --marks <abs file> --provider <name> [--now-ms <n>]\n";
const OUT: &str = "{\"v\":1,\"kind\":\"out\",\"ts_ms\":1794873600000,\"provider\":\"aa\",\"until\":\"2026-11-17T12:00:00Z\",\"code\":\"1308\"}\n";
const BACK: &str = "{\"v\":1,\"kind\":\"back\",\"ts_ms\":1794873600000,\"provider\":\"aa\"}\n";

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Scratch {
        let p = std::env::temp_dir().join(format!("pmk-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::SeqCst)));
        fs::create_dir_all(&p).unwrap();
        Scratch(p)
    }
    fn at(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_string()
    }
    fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
        v.sort();
        v
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Run `harness provider` with the words of `spec`, `{m}` replaced by the marks file.
fn run(spec: &str, m: &str) -> Output {
    let words: Vec<String> = spec.replace("{m}", m).split('|').map(str::to_string).collect();
    Command::new(BIN).arg("provider").args(words).stdin(Stdio::null()).output().unwrap()
}

fn show(o: &Output) -> String {
    format!("stdout={:?} stderr={:?}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

/// Exit 0: stdout is the one line, stderr is empty.
fn ok(o: &Output, line: &str) {
    assert_eq!(o.status.code(), Some(0), "{}", show(o));
    assert_eq!(String::from_utf8_lossy(&o.stdout), format!("{line}\n"));
    assert!(o.stderr.is_empty(), "{}", show(o));
}

/// Exit 2: one `harness: error:` line with a reason, then the two usage lines; stdout empty.
fn usage(o: &Output) {
    assert_eq!(o.status.code(), Some(2), "{}", show(o));
    assert!(o.stdout.is_empty(), "{}", show(o));
    let e = String::from_utf8_lossy(&o.stderr).to_string();
    let (why, rest) = e.split_once('\n').unwrap_or_default();
    assert!(why.starts_with("harness: error: ") && why.len() > "harness: error: ".len() && rest == USAGE, "{e}");
}

/// Exit 3: one stderr line that names the verb, the marks file and a cause; stdout empty.
fn refused(o: &Output, verb: &str) {
    assert_eq!(o.status.code(), Some(3), "{}", show(o));
    assert!(o.stdout.is_empty(), "{}", show(o));
    let e = String::from_utf8_lossy(&o.stderr).to_string();
    let head = format!("harness: provider {verb} refused: marks file: ");
    assert!(e.starts_with(&head) && !e[head.len()..].trim_end().is_empty() && e.matches('\n').count() == 1 && e.ends_with('\n'), "{e}");
}

#[test]
fn out_back_out_append_their_rows_and_a_missing_marks_file_is_made() {
    let d = Scratch::new();
    let m = d.at("marks.jsonl");
    ok(&run(OUT_ARGS, &m), "provider=aa mark=out until=2026-11-17T12:00:00Z code=1308");
    ok(&run(BACK_ARGS, &m), "provider=aa mark=back");
    let long = OUT_ARGS.replace("aa|--until|2026-11-17T12:00:00Z|--code|1308|", "abcdefghijklmnop|--until|unknown|--code|0123456789-abcde|");
    ok(&run(&long, &m), "provider=abcdefghijklmnop mark=out until=unknown code=0123456789-abcde");
    let big = "{\"v\":1,\"kind\":\"out\",\"ts_ms\":1794873600000,\"provider\":\"abcdefghijklmnop\",\"until\":\"unknown\",\"code\":\"0123456789-abcde\"}\n";
    assert_eq!(fs::read_to_string(&m).unwrap(), format!("{OUT}{BACK}{big}"));
    assert_eq!(d.names(), ["marks.jsonl"]);
    // Earlier rows are not judged.
    fs::remove_file(&m).unwrap();
    fs::write(&m, "not json\n{\"v\":9}\n").unwrap();
    ok(&run(BACK_ARGS, &m), "provider=aa mark=back");
    assert_eq!(fs::read_to_string(&m).unwrap(), format!("not json\n{{\"v\":9}}\n{BACK}"));
}

#[test]
fn until_is_taken_one_second_after_now_and_exactly_8_days_after_now() {
    let d = Scratch::new();
    let m = d.at("marks.jsonl");
    let tail = "2026-11-17T12:00:00Z|--code|1308|--now-ms|1794873600000";
    let at = |u: &str, now: &str| run(&OUT_ARGS.replace(tail, &format!("{u}|--code|1308|--now-ms|{now}")), &m);
    // The other untils: a leap day of 2000 and of 2024, the year turn, then the last second of 9999.
    for (u, now) in [("2026-11-17T00:00:01Z", NOW), ("2026-11-25T00:00:00Z", NOW), ("2000-02-29T00:00:00Z", "951696000000"), ("2024-02-29T00:00:01Z", "1709164800000"), ("2027-01-01T00:00:00Z", "1798588800000"), ("9999-12-31T23:59:59Z", "253401609599000")] {
        ok(&at(u, now), &format!("provider=aa mark=out until={u} code=1308"));
        let row = format!("{{\"v\":1,\"kind\":\"out\",\"ts_ms\":{now},\"provider\":\"aa\",\"until\":\"{u}\",\"code\":\"1308\"}}\n");
        assert!(fs::read_to_string(&m).unwrap().ends_with(&row), "{u}");
    }
    ok(&run(&BACK_ARGS.replace(NOW, "253401609599000"), &m), "provider=aa mark=back");
    assert_eq!(fs::read_to_string(&m).unwrap().lines().last(), Some("{\"v\":1,\"kind\":\"back\",\"ts_ms\":253401609599000,\"provider\":\"aa\"}"));
    ok(&run(&OUT_ARGS.replace("|1308|", "|7|"), &m), "provider=aa mark=out until=2026-11-17T12:00:00Z code=7");
    fs::remove_file(&m).unwrap();
    for (u, now) in [("2026-11-17T00:00:00Z", NOW), ("2026-11-25T00:00:01Z", NOW), ("2026-11-16T23:59:59Z", NOW), ("2026-02-29T00:00:01Z", NOW), ("2026-11-31T00:00:00Z", "1795824000000"), ("2026-11-00T00:00:00Z", "1793145600000"), ("2026-13-01T00:00:01Z", "1798416000000"), ("2026-02-29T00:00:00Z", "1772150400000"), ("2100-02-29T00:00:00Z", "4107369600000")] {
        usage(&at(u, now));
        assert!(!std::path::Path::new(&m).exists(), "{u}");
    }
}

#[test]
fn without_now_ms_the_row_holds_the_time_of_the_call() {
    let d = Scratch::new();
    let m = d.at("marks.jsonl");
    let clock = || SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
    let before = clock();
    ok(&run(&BACK_ARGS.replace("|--now-ms|1794873600000", ""), &m), "provider=aa mark=back");
    let after = clock();
    let row = fs::read_to_string(&m).unwrap();
    let ts: u64 = row.split("\"ts_ms\":").nth(1).unwrap().chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap();
    assert_eq!(row, format!("{{\"v\":1,\"kind\":\"back\",\"ts_ms\":{ts},\"provider\":\"aa\"}}\n"));
    assert!(before <= ts && ts <= after, "before={before} ts={ts} after={after}");
}

#[test]
fn usage_refusals_exit_2_and_write_nothing() {
    let d = Scratch::new();
    let m = d.at("marks.jsonl");
    let mut cases: Vec<String> = vec!["sideways|--marks|{m}|--provider|aa|--now-ms|1794873600000".into(), "out".into(), "back".into(), BACK_ARGS.replace("--provider|aa", "provider|aa")];
    for (base, flags) in [
        (OUT_ARGS, &["--marks|{m}|", "--provider|aa|", "--until|2026-11-17T12:00:00Z|", "--code|1308|"][..]),
        (BACK_ARGS, &["--marks|{m}|", "--provider|aa|"][..]),
    ] {
        for f in flags {
            cases.push(base.replace(f, ""));
        }
    }
    // A flag given twice, an unknown flag, a stray word, a flag without its value, a flag of the other verb.
    for base in [OUT_ARGS, BACK_ARGS] {
        for f in ["--marks|{m}|", "--provider|aa|", "--until|2026-11-17T12:00:00Z|", "--code|1308|", "--now-ms|1794873600000|", "--bogus|x", "stray", "--marks=x", "--provider", "--until|unknown", "--code|x"] {
            cases.push(format!("{base}|{f}"));
        }
    }
    // A relative marks file, then a name, a code and a clock that are refused.
    for bad in ["marks.jsonl", ""] {
        cases.push(OUT_ARGS.replace("--marks|{m}|", &format!("--marks|{bad}|")));
    }
    for p in ["", "Aa", "a_b", "1a", "aa bb", "aé", "abcdefghijklmnopq"] {
        for base in [OUT_ARGS, BACK_ARGS] {
            cases.push(base.replace("--provider|aa|", &format!("--provider|{p}|")));
        }
    }
    for c in ["", "-x", "_x", "A", "a.b", "a_b", "x y", "é", "abcdefghijklmnopq"] {
        cases.push(OUT_ARGS.replace("--code|1308|", &format!("--code|{c}|")));
    }
    for n in ["", "-1", "+5", " 5", "1.5", "12x", "253401609599001", "253401609600000", "99999999999999999999999"] {
        for base in [OUT_ARGS, BACK_ARGS] {
            cases.push(base.replace(NOW, n));
        }
    }
    // An until that is not the form, or is no real UTC second.
    for u in [
        "2026-11-17T24:00:00Z", "2026-11-17T12:60:00Z", "2026-11-17T12:00:60Z", "2026-11-31T12:00:00Z", "2026-11-17T+1:00:00Z", "2026-11-17T12:00:00Z ", "2026-11-17T12:00:00+00:00",
        "2026-11-17T12:00:00Ｚ", "2026-11-17t12:00:00Z", "2026-11-17 12:00:00Z", "2026-02-29T00:00:01Z", "2026-13-01T00:00:01Z", "2026-11-00T00:00:01Z", "UNKNOWN", "unknown ", "",
    ] {
        cases.push(OUT_ARGS.replace("--until|2026-11-17T12:00:00Z|", &format!("--until|{u}|")));
    }
    for c in &cases {
        usage(&run(c, &m));
    }
    usage(&Command::new(BIN).arg("provider").stdin(Stdio::null()).output().unwrap());
    assert!(d.names().is_empty(), "a refused call wrote: {:?}", d.names());
}

#[test]
fn marks_file_refusals_exit_3_and_write_nothing() {
    let d = Scratch::new();
    fs::create_dir(d.0.join("folder")).unwrap();
    fs::write(d.0.join("torn"), "{\"v\":1}").unwrap();
    fs::write(d.0.join("target"), "").unwrap();
    std::os::unix::fs::symlink("target", d.0.join("link")).unwrap();
    std::os::unix::fs::symlink("nowhere", d.0.join("broken")).unwrap();
    fs::write(d.0.join("closed"), "").unwrap();
    fs::set_permissions(d.0.join("closed"), fs::Permissions::from_mode(0o000)).unwrap();
    assert!(Command::new("/usr/bin/mkfifo").arg(d.0.join("fifo")).status().unwrap().success());
    let before = d.names();
    // A link, a broken link, a folder, a fifo, a file that cannot be opened, a torn last line, a missing folder.
    for name in ["link", "broken", "folder", "fifo", "closed", "torn", "none/marks.jsonl"] {
        for spec in [OUT_ARGS, BACK_ARGS] {
            refused(&run(spec, &d.at(name)), spec.split('|').next().unwrap());
        }
    }
    assert_eq!(d.names(), before);
    assert_eq!(String::from_utf8_lossy(&run(BACK_ARGS, &d.at("torn")).stderr), "harness: provider back refused: marks file: the marks file ends in a torn line\n");
    assert_eq!((fs::read_to_string(d.0.join("torn")).unwrap(), fs::read_to_string(d.0.join("target")).unwrap()), ("{\"v\":1}".to_string(), String::new()));
}

#[test]
fn eight_writers_wait_for_the_lock_and_then_leave_eight_whole_rows() {
    let d = Scratch::new();
    let m = d.at("marks.jsonl");
    fs::write(&m, "").unwrap();
    let held = File::open(&m).unwrap();
    held.lock_shared().unwrap();
    let mut writers: Vec<Child> = (0..8).map(|i| Command::new(BIN).args(["provider", "back", "--marks", &m, "--provider", &format!("w{i}"), "--now-ms", NOW]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap()).collect();
    // For 60 rounds of 20 ms no writer ends and nothing is written.
    for _ in 0..60 {
        for w in &mut writers {
            assert!(w.try_wait().unwrap().is_none(), "a writer ended while the lock was held");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(fs::metadata(&m).unwrap().len(), 0);
    held.unlock().unwrap();
    for w in &mut writers {
        assert!(w.wait().unwrap().success(), "a writer failed after the lock was let go");
    }
    let got = fs::read_to_string(&m).unwrap();
    assert!(got.ends_with('\n') && got.matches('\n').count() == 8, "{got}");
    let mut rows: Vec<String> = got.lines().map(str::to_string).collect();
    rows.sort();
    let want: Vec<String> = (0..8).map(|i| format!("{{\"v\":1,\"kind\":\"back\",\"ts_ms\":1794873600000,\"provider\":\"w{i}\"}}")).collect();
    assert_eq!(rows, want);
}
