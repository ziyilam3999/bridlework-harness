//! `harness provider out|back|pick|judge`: real binary, a marks file made at run time by `out`, `back` or the test, made-up provider names; for
//! `judge` made-up launch records and transcripts.
use std::fs::{self, File};
use std::io::Write;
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
const USAGE: &str = "usage: harness provider out --marks <abs file> --provider <name> --until <YYYY-MM-DDTHH:MM:SSZ|unknown> --code <token> [--now-ms <n>]\n       harness provider back --marks <abs file> --provider <name> [--now-ms <n>]\n       harness provider pick --marks <abs file> --prefer <name> --other <name> [--now-ms <n>]\n       harness provider judge --records <abs file> --name <seat name> --cwd <abs dir> --transcript-root <abs dir> [--marks <abs file>] [--utc-offset <+HH:MM|-HH:MM>] [--now-ms <n>]\n";
const OUT: &str = "{\"v\":1,\"kind\":\"out\",\"ts_ms\":1794873600000,\"provider\":\"aa\",\"until\":\"2026-11-17T12:00:00Z\",\"code\":\"1308\"}\n";
const BACK: &str = "{\"v\":1,\"kind\":\"back\",\"ts_ms\":1794873600000,\"provider\":\"aa\"}\n";
const PICK_ARGS: &str = "pick|--marks|{m}|--prefer|aa|--other|bb|--now-ms|1794873600000";
/// 2026-11-17T11:00:00Z, the millisecond before 12:00:00Z, 12:00:00Z, 13:00:00Z, and NOW plus 90 days.
const ELEVEN_AM: &str = "1794913200000";
const NOON_LESS_1: &str = "1794916799999";
const NOON: &str = "1794916800000";
const ONE_PM: &str = "1794920400000";
const DAY_90: &str = "1802649600000";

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

/// Exit 2: one `harness: error:` line with a reason, then the four usage lines; stdout empty.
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

/// Exit code, stdout and stderr, whole.
fn whole(o: &Output) -> (Option<i32>, String, String) {
    (o.status.code(), String::from_utf8_lossy(&o.stdout).into(), String::from_utf8_lossy(&o.stderr).into())
}

/// The rows `out` and `back` write at NOW for made-up values, each with its line end.
fn out_row(p: &str, until: &str, code: &str) -> String {
    format!("{{\"v\":1,\"kind\":\"out\",\"ts_ms\":{NOW},\"provider\":\"{p}\",\"until\":\"{until}\",\"code\":\"{code}\"}}\n")
}
fn back_row(p: &str) -> String {
    format!("{{\"v\":1,\"kind\":\"back\",\"ts_ms\":{NOW},\"provider\":\"{p}\"}}\n")
}

/// Run `harness provider` with `spec`, its NOW replaced by the epoch millisecond `now`, over a marks file that holds `rows`.
fn pick(spec: &str, rows: impl AsRef<[u8]>, now: &str) -> Output {
    let d = Scratch::new();
    let m = d.at("marks.jsonl");
    fs::write(&m, rows).unwrap();
    run(&spec.replace(NOW, now), &m)
}

#[test]
fn pick_says_which_of_two_providers_is_not_out() {
    let d = Scratch::new();
    let m = d.at("marks.jsonl");
    // A missing file holds no marks and pick makes none; an empty file holds none either.
    ok(&run(PICK_ARGS, &m), "provider=aa basis=preferred");
    assert!(d.names().is_empty(), "{:?}", d.names());
    fs::write(&m, "").unwrap();
    ok(&run(PICK_ARGS, &m), "provider=aa basis=preferred");
    ok(&run(OUT_ARGS, &m), "provider=aa mark=out until=2026-11-17T12:00:00Z code=1308");
    ok(&run(PICK_ARGS, &m), "provider=bb basis=fallback out=aa until=2026-11-17T12:00:00Z code=1308");
    assert_eq!((fs::read(&m).unwrap(), d.names()), (OUT.as_bytes().to_vec(), vec!["marks.jsonl".to_string()]));
    ok(&run(BACK_ARGS, &m), "provider=aa mark=back");
    ok(&run(PICK_ARGS, &m), "provider=aa basis=preferred");
    // The rule over rows written here.
    let (noon, evening) = ("2026-11-17T12:00:00Z", "2026-11-17T18:00:00Z");
    let (a, s, u, back) = (out_row("aa", noon, "1308"), out_row("aa", noon, "s"), out_row("aa", "unknown", "u"), back_row("aa"));
    let (preferred, fallback) = ("provider=aa basis=preferred", "provider=bb basis=fallback out=aa until=");
    // The last millisecond out and the first one in; 90 days later the unknown end still holds, until a back row.
    // A short limit beside a long one, in both orders at 13:00; then back, then out again: only the new row counts.
    for (rows, now, want) in [
        (a.clone(), NOON_LESS_1, format!("{fallback}{noon} code=1308")),
        (a.clone(), NOON, preferred.into()),
        (u.clone(), DAY_90, format!("{fallback}unknown code=u")),
        (format!("{u}{back}"), DAY_90, preferred.into()),
        (format!("{u}{back}{u}{back}"), DAY_90, preferred.into()),
        (format!("{u}{s}"), ONE_PM, format!("{fallback}unknown code=u")),
        (format!("{s}{u}"), ONE_PM, format!("{fallback}unknown code=u")),
        (format!("{u}{s}{back}{s}"), ONE_PM, preferred.into()),
        (format!("{u}{s}{back}{u}"), ONE_PM, format!("{fallback}unknown code=u")),
    ] {
        ok(&pick(PICK_ARGS, rows, now), &want);
    }
    // Two marks with one end name the later row; the row that ends last is named whatever the order, an unknown one after each known one.
    for (first, second, named) in [(noon, noon, format!("{noon} code=two")), (evening, noon, format!("{evening} code=one")), (noon, evening, format!("{evening} code=two")), ("unknown", evening, "unknown code=one".into()), (evening, "unknown", "unknown code=two".into())] {
        let marks = format!("{}{}", out_row("aa", first, "one"), out_row("aa", second, "two"));
        ok(&pick(PICK_ARGS, &marks, ELEVEN_AM), &format!("{fallback}{named}"));
    }
    // Rows of another provider change nothing, a third one with a name of 16 bytes and a code with `z`, and the other provider out leaves the
    // preferred one in; a back row with the largest `ts_ms` is read and ends the rows of its provider before it.
    let (b, fallback) = (out_row("bb", "unknown", "7"), format!("{fallback}{noon} code=1308"));
    for rows in [format!("{}{a}{}", out_row("cc", "unknown", "8"), out_row("cc", noon, "9")), format!("{a}{}", back_row("cc")), format!("{b}{}{a}", back_row("bb")), format!("{}{a}{}", out_row("abcdefghijklmnop", "unknown", "z"), out_row("abcdefghijklmnop", noon, "0123456789-abcz")), format!("{a}{}", back_row("abcdefghijklmnop")), format!("{}{a}", back_row("aa").replace(NOW, "253401609599000"))] {
        ok(&pick(PICK_ARGS, rows, NOW), &fallback);
    }
    for rows in [format!("{b}{}", back_row("bb")), format!("{a}{}", back_row("aa")), b.clone(), format!("{a}{}", back_row("aa").replace(NOW, "253401609599000"))] {
        ok(&pick(PICK_ARGS, rows, NOW), preferred);
    }
    let (p, q) = ("aa until=2026-11-17T12:00:00Z code=1308", "bb until=unknown code=7");
    let both = |o: &Output, p: &str, q: &str| assert_eq!(whole(o), (Some(8), String::new(), format!("harness: provider pick: both are out: {p}, {q}\n")));
    both(&pick(PICK_ARGS, format!("{b}{a}"), NOW), p, q);
    both(&pick(&PICK_ARGS.replace("--prefer|aa|--other|bb", "--prefer|bb|--other|aa"), format!("{a}{b}"), NOW), q, p);
}

