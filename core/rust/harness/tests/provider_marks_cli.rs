//! `harness provider out|back|pick`: real binary, a marks file made at run time by `out`, `back` or the test, made-up provider names.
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
const USAGE: &str = "usage: harness provider out --marks <abs file> --provider <name> --until <YYYY-MM-DDTHH:MM:SSZ|unknown> --code <token> [--now-ms <n>]\n       harness provider back --marks <abs file> --provider <name> [--now-ms <n>]\n       harness provider pick --marks <abs file> --prefer <name> --other <name> [--now-ms <n>]\n";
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

/// Exit 2: one `harness: error:` line with a reason, then the three usage lines; stdout empty.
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