#[test]
fn pick_usage_refusals_exit_2_and_make_no_file() {
    let d = Scratch::new();
    let m = d.at("marks.jsonl");
    // The verb alone, a missing flag; a flag twice, an unknown flag, a stray word, a flag without its value, a flag of the other verbs.
    let mut cases: Vec<String> = vec!["pick".into()];
    cases.extend(["--marks|{m}|", "--prefer|aa|", "--other|bb|"].map(|f| PICK_ARGS.replace(f, "")));
    cases.extend(["--marks|{m}|", "--prefer|aa|", "--other|bb|", "--now-ms|1794873600000|", "--bogus|x", "stray", "--prefer", "--until|unknown", "--code|x", "--provider|aa"].map(|f| format!("{PICK_ARGS}|{f}")));
    // A relative marks file, the same name twice, a bad name, a clock that is refused.
    cases.extend([PICK_ARGS.replace("--marks|{m}|", "--marks|marks.jsonl|"), PICK_ARGS.replace("--other|bb|", "--other|aa|")]);
    for (a, b) in [("--prefer", "aa"), ("--other", "bb")] {
        cases.extend(["", "Aa", "a_b", "1a", "aa bb", "aé", "abcdefghijklmnopq"].map(|p| PICK_ARGS.replace(&format!("{a}|{b}|"), &format!("{a}|{p}|"))));
    }
    cases.extend(["", "-1", "+5", " 5", "1.5", "12x", "253401609599001", "99999999999999999999999"].map(|n| PICK_ARGS.replace(NOW, n)));
    for c in &cases {
        usage(&run(c, &m));
    }
    usage(&Command::new(BIN).arg("provider").stdin(Stdio::null()).output().unwrap());
    assert!(d.names().is_empty(), "a refused call made: {:?}", d.names());
}

/// Rows of `len` bytes in all with their line ends, none of `aa` or `bb` at the two lengths used: a back row is 45 bytes plus the digits
/// of its `ts_ms` and its name, a row with an unknown end 28 bytes more; each row here is 47 to 103 bytes.
fn rows_of_len(len: usize) -> Vec<u8> {
    let mut t = String::new();
    while t.len() < len {
        // What is left is taken by one row, or leaves 47 bytes or more for the rows to come.
        let l = if len - t.len() <= 103 { len - t.len() } else { (len - t.len() - 47).clamp(47, 103) };
        let (base, kind, tail) = if l <= 76 { (45, "back", "") } else { (73, "out", ",\"until\":\"unknown\",\"code\":\"1\"") };
        let d = (l - base - 1).min(15);
        t.push_str(&format!("{{\"v\":1,\"kind\":\"{kind}\",\"ts_ms\":{},\"provider\":\"{}\"{tail}}}\n", 10_u64.pow((d - 1) as u32), "a".repeat(l - base - d)));
    }
    assert_eq!(t.len(), len);
    t.into_bytes()
}

#[test]
fn pick_refuses_a_marks_file_it_cannot_read_and_reads_one_of_exactly_1048576_bytes() {
    let d = Scratch::new();
    let j = |n: &str| d.0.join(n);
    fs::create_dir(j("folder")).unwrap();
    fs::write(j("target"), "").unwrap();
    std::os::unix::fs::symlink("target", j("link")).unwrap();
    std::os::unix::fs::symlink("nowhere", j("broken")).unwrap();
    fs::write(j("closed"), "").unwrap();
    fs::set_permissions(j("closed"), fs::Permissions::from_mode(0o000)).unwrap();
    fs::write(j("readonly"), OUT.as_bytes()).unwrap();
    fs::set_permissions(j("readonly"), fs::Permissions::from_mode(0o444)).unwrap();
    assert!(Command::new("/usr/bin/mkfifo").arg(j("fifo")).status().unwrap().success());
    fs::write(j("torn"), format!("{}{{\"v\":1}}", back_row("aa"))).unwrap();
    fs::create_dir(j("locked")).unwrap();
    fs::write(j("locked/marks.jsonl"), "").unwrap();
    fs::set_permissions(j("locked"), fs::Permissions::from_mode(0o000)).unwrap();
    // Whole output of each: exit 3, no stdout and the one stderr line with its cause; `locked` is a folder of mode 000.
    for (name, why) in [("link", "the path is a link"), ("broken", "the path is a link"), ("broken/", "open: entity not found"), ("broken//", "open: entity not found"), ("broken/.", "open: entity not found"), ("folder", "not a regular file"), ("folder/", "not a regular file"), ("/dev/null", "not a regular file"), ("fifo", "not a regular file"), ("closed", "open: permission denied"), ("locked/marks.jsonl", "open: permission denied"), ("none/marks.jsonl", "open: entity not found"), ("torn", "the marks file ends in a torn line")] {
        assert_eq!(whole(&run(PICK_ARGS, &d.at(name))), (Some(3), String::new(), format!("harness: provider pick refused: marks file: {why}\n")), "{name}");
    }
    fs::set_permissions(j("locked"), fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(d.names(), ["broken", "closed", "fifo", "folder", "link", "locked", "readonly", "target", "torn"]);
    // A file of mode 0444 is read; exactly 1048576 bytes are read and one byte more is refused.
    ok(&run(PICK_ARGS, &d.at("readonly")), "provider=bb basis=fallback out=aa until=2026-11-17T12:00:00Z code=1308");
    for (len, want) in [(1_048_576, (Some(0), "provider=aa basis=preferred\n".to_string(), String::new())), (1_048_577, (Some(3), String::new(), "harness: provider pick refused: marks file: the marks file is over 1048576 bytes\n".to_string()))] {
        fs::write(d.at("big"), rows_of_len(len)).unwrap();
        assert_eq!(whole(&run(PICK_ARGS, &d.at("big"))), want);
    }
}

#[test]
fn a_line_that_is_not_what_out_or_back_writes_is_refused_with_its_number() {
    let (a, b) = (OUT.trim_end(), BACK.trim_end());
    let back_as_out = format!("{},\"until\":\"2026-11-17T12:00:00Z\",\"code\":\"1308\"}}", b.trim_end_matches('}'));
    let lines: Vec<String> = [
        ("1308\"}", "1308\",\"x\":1}"), ("\"provider\":\"aa\",", "\"provider\":\"aa\",\"provider\":\"aa\","),
        (",\"code\":\"1308\"", ""), ("\"v\":1", "\"v\":2"),
        ("\"kind\":\"out\"", "\"kind\":\"launch\""), ("\"ts_ms\":1794873600000", "\"ts_ms\":\"1794873600000\""),
        ("\"ts_ms\":1794873600000", "\"ts_ms\":253401609599001"), ("\"provider\":\"aa\"", "\"provider\":\"Aa\""),
        ("\"provider\":\"aa\"", "\"provider\":\"\""), ("\"code\":\"1308\"", "\"code\":\"-x\""),
        ("\"code\":\"1308\"", "\"code\":\"A\""), ("2026-11-17T12:00:00Z", "2026-11-17T12:60:00Z"),
        ("2026-11-17T12:00:00Z", "unknown "), ("2026-11-17T12:00:00Z", "2026-11-17T00:00:00Z"),
        ("2026-11-17T12:00:00Z", "2026-11-16T23:59:59Z"), ("2026-11-17T12:00:00Z", "2026-11-25T00:00:01Z"),
        ("\"ts_ms\":1794873600000", "\"ts_ms\":01794873600000"), ("\"ts_ms\":1794873600000", "\"ts_ms\":+1794873600000"),
    ].iter().map(|(f, t)| a.replace(f, t)).collect();
    // A blank, null, a CR at the end, a byte order mark, UTF-16, the byte `v` made not UTF-8 or a NUL; a back row with the fields of out or a bad `ts_ms`.
    let mut bad: Vec<Vec<u8>> = vec![b" ".to_vec(), b"null".to_vec(), format!("{a}\r").into_bytes(), ["\u{feff}".as_bytes(), a.as_bytes()].concat()];
    bad.push(a.encode_utf16().flat_map(|u| u.to_le_bytes()).collect());
    bad.extend([0xff, 0].map(|c| [&b"{\""[..], &[c], &a.as_bytes()[3..]].concat()));
    bad.extend(lines.into_iter().chain([back_as_out, b.replace("\"ts_ms\":1794873600000", "\"ts_ms\":\"1794873600000\""), b.replace("\"ts_ms\":1794873600000", "\"ts_ms\":253401609599001")]).map(String::into_bytes));
    let refused = "harness: provider pick refused: marks file: ";
    for l in bad {
        let (l, a, b, n) = (l.as_slice(), a.as_bytes(), b.as_bytes(), b"\n");
        // Line 2 of 3, then line 1 and line 3.
        for (rows, why) in [([a, n, l, n, b, n].concat(), "line 2"), ([l, n, a, n, b, n].concat(), "line 1"), ([a, n, b, n, l, n].concat(), "line 3")] {
            assert_eq!(whole(&pick(PICK_ARGS, rows, NOW)), (Some(3), String::new(), format!("{refused}{why} is not a marks row\n")), "{:?}", String::from_utf8_lossy(l));
        }
        assert_eq!(whole(&pick(PICK_ARGS, [a, n, l].concat(), NOW)), (Some(3), String::new(), format!("{refused}the marks file ends in a torn line\n")), "{:?}", String::from_utf8_lossy(l));
    }
    // An empty line is line 2 of 3; it cannot be a last line with no line end.
    assert_eq!(whole(&pick(PICK_ARGS, format!("{a}\n\n{b}\n"), NOW)), (Some(3), String::new(), format!("{refused}line 2 is not a marks row\n")));
}

#[test]
fn pick_waits_for_the_lock_and_reads_the_row_written_before_it_is_let_go() {
    let d = Scratch::new();
    // The exclusive lock of a writer, then a shared lock: the file is read under the exclusive lock, so for 500 ms pick does not end in either case.
    for shared in [false, true] {
        let m = d.at(if shared { "shared" } else { "exclusive" });
        let mut held = File::options().write(true).create_new(true).open(&m).unwrap();
        (if shared { held.lock_shared() } else { held.lock() }).unwrap();
        let mut p = Command::new(BIN).args(["provider", "pick", "--marks", &m, "--prefer", "aa", "--other", "bb", "--now-ms", NOW]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        for _ in 0..25 {
            assert!(p.try_wait().unwrap().is_none(), "pick ended while the lock was held");
            std::thread::sleep(Duration::from_millis(20));
        }
        held.write_all(OUT.as_bytes()).unwrap();
        held.unlock().unwrap();
        ok(&p.wait_with_output().unwrap(), "provider=bb basis=fallback out=aa until=2026-11-17T12:00:00Z code=1308");
        assert_eq!(fs::read_to_string(&m).unwrap(), OUT);
    }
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

const JUDGE_ARGS: &str = "judge|--records|{r}|--name|seat|--cwd|{c}|--transcript-root|{t}|--now-ms|1794873600000";
/// Two session ids: `bound` binds its launch to SID; SID_OLD is that of another launch.
const SID: &str = "019f3c2a-7b1d-7c3e-8a90-123456789012";
const SID_OLD: &str = "019f3c2a-7b1d-7c3e-8a90-123456789013";
const NOT_A_LIMIT: &str = "harness: provider judge: reason=not-a-limit\n";
/// The start of a transcript line that is an error row of status 429 `rate_limit`, and of one that is no error row; the text follows.
const ERR: &str = "{\"type\":\"assistant\",\"isApiErrorMessage\":true,\"apiErrorStatus\":429,\"error\":\"rate_limit\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"";
const PLAIN: &str = "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"";
/// Made-up z.ai texts: the 5 hour window and the weekly limit, each naming a reset read at +08:00.
const ZAI_5H: &str = "[1308] Usage limit reached for 5 hour window, try after 2026-11-17 12:00:00";
const ZAI_WEEKLY: &str = "[1310] Weekly/Monthly Limit Exhausted, resume after 2026-11-23 12:00:00";

/// One transcript line: `head`, the text `t` and the close of the row.
fn text(head: &str, t: &str) -> String {
    format!("{head}{t}\"}}]}}}}\n")
}

/// A `launch` row of `seat` for the run `run` at the epoch millisecond `ts`, with a provider when `p` is `Some`.
fn launch(ts: &str, run: &str, p: Option<&str>) -> String {
    format!("{{\"v\":1,\"kind\":\"launch\",\"ts_ms\":{ts},\"run_id\":\"{run}\",\"name\":\"seat\",\"role\":\"exec\",\"brief_sha256\":\"{}\",\"owner\":\"orchestration\"{}}}\n", "a".repeat(64), p.map_or(String::new(), |p| format!(",\"provider\":\"{p}\"")))
}

/// The `launch_ids` row that binds `run` to the session `sid` at `ts`.
fn ids(ts: &str, run: &str, sid: &str) -> String {
    format!("{{\"v\":1,\"kind\":\"launch_ids\",\"ts_ms\":{ts},\"run_id\":\"{run}\",\"session_id\":\"{sid}\",\"short_id\":\"abc123\"}}\n")
}

/// A bound launch of `seat` with the provider `p` (none when `None`): its row and its ids row at NOW.
fn bound(p: Option<&str>) -> String {
    format!("{}{}", launch(NOW, "r1", p), ids(NOW, "r1", SID))
}

/// A seat for judge: the scratch, and the folder of the transcripts: under the transcript root, the real path of the link `cwd` (it points at the
/// folder `wé.1_a`) with each character that is not an ASCII letter or digit as `-`.
struct Seat(Scratch, PathBuf);

impl Seat {
    fn new(records: &str) -> Seat {
        let d = Scratch::new();
        fs::create_dir(d.0.join("wé.1_a")).unwrap();
        std::os::unix::fs::symlink("wé.1_a", d.0.join("cwd")).unwrap();
        fs::write(d.at("records"), records).unwrap();
        let flat: String = fs::canonicalize(d.0.join("wé.1_a")).unwrap().to_str().unwrap().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        assert!(flat.ends_with("-w--1-a"), "{flat}");
        fs::create_dir_all(d.0.join("root").join(&flat)).unwrap();
        let dir = d.0.join("root").join(flat);
        Seat(d, dir)
    }
    /// The names in the scratch and in the folder of the transcript.
    fn around(&self) -> [Vec<String>; 2] {
        let mut dir: Vec<String> = fs::read_dir(&self.1).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
        dir.sort();
        [self.0.names(), dir]
    }
    /// Run `harness provider judge` with the words of `spec`, `{r}`, `{c}` and `{t}` replaced.
    fn run(&self, spec: &str) -> Output {
        let words: Vec<String> = spec.replace("{r}", &self.0.at("records")).replace("{c}", &self.0.at("cwd")).replace("{t}", &self.0.at("root")).split('|').map(str::to_string).collect();
        Command::new(BIN).arg("provider").args(words).stdin(Stdio::null()).output().unwrap()
    }
}

/// Exit code, stdout and stderr whole.
fn said(o: &Output, code: i32, out: &str, err: &str) {
    assert_eq!(whole(o), (Some(code), out.into(), err.into()), "{}", show(o));
}
fn limit(p: &str, c: &str, until: &str) -> String {
    format!("judge=limit provider={p} code={c} until={until}\n")
}
fn hold(reason: &str) -> String {
    format!("judge=hold reason={reason}\n")
}
fn no(why: &str) -> String {
    format!("harness: provider judge refused: {why}\n")
}

#[test]
fn judge_names_the_limit_of_the_launch_by_the_text_of_its_transcript() {
    let (claude, zai, aa, none) = (bound(Some("claude")), bound(Some("zai")), bound(Some("aa")), bound(None));
    let weekly = "You've hit your weekly limit · resets 3am (UTC)";
    let busy = text(ERR, "The server is busy, try later");
    let other = "{\"type\":\"assistant\",\"isApiErrorMessage\":true,\"apiErrorStatus\":500,\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"The server is overloaded\"}]}}\n".to_string();
    // Each made-up text with its exact line; the reset of a Claude text needs --utc-offset, without it the reset is unknown.
    for (records, lines, offset, code, want) in [
        (zai.clone(), text(ERR, ZAI_5H), "", 0, limit("zai", "1308", "2026-11-17T04:00:00Z")),
        (zai.clone(), text(ERR, ZAI_WEEKLY), "", 0, limit("zai", "1310", "2026-11-23T04:00:00Z")),
        (zai.clone(), text(ERR, "[1113] The balance is empty"), "", 0, limit("zai", "1113", "unknown")),
        (claude.clone(), text(ERR, weekly), "+00:00", 0, limit("claude", "weekly", "2026-11-17T03:00:00Z")),
        (claude.clone(), text(ERR, weekly), "", 0, limit("claude", "weekly", "unknown")),
        (claude.clone(), text(ERR, "You've hit your session limit · resets 5am (America/New_York)"), "", 0, limit("claude", "session", "unknown")),
        (claude.clone(), text(ERR, "You've hit your session limit · resets 5am (America/New_York)"), "-05:00", 0, limit("claude", "session", "2026-11-17T10:00:00Z")),
        (claude.clone(), text(ERR, "You've hit your Opus limit · resets 7pm (America/New_York)"), "-05:00", 0, limit("claude", "model", "2026-11-18T00:00:00Z")),
        (claude.clone(), text(ERR, "You've hit your Fable 5 limit · resets 7pm (UTC)"), "+00:00", 9, hold("fable")),
        (claude.clone(), busy.clone(), "", 9, hold("unknown-text text=The server is busy, try later")),
        // A z.ai text on a claude seat.
        (claude.clone(), text(ERR, ZAI_5H), "", 9, hold(&format!("unknown-text text={ZAI_5H}"))),
        // An unknown text of over 80 characters with a line end inside: the first 80 characters, the line end as one space.
        (claude.clone(), text(ERR, "Server is busy, please try again later.\\nYour request could not be completed at this time, please wait a minute and then try again."), "", 9, hold("unknown-text text=Server is busy, please try again later. Your request could not be completed at t")),
        // A provider other than claude or zai, or none: no-provider for a limit text, an unknown text and a Fable text.
        (aa.clone(), text(ERR, ZAI_5H), "", 9, hold("no-provider")),
        (aa.clone(), busy, "", 9, hold("no-provider")),
        (aa.clone(), text(ERR, "You've hit your Fable 5 limit · resets 7pm (UTC)"), "+00:00", 9, hold("no-provider")),
        (none.clone(), text(ERR, ZAI_5H), "", 9, hold("no-provider")),
        // No error row, a recovered seat and another error: exit 6, not no-provider.
        (claude.clone(), text(PLAIN, "go on"), "", 6, String::new()),
        (aa.clone(), text(PLAIN, "go on"), "", 6, String::new()),
        (none, text(PLAIN, "go on"), "", 6, String::new()),
        (aa.clone(), format!("{}{}", text(ERR, weekly), text(PLAIN, "done")), "", 6, String::new()),
        (claude, other.clone(), "", 6, String::new()),
        (aa, other, "", 6, String::new()),
    ] {
        let s = Seat::new(&records);
        fs::write(s.1.join(format!("{SID}.jsonl")), lines).unwrap();
        let spec = if offset.is_empty() { JUDGE_ARGS.to_string() } else { format!("{JUDGE_ARGS}|--utc-offset|{offset}") };
        // Without --marks no name is added in the two folders; with it exit 0 adds the marks file with its row, and nothing else is added.
        let f: Vec<&str> = want.split_whitespace().map(|w| w.split_once('=').unwrap_or(("", w)).1).collect();
        let err = if code == 6 { NOT_A_LIMIT } else { "" };
        judged(&s, &spec, "", (code, &want, err), (code, &want, err), (code == 0).then(|| out_row(f[1], f[3], f[2])).as_deref());
    }
}

#[test]
fn judge_takes_the_newest_launch_of_the_name_and_refuses_one_that_is_not_bound() {
    let spec = format!("{JUDGE_ARGS}|--utc-offset|+00:00");
    let new = bound(Some("claude"));
    let (later, old) = (launch("1794875000000", "r2", Some("claude")), format!("{}{}", launch("1794873000000", "r0", Some("claude")), ids("1794873000000", "r0", SID_OLD)));
    let (limit_t, plain_t) = (text(ERR, "You've hit your weekly limit · resets 3am (UTC)"), text(PLAIN, "go on"));
    let (old_file, new_file) = (format!("{SID_OLD}.jsonl"), format!("{SID}.jsonl"));
    let won = (0, limit("claude", "weekly", "2026-11-17T03:00:00Z"), String::new());
    let lost = (6, String::new(), NOT_A_LIMIT.to_string());
    let tie = format!("{}{}{}{}", launch(NOW, "r1", Some("claude")), ids(NOW, "r1", SID_OLD), launch(NOW, "r2", Some("claude")), ids(NOW, "r2", SID));
    // An older launch of the name with another session, before the newest in the file and after it; two launches with one ts_ms, the later row
    // bound to SID; a later launch of another name.
    for (records, old_lines, new_lines, want) in [
        (format!("{old}{new}"), &limit_t, &plain_t, lost.clone()),
        (format!("{old}{new}"), &plain_t, &limit_t, won.clone()),
        (format!("{new}{old}"), &limit_t, &plain_t, lost.clone()),
        (format!("{new}{old}"), &plain_t, &limit_t, won.clone()),
        (tie.clone(), &plain_t, &limit_t, won.clone()),
        (tie, &limit_t, &plain_t, lost.clone()),
        // A later launch of a longer name that starts with the name asked for, and of a shorter one it starts with.
        (format!("{new}{}{}", later.replace("\"name\":\"seat\"", "\"name\":\"seat0\""), ids("1794875000000", "r2", SID_OLD)), &plain_t, &limit_t, won.clone()),
        (format!("{new}{}{}", later.replace("\"name\":\"seat\"", "\"name\":\"sea\""), ids("1794875000000", "r2", SID_OLD)), &plain_t, &limit_t, won.clone()),
        (format!("{new}{}{}", later.replace("\"name\":\"seat\"", "\"name\":\"other\""), ids("1794875000000", "r2", SID_OLD)), &plain_t, &limit_t, won),
    ] {
        let s = Seat::new(&records);
        fs::write(s.1.join(&old_file), old_lines).unwrap();
        fs::write(s.1.join(&new_file), new_lines).unwrap();
        said(&s.run(&spec), want.0, &want.1, &want.2);
    }
    // A newest launch with no ids after a bound one, one with a failure row after its ids, a refusal row after a bound one; then a name with no row.
    let failed = format!("{{\"v\":1,\"kind\":\"launch_failed\",\"ts_ms\":{NOW},\"run_id\":\"r2\",\"stage\":\"map\",\"reason\":\"x\"}}\n");
    let refusal = format!("{{\"v\":1,\"kind\":\"launch_refused\",\"ts_ms\":1794875000000,\"run_id\":\"r2\",\"name\":\"seat\",\"role\":\"exec\",\"brief_sha256\":\"{}\",\"matched_entry\":\"x\"}}\n", "a".repeat(64));
    for (records, why) in [
        (format!("{new}{later}"), "the newest launch of the name is pending, not bound"),
        (format!("{new}{later}{}{failed}", ids("1794875000000", "r2", SID_OLD)), "the newest launch of the name is failed, not bound"),
        (format!("{new}{refusal}"), "the newest launch of the name is refused, not bound"),
        (String::new(), "no launch row of the name"),
    ] {
        let s = Seat::new(&records);
        fs::write(s.1.join(&new_file), &limit_t).unwrap();
        said(&s.run(&spec), 3, "", &no(&format!("records file: {why}")));
    }
    let s = Seat::new(&format!("{new}{}{}", later.replace("\"name\":\"seat\"", "\"name\":\"other\""), ids("1794875000000", "r2", SID_OLD)));
    fs::write(s.1.join(&new_file), &limit_t).unwrap();
    said(&s.run(&spec.replace("--name|seat|", "--name|nobody|")), 3, "", &no("records file: no launch row of the name"));
}

#[test]
fn judge_refuses_a_records_file_a_cwd_or_a_transcript_it_cannot_read() {
    let s = Seat::new(&bound(Some("claude")));
    let (j, t) = (|n: &str| s.0.0.join(n), s.1.join(format!("{SID}.jsonl")));
    let spec = format!("{JUDGE_ARGS}|--utc-offset|+00:00");
    fs::write(&t, text(ERR, "You've hit your weekly limit · resets 3am (UTC)")).unwrap();
    fs::create_dir(j("folder")).unwrap();
    std::os::unix::fs::symlink("records", j("link")).unwrap();
    assert!(Command::new("/usr/bin/mkfifo").arg(j("fifo")).status().unwrap().success());
    fs::write(j("bad"), "{\"v\":2}\n").unwrap();
    fs::write(j("torn"), "{\"v\":2}").unwrap();
    fs::write(j("file"), "").unwrap();
    let before = s.0.names();
    // The records file: missing, a link, a folder, a fifo (the call ends), a line and a tail the reader refuses.
    for (name, why) in [("none", "open: entity not found"), ("link", "the path is a link"), ("folder", "not a regular file"), ("fifo", "not a regular file"), ("bad", "line 1: `v` is not 1"), ("torn", "line 1: torn tail (no final newline)")] {
        said(&s.run(&spec.replace("{r}", &s.0.at(name))), 3, "", &no(&format!("records file: {why}")));
    }
    // --cwd missing or a file.
    for (name, why) in [("none", "--cwd is missing or cannot be read: entity not found"), ("file", "--cwd is a file, not a folder")] {
        said(&s.run(&spec.replace("{c}", &s.0.at(name))), 3, "", &no(why));
    }
    // The transcript: missing, a link to a readable transcript, a folder, a fifo, one that cannot be opened, empty, a line limit-check
    // refuses; for a claude seat and for a seat of another provider.
    type Fix = fn(&PathBuf);
    // Takes the good transcript away, then runs `make` on its path.
    fn swap(t: &PathBuf, make: Fix) {
        fs::remove_file(t).unwrap();
        make(t);
    }
    let fixes: [(Fix, &str); 9] = [
        (|t| swap(t, |_| ()), "open: entity not found"),
        (|t| swap(t, |t| { fs::write(t.with_extension("target"), text(ERR, ZAI_5H)).unwrap(); std::os::unix::fs::symlink(t.with_extension("target"), t).unwrap(); }), "the path is a link"),
        (|t| swap(t, |t| fs::create_dir(t).unwrap()), "not a regular file"),
        (|t| swap(t, |t| assert!(Command::new("/usr/bin/mkfifo").arg(t).status().unwrap().success())), "not a regular file"),
        (|t| swap(t, |t| { fs::write(t, text(ERR, ZAI_5H)).unwrap(); fs::set_permissions(t, fs::Permissions::from_mode(0o000)).unwrap(); }), "open: permission denied"),
        (|t| fs::write(t, "").unwrap(), "the transcript is empty"),
        (|t| fs::write(t, "not json\n").unwrap(), "line 1 is not valid JSON"),
        (|t| fs::write(t, [0xff, b'\n']).unwrap(), "line 1 is not valid UTF-8"),
        (|t| fs::write(t, "[]\n").unwrap(), "line 1 is not a JSON object"),
    ];
    for (fix, why) in fixes {
        for p in ["claude", "aa"] {
            let s = Seat::new(&bound(Some(p)));
            let t = s.1.join(format!("{SID}.jsonl"));
            fs::write(&t, text(ERR, ZAI_5H)).unwrap();
            fix(&t);
            said(&s.run(&spec), 3, "", &no(&format!("transcript: {why}")));
        }
    }
    // The order of the refusals: the records file before --cwd, --cwd before the transcript (this seat has none).
    let g = Seat::new(&bound(Some("claude")));
    said(&g.run(&spec.replace("{r}", &g.0.at("none")).replace("{c}", &g.0.at("none"))), 3, "", &no("records file: open: entity not found"));
    said(&g.run(&spec.replace("{c}", &g.0.at("none"))), 3, "", &no("--cwd is missing or cannot be read: entity not found"));
    said(&g.run(&spec), 3, "", &no("transcript: open: entity not found"));
    assert_eq!(s.0.names(), before);
}

#[test]
fn judge_usage_refusals_exit_2_and_write_nothing() {
    let s = Seat::new(&bound(Some("claude")));
    fs::write(s.1.join(format!("{SID}.jsonl")), text(ERR, ZAI_5H)).unwrap();
    let before = s.0.names();
    // Each needed flag missing; a flag given twice, an unknown flag, a stray word, a flag without its value, a flag of the other verbs.
    let with = |tail: &str| format!("{JUDGE_ARGS}|{tail}");
    let mut cases: Vec<(String, &str)> = vec![
        ("judge".into(), "--records is required"),
        (JUDGE_ARGS.replace("judge", ""), "the verb is out, back, pick or judge, not \"\""),
        (JUDGE_ARGS.replace("--records|{r}|", ""), "--records is required"),
        (JUDGE_ARGS.replace("--name|seat|", ""), "--name is required"),
        (JUDGE_ARGS.replace("--cwd|{c}|", ""), "--cwd is required"),
        (JUDGE_ARGS.replace("--transcript-root|{t}|", ""), "--transcript-root is required"),
        (with("--records|{r}"), "--records was given twice"),
        (with("--name|seat"), "--name was given twice"),
        (with("--cwd|{c}"), "--cwd was given twice"),
        (with("--transcript-root|{t}"), "--transcript-root was given twice"),
        (with("--now-ms|1794873600000"), "--now-ms was given twice"),
        (with("--utc-offset|+00:00|--utc-offset|+00:00"), "--utc-offset was given twice"),
        (with("--bogus|x"), "unknown option \"--bogus\""),
        (with("stray"), "unknown option \"stray\""),
        (with("--records"), "--records is missing its value"),
        (with("--name"), "--name is missing its value"),
        (with("--marks|records"), "--marks must be an absolute path"), (with("--marks|"), "--marks must be an absolute path"),
        (with("--marks|{r}|--marks|{r}"), "--marks was given twice"),
        (with("--provider|aa"), "unknown option \"--provider\""),
    ];
    // A relative or empty records file, cwd or transcript root; a bad offset; a clock that is refused.
    for (k, why) in [("{r}", "--records must be an absolute path"), ("{c}", "--cwd must be an absolute path"), ("{t}", "--transcript-root must be an absolute path")] {
        cases.extend(["rel", ""].map(|v| (JUDGE_ARGS.replace(k, v), why)));
    }
    cases.extend(["", "5", "+15:00", "+05:60", "05:00", "+5:00", "+05:0", "-15:00", "+05:00 "].map(|o| (with(&format!("--utc-offset|{o}")), "--utc-offset must be +HH:MM or -HH:MM, HH 00 to 14 and MM 00 to 59")));
    cases.extend([("", "--now-ms must be digits"), ("-1", "--now-ms must be digits"), ("+5", "--now-ms must be digits"), (" 5", "--now-ms must be digits"), ("1.5", "--now-ms must be digits"), ("12x", "--now-ms must be digits"), ("253401609599001", "--now-ms must be at most 253401609599000"), ("99999999999999999999999", "--now-ms must be at most 253401609599000")].map(|(n, why)| (JUDGE_ARGS.replace(NOW, n), why)));
    for (c, why) in &cases {
        said(&s.run(c), 2, "", &format!("harness: error: {why}\n{USAGE}"));
    }
    assert_eq!(s.0.names(), before);
}

/// 2026-11-16T23:00:00Z, an hour before NOW, in epoch milliseconds, the time of a transcript whose seat stopped then; and NOW in epoch milliseconds.
const STOP: u64 = 1_794_870_000_000;
const NOW_MS: u64 = 1_794_873_600_000;

/// The transcript of SID with `lines` and the time `ms` after 1970.
fn timed(s: &Seat, lines: &str, ms: u64) {
    let t = s.1.join(format!("{SID}.jsonl"));
    fs::write(&t, lines).unwrap();
    File::options().write(true).open(&t).unwrap().set_modified(UNIX_EPOCH + Duration::from_millis(ms)).unwrap();
}

/// Judge the seat with the words of `spec`, then again with `--marks` over a marks file that holds `rows` (missing when that is empty):
/// whole outputs `want` and `with`; the file is then `after` and the two folders hold their names, plus `marks.jsonl` when it exists.
fn judged(s: &Seat, spec: &str, rows: &str, want: (i32, &str, &str), with: (i32, &str, &str), after: Option<&str>) {
    let marks = s.0.at("marks.jsonl");
    if !rows.is_empty() {
        fs::write(&marks, rows).unwrap();
    }
    let before = s.around();
    said(&s.run(spec), want.0, want.1, want.2);
    assert_eq!(s.around(), before, "judge wrote something");
    said(&s.run(&format!("{spec}|--marks|{marks}")), with.0, with.1, with.2);
    let mut top = before[0].clone();
    if rows.is_empty() && after.is_some() {
        top.push("marks.jsonl".into());
        top.sort();
    }
    assert_eq!((fs::read_to_string(&marks).ok(), s.around()), (after.map(str::to_string), [top, before[1].clone()]), "judge wrote something");
}

#[test]
fn judge_reads_the_reset_as_of_the_time_the_transcript_was_last_written() {
    let (zai, claude) = (bound(Some("zai")), bound(Some("claude")));
    let z = |when: &str| text(ERR, &format!("[1310] Weekly/Monthly Limit Exhausted, resume after {when}"));
    let spec = format!("{JUDGE_ARGS}|--utc-offset|+00:00");
    // A seat stopped at STOP. A z.ai reset between the stop and now, 1 second before the stop and 1 second less than 8 days before it is
    // known, so it has passed; exactly 8 days before it, and 1 second more than 8 days after it, is unknown; exactly 8 days after it is known.
    // A Claude clock time between the stop and now is read on the day of the stop, a date before the stop in the next year, and a Fable text with a
    // passed reset is fable. The stop is the earlier of the last write and now: a reset 1 second after now is a limit and one equal to now
    // has passed, for a write an hour before now, now and 5 seconds after now. With the last, a reset 1 second more than 8 days after now is unknown.
    for (records, lines, written, out, row) in [
        (zai.clone(), z("2026-11-17 07:30:00"), STOP, hold("reset-passed"), None),
        (zai.clone(), z("2026-11-17 06:59:59"), STOP, hold("reset-passed"), None),
        (zai.clone(), z("2026-11-09 07:00:01"), STOP, hold("reset-passed"), None),
        (zai.clone(), z("2026-11-09 07:00:00"), STOP, limit("zai", "1310", "unknown"), Some(out_row("zai", "unknown", "1310"))),
        (zai.clone(), z("2026-11-25 07:00:00"), STOP, limit("zai", "1310", "2026-11-24T23:00:00Z"), Some(out_row("zai", "2026-11-24T23:00:00Z", "1310"))),
        (zai.clone(), z("2026-11-25 07:00:01"), STOP, limit("zai", "1310", "unknown"), Some(out_row("zai", "unknown", "1310"))),
        (claude.clone(), text(ERR, "You've hit your weekly limit · resets 11:30pm (UTC)"), STOP, hold("reset-passed"), None),
        (claude.clone(), text(ERR, "You've hit your weekly limit · resets Nov 16 at 10pm (UTC)"), STOP, limit("claude", "weekly", "unknown"), Some(out_row("claude", "unknown", "weekly"))),
        (claude, text(ERR, "You've hit your Fable 5 limit · resets 11:30pm (UTC)"), STOP, hold("fable"), None),
        (zai.clone(), z("2026-11-17 08:00:01"), STOP, limit("zai", "1310", "2026-11-17T00:00:01Z"), Some(out_row("zai", "2026-11-17T00:00:01Z", "1310"))),
        (zai.clone(), z("2026-11-17 08:00:01"), NOW_MS, limit("zai", "1310", "2026-11-17T00:00:01Z"), Some(out_row("zai", "2026-11-17T00:00:01Z", "1310"))),
        (zai.clone(), z("2026-11-17 08:00:01"), NOW_MS + 5000, limit("zai", "1310", "2026-11-17T00:00:01Z"), Some(out_row("zai", "2026-11-17T00:00:01Z", "1310"))),
        (zai.clone(), z("2026-11-17 08:00:00"), STOP, hold("reset-passed"), None),
        (zai.clone(), z("2026-11-17 08:00:00"), NOW_MS, hold("reset-passed"), None),
        (zai.clone(), z("2026-11-17 08:00:00"), NOW_MS + 5000, hold("reset-passed"), None),
        (zai, z("2026-11-25 08:00:01"), NOW_MS + 5000, limit("zai", "1310", "unknown"), Some(out_row("zai", "unknown", "1310"))),
    ] {
        let s = Seat::new(&records);
        timed(&s, &lines, written);
        let code = if row.is_some() { 0 } else { 9 };
        judged(&s, &spec, "", (code, &out, ""), (code, &out, ""), row.as_deref());
    }
    // session limit-check reads the text as of its clock: a reset equal to the clock is printed as unknown, where judge holds reset-passed.
    let s = Seat::new(&bound(Some("zai")));
    timed(&s, &z("2026-11-17 08:00:00"), STOP);
    said(&Command::new(BIN).args(["session", "limit-check", "--transcript"]).arg(s.1.join(format!("{SID}.jsonl"))).args(["--provider", "zai", "--now-ms", NOW]).stdin(Stdio::null()).output().unwrap(), 0, "class=limit provider=zai scope=provider code=1310 resets=unknown text=[1310] Weekly/Monthly Limit Exhausted, resume after 2026-11-17 08:00:00\n", "");
}

#[test]
fn judge_with_marks_marks_the_provider_out_unless_the_seat_is_stale() {
    let at = |p: &str, ms: u64| back_row(p).replace(NOW, &ms.to_string());
    let own = out_row("zai", "2026-11-18T00:00:00Z", "1310");
    // A back row of the provider with its ts_ms at or after the stop, wherever it stands in the file, makes the seat stale, over a limit whose
    // reset is known and over one whose reset is unknown. 1 ms before the stop, another provider after it, or only an out row: the provider is marked out.
    for (lines, line, row) in [(text(ERR, ZAI_5H), limit("zai", "1308", "2026-11-17T04:00:00Z"), out_row("zai", "2026-11-17T04:00:00Z", "1308")), (text(ERR, "[1113] The balance is empty"), limit("zai", "1113", "unknown"), out_row("zai", "unknown", "1113"))] {
        for (rows, stale) in [
            (at("zai", STOP - 1), false),
            (at("zai", STOP), true),
            (at("zai", STOP + 1), true),
            (at("claude", STOP + 1), false),
            (own.clone(), false),
            (format!("{}{own}", at("zai", STOP)), true),
            (format!("{own}{}", at("zai", STOP)), true),
            (format!("{}{}", at("zai", STOP), at("zai", STOP - 1)), true),
        ] {
            let s = Seat::new(&bound(Some("zai")));
            timed(&s, &lines, STOP);
            let (with, after) = if stale { (hold("stale"), rows.clone()) } else { (line.clone(), format!("{rows}{row}")) };
            judged(&s, JUDGE_ARGS, &rows, (0, &line, ""), (if stale { 9 } else { 0 }, &with, ""), Some(&after));
        }
    }
    // A passed reset with a back row at the stop: reset-passed.
    let s = Seat::new(&bound(Some("zai")));
    timed(&s, &text(ERR, "[1310] Weekly/Monthly Limit Exhausted, resume after 2026-11-17 07:30:00"), STOP);
    let (rows, passed) = (at("zai", STOP), hold("reset-passed"));
    judged(&s, JUDGE_ARGS, &rows, (9, &passed, ""), (9, &passed, ""), Some(&rows));
}

#[test]
fn judge_with_marks_refuses_a_marks_file_it_cannot_read_or_write_and_a_time_before_1970() {
    let with = |s: &Seat, name: &str| format!("{JUDGE_ARGS}|--marks|{}", s.0.at(name));
    // A damaged line and a torn tail, where the answer without --marks is a limit, exit 6 or no-provider.
    for (records, lines, code, out, err) in [
        (bound(Some("zai")), text(ERR, ZAI_5H), 0, limit("zai", "1308", "2026-11-17T04:00:00Z"), ""),
        (bound(Some("zai")), text(PLAIN, "go on"), 6, String::new(), NOT_A_LIMIT),
        (bound(Some("aa")), text(ERR, ZAI_5H), 9, hold("no-provider"), ""),
    ] {
        let s = Seat::new(&records);
        timed(&s, &lines, STOP);
        for (rows, why) in [("{\"v\":9}\n", "line 1 is not a marks row"), ("{\"v\":9}", "the marks file ends in a torn line")] {
            judged(&s, JUDGE_ARGS, rows, (code, &out, err), (3, "", &no(&format!("marks file: {why}"))), Some(rows));
        }
    }
    // A link, a folder and a missing folder: the causes `pick` gives.
    let s = Seat::new(&bound(Some("zai")));
    timed(&s, &text(ERR, ZAI_5H), STOP);
    fs::write(s.0.0.join("target"), "").unwrap();
    std::os::unix::fs::symlink("target", s.0.0.join("link")).unwrap();
    fs::create_dir(s.0.0.join("folder")).unwrap();
    for (name, why) in [("link", "the path is a link"), ("folder", "not a regular file"), ("none/marks.jsonl", "open: entity not found")] {
        let before = s.around();
        said(&s.run(&with(&s, name)), 3, "", &no(&format!("marks file: {why}")));
        assert_eq!(s.around(), before, "judge wrote something");
    }
    // A file that can be read and not written, empty or with an out row: nothing on stdout and no row is written.
    let m = s.0.at("marks.jsonl");
    for rows in ["", out_row("zai", "2026-11-18T00:00:00Z", "1310").as_str()] {
        fs::write(&m, rows).unwrap();
        fs::set_permissions(&m, fs::Permissions::from_mode(0o444)).unwrap();
        said(&s.run(&with(&s, "marks.jsonl")), 3, "", &no("marks file: open: permission denied"));
        assert_eq!(fs::read_to_string(&m).unwrap(), rows);
        fs::set_permissions(&m, fs::Permissions::from_mode(0o644)).unwrap();
    }
    // A transcript written before 1970: refused without and with --marks, and the missing marks file stays missing.
    let s = Seat::new(&bound(Some("zai")));
    timed(&s, &text(ERR, ZAI_5H), STOP);
    File::options().write(true).open(s.1.join(format!("{SID}.jsonl"))).unwrap().set_modified(UNIX_EPOCH - Duration::from_secs(1)).unwrap();
    let refused = no("transcript: its time is before 1970");
    judged(&s, JUDGE_ARGS, "", (3, "", &refused), (3, "", &refused), None);
    // A missing marks file holds no marks: exit 6 makes none.
    let s = Seat::new(&bound(Some("zai")));
    timed(&s, &text(PLAIN, "go on"), STOP);
    judged(&s, JUDGE_ARGS, "", (6, "", NOT_A_LIMIT), (6, "", NOT_A_LIMIT), None);
}

#[cfg(target_os = "linux")]
#[test]
fn judge_refuses_a_cwd_whose_real_path_is_not_utf8() {
    let s = Seat::new(&bound(Some("claude")));
    let odd = s.0.0.join(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"\xff"));
    fs::create_dir(&odd).unwrap();
    std::os::unix::fs::symlink(&odd, s.0.0.join("link")).unwrap();
    said(&s.run(&JUDGE_ARGS.replace("{c}", &s.0.at("link"))), 3, "", &no("--cwd is not UTF-8"));
}
