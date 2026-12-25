//! `harness provider out|back|pick|judge`: `out` and `back` append one row to the marks file under its exclusive lock, `pick` reads it and
//! says which of two providers is not out, `judge` goes from a seat name to its provider and its limit. See docs/provider-marks.md.
//! Exit 0 the row is written, the pick is printed or judge found a limit of scope provider that is not passed or stale, 2 usage, 3 a file, the launch or --cwd is
//! refused or the write failed, 6 judge: not a limit, 8 both providers are out, 9 judge: a hold. No provider is called.
use super::{jstr, now_ms, provider_ok, read_launches, write_locked};
use crate::limit_check::{fmt_utc, judge_open, parse_offset, Verdict};
use crate::open_flags::OPEN_NOFOLLOW_NONBLOCK;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

const USAGE: &str = "usage: harness provider out --marks <abs file> --provider <name> --until <YYYY-MM-DDTHH:MM:SSZ|unknown> --code <token> [--now-ms <n>]\n       harness provider back --marks <abs file> --provider <name> [--now-ms <n>]\n       harness provider pick --marks <abs file> --prefer <name> --other <name> [--now-ms <n>]\n       harness provider judge --records <abs file> --name <seat name> --cwd <abs dir> --transcript-root <abs dir> [--marks <abs file>] [--utc-offset <+HH:MM|-HH:MM>] [--now-ms <n>]";
/// The largest `--now-ms` taken and the largest `ts_ms` read, the bound of `session limit-check`.
const MAX_NOW_MS: u64 = 253_401_609_599_000;
const DAY_MS: i128 = 86_400_000;
/// The largest marks file `pick` and `judge` read, in bytes.
const MARKS_MAX: u64 = 1_048_576;
/// What `out` and `back` write up to the value of `ts_ms`.
const OUT_HEAD: &str = "{\"v\":1,\"kind\":\"out\",\"ts_ms\":";
const BACK_HEAD: &str = "{\"v\":1,\"kind\":\"back\",\"ts_ms\":";

/// The `--flag value` pairs after the verb: each flag of `flags` at most once, each of `needed` present.
fn take<'a>(rest: &'a [String], flags: &[&str], needed: &[&str]) -> Result<Vec<(&'a str, &'a str)>, String> {
    let mut v: Vec<(&str, &str)> = Vec::new();
    let mut it = rest.iter();
    while let Some(f) = it.next() {
        let k: &str = f.strip_prefix("--").filter(|k| flags.contains(k)).ok_or_else(|| format!("unknown option {f:?}"))?;
        let val = it.next().ok_or_else(|| format!("{f} is missing its value"))?;
        if v.iter().any(|&(n, _)| n == k) {
            return Err(format!("{f} was given twice"));
        }
        v.push((k, val.as_str()));
    }
    for need in needed {
        if !v.iter().any(|&(n, _)| n == *need) {
            return Err(format!("--{need} is required"));
        }
    }
    Ok(v)
}

/// Days from 1970-01-01 of a civil date.
fn days_from_civil(y: i128, m: i128, d: i128) -> i128 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + doe - 719_468
}

/// Epoch seconds of a real UTC second written `YYYY-MM-DDTHH:MM:SSZ`; any other text is `None`.
fn utc_second(t: &str) -> Option<i128> {
    let b = t.as_bytes();
    let shape = b"dddd-dd-ddTdd:dd:ddZ";
    if b.len() != shape.len() || !b.iter().zip(shape).all(|(c, s)| if *s == b'd' { c.is_ascii_digit() } else { c == s }) {
        return None;
    }
    let n = |a: usize, z: usize| -> Option<i128> { std::str::from_utf8(&b[a..z]).ok()?.parse().ok() };
    let (y, mo, d, h, mi, s) = (n(0, 4)?, n(5, 7)?, n(8, 10)?, n(11, 13)?, n(14, 16)?, n(17, 19)?);
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days = match mo {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    (d >= 1 && d <= days && h <= 23 && mi <= 59 && s <= 59).then(|| days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + s)
}

/// Whether `t` is `unknown`, or a UTC second after `now_ms` and at most 8 days after it.
fn until_ok(t: &str, now_ms: i128) -> bool {
    if t == "unknown" {
        return true;
    }
    match utc_second(t) {
        Some(sec) => sec * 1000 > now_ms && sec * 1000 - now_ms <= 8 * DAY_MS,
        None => false,
    }
}

/// Whether `c` is a code `out` takes: 1 to 16 of `a-z`, `0-9` and `-`, not starting with `-`.
fn code_ok(c: &str) -> bool {
    (1..=16).contains(&c.len()) && !c.starts_with('-') && c.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

/// The row `out` or `back` writes for its values; `pick` takes no other text.
fn row_text(out: bool, ts: u64, provider: &str, until: &str, code: &str) -> String {
    match out {
        true => format!("{{\"v\":1,\"kind\":\"out\",\"ts_ms\":{ts},\"provider\":{},\"until\":{},\"code\":{}}}", jstr(provider), jstr(until), jstr(code)),
        false => format!("{{\"v\":1,\"kind\":\"back\",\"ts_ms\":{ts},\"provider\":{}}}", jstr(provider)),
    }
}

/// `--now-ms` of `v`: digits, at most MAX_NOW_MS; the system clock when the flag is absent.
fn clock(v: &[(&str, &str)]) -> Result<u64, String> {
    match v.iter().find(|&&(n, _)| n == "now-ms") {
        None => Ok(now_ms()),
        Some((_, s)) => match (s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()), s.parse::<u64>()) {
            (false, Ok(n)) if n <= MAX_NOW_MS => Ok(n),
            (false, _) => Err(format!("--now-ms must be at most {MAX_NOW_MS}")),
            _ => Err("--now-ms must be digits".into()),
        },
    }
}

/// Open a marks file, records file or transcript without following a link at its last step and refuse what is not a regular file; `make` lets a missing file be made.
fn open_marks(path: &Path, make: bool) -> Result<File, String> {
    if std::fs::symlink_metadata(path).map(|m| m.file_type().is_symlink()).unwrap_or(false) {
        return Err("the path is a link".into());
    }
    let f = OpenOptions::new().read(true).append(make).create(make).custom_flags(OPEN_NOFOLLOW_NONBLOCK).open(path).map_err(|e| {
        let why = if matches!(e.kind(), ErrorKind::AlreadyExists | ErrorKind::IsADirectory) { "not a regular file".into() } else { e.kind().to_string() };
        format!("open: {why}")
    })?;
    if !f.metadata().map_err(|e| format!("stat: {}", e.kind()))?.is_file() {
        return Err("not a regular file".into());
    }
    Ok(f)
}

/// Take the exclusive lock, append the row through the file.
fn append(path: &Path, row: &str) -> Result<(), String> {
    let mut f = open_marks(path, true)?;
    f.lock().map_err(|e| format!("lock: {e}"))?;
    write_locked(&mut f, row).map_err(|e| e.replacen("the records file", "the marks file", 1))
}

/// The stop time of the transcript `f` in epoch milliseconds: its last write, or now when that is earlier.
fn stop_ms(f: &File, now: i128) -> Result<i128, String> {
    let t = f.metadata().and_then(|m| m.modified()).map_err(|_| "its time cannot be read".to_string())?;
    t.duration_since(std::time::UNIX_EPOCH).map(|d| (d.as_millis() as i128).min(now)).map_err(|_| "its time is before 1970".to_string())
}

/// The rows of the marks file, read whole under its exclusive lock; a missing file in its folder holds none.
fn read_marks(path: &Path) -> Result<Vec<Row>, String> {
    // A path that ends in `/` or `/.` has the kernel follow the link before it, so a broken one looks missing: it goes on to the open.
    if !path.to_str().is_some_and(|p| p.ends_with('/') || p.ends_with("/.")) && matches!(std::fs::symlink_metadata(path), Err(e) if e.kind() == ErrorKind::NotFound) && path.parent().is_some_and(Path::is_dir) {
        return Ok(Vec::new());
    }
    let f = open_marks(path, false)?;
    f.lock().map_err(|e| format!("lock: {e}"))?;
    let mut b = Vec::new();
    (&f).take(MARKS_MAX + 1).read_to_end(&mut b).map_err(|e| format!("read: {}", e.kind()))?;
    if b.len() as u64 > MARKS_MAX {
        return Err(format!("the marks file is over {MARKS_MAX} bytes"));
    }
    read_rows(&b)
}

/// One row of the marks file: its `ts_ms`, and its `until` and `code`, empty for a `back` row.
struct Row {
    out: bool,
    ts_ms: u64,
    provider: String,
    until: String,
    code: String,
    /// The end in epoch milliseconds; `None` for an unknown end and for a back row.
    end: Option<i128>,
}

/// The values of a marks row: `None` unless `l` is byte for byte what `out` or `back` writes for values they take, `ts_ms` as the clock.
fn read_row(l: &str) -> Option<Row> {
    let (out, r) = match (l.strip_prefix(OUT_HEAD), l.strip_prefix(BACK_HEAD)) {
        (Some(r), _) => (true, r),
        (_, Some(r)) => (false, r),
        _ => return None,
    };
    let (ts, r) = r.split_once(',')?;
    // A leading zero or a plus sign parses too; the comparison with `row_text` below refuses both.
    let ts = match ts.parse::<u64>() {
        Ok(t) if t <= MAX_NOW_MS => t,
        _ => return None,
    };
    // Split on the quote mark, the text after `ts_ms` has its fixed parts, `lit`, at the even indexes; `row_text` below checks the keys.
    let lit: &[&str] = if out { &["", ":", ",", ":", ",", ":", "}"] } else { &["", ":", "}"] };
    let f: Vec<&str> = r.split('"').collect();
    if f.len() != 2 * lit.len() - 1 || f.iter().step_by(2).ne(lit) {
        return None;
    }
    let (p, until, code) = (f[3], f.get(7).copied().unwrap_or(""), f.get(11).copied().unwrap_or(""));
    (provider_ok(p) && (!out || (until_ok(until, ts as i128) && code_ok(code))) && row_text(out, ts, p, until, code) == l)
        .then(|| Row { out, ts_ms: ts, provider: p.into(), until: until.into(), code: code.into(), end: utc_second(until).map(|s| s * 1000) })
}

/// The rows of the file; a line that is not a marks row, or a last line with no line end, is refused.
fn read_rows(b: &[u8]) -> Result<Vec<Row>, String> {
    let mut lines: Vec<&[u8]> = b.split(|c| *c == b'\n').collect();
    if lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    } else if !lines.is_empty() {
        return Err("the marks file ends in a torn line".into());
    }
    lines.iter().enumerate().map(|(i, l)| std::str::from_utf8(l).ok().and_then(read_row).ok_or_else(|| format!("line {} is not a marks row", i + 1))).collect()
}

/// The row that keeps `provider` out at `now_ms`, `None` when it is in. Only its rows after its last back row count; an unknown end
/// lasts until a back row. Of the ends not reached, the one that ends last is named, unknown after each known one, on a tie the later row.
fn out_mark<'a>(rows: &'a [Row], provider: &str, now_ms: i128) -> Option<&'a Row> {
    let mine: Vec<&Row> = rows.iter().filter(|r| r.provider == provider).collect();
    mine.iter().copied().skip(mine.iter().rposition(|r| !r.out).map_or(0, |i| i + 1))
        .filter(|r| !r.end.is_some_and(|e| e <= now_ms)).max_by_key(|r| (r.end.is_none(), r.end.unwrap_or(0)))
}

/// `harness provider pick --marks <abs file> --prefer <name> --other <name> [--now-ms <n>]`: says which of two providers is not out.
fn pick_cmd(rest: &[String], usage_err: &dyn Fn(&str) -> i32) -> i32 {
    let parsed = take(rest, &["marks", "prefer", "other", "now-ms"], &["marks", "prefer", "other"]).and_then(|v| -> Result<_, String> {
        let get = |k: &str| v.iter().find(|&&(n, _)| n == k).map_or("", |(_, x)| *x);
        if !Path::new(get("marks")).is_absolute() {
            return Err("--marks must be an absolute path".into());
        }
        for k in ["prefer", "other"] {
            if !provider_ok(get(k)) {
                return Err(format!("--{k} must be 1 to 16 bytes: a lowercase ASCII letter, then lowercase ASCII letters or digits"));
            }
        }
        if get("prefer") == get("other") {
            return Err("--prefer and --other must name two providers".into());
        }
        Ok((get("marks"), get("prefer"), get("other"), clock(&v)?))
    });
    let (marks, prefer, other, now) = match parsed {
        Ok(x) => x,
        Err(m) => return usage_err(&m),
    };
    let rows = match read_marks(Path::new(marks)) {
        Ok(r) => r,
        Err(why) => {
            eprintln!("harness: provider pick refused: marks file: {why}");
            return 3;
        }
    };
    let said = |r: &Row| format!("{} until={} code={}", r.provider, r.until, r.code);
    match (out_mark(&rows, prefer, now as i128), out_mark(&rows, other, now as i128)) {
        (None, _) => println!("provider={prefer} basis=preferred"),
        (Some(p), None) => println!("provider={other} basis=fallback out={}", said(p)),
        (Some(p), Some(o)) => {
            eprintln!("harness: provider pick: both are out: {}, {}", said(p), said(o));
            return 8;
        }
    }
    0
}

/// `harness provider judge --records <abs file> --name <seat name> --cwd <abs dir> --transcript-root <abs dir> [--marks <abs file>]
/// [--utc-offset <+HH:MM|-HH:MM>] [--now-ms <n>]`: the newest launch of the name, the provider of its record and the verdict of its
/// transcript. Exit 0 a limit of scope provider with no hold, 6 not a limit, 9 hold, 2 usage, 3 refused. Without `--marks` it writes
/// nothing; with it a call that exits 0 appends one out row.
fn judge_cmd(rest: &[String], usage_err: &dyn Fn(&str) -> i32) -> i32 {
    let parsed = take(rest, &["records", "name", "cwd", "transcript-root", "marks", "utc-offset", "now-ms"], &["records", "name", "cwd", "transcript-root"]).and_then(|v| -> Result<_, String> {
        let get = |k: &str| v.iter().find(|&&(n, _)| n == k).map_or("", |(_, x)| *x);
        for k in ["records", "cwd", "transcript-root"] {
            if !Path::new(get(k)).is_absolute() {
                return Err(format!("--{k} must be an absolute path"));
            }
        }
        let marks = match v.iter().find(|&&(n, _)| n == "marks") {
            None => None,
            Some((_, x)) if Path::new(*x).is_absolute() => Some(*x),
            Some(_) => return Err("--marks must be an absolute path".into()),
        };
        let offset = match v.iter().find(|&&(n, _)| n == "utc-offset") {
            Some((_, t)) => Some(parse_offset(t).ok_or("--utc-offset must be +HH:MM or -HH:MM, HH 00 to 14 and MM 00 to 59")?),
            None => None,
        };
        Ok((get("records"), get("name"), get("cwd"), get("transcript-root"), marks, offset, clock(&v)? as i128))
    });
    let (records, name, cwd, root, marks, offset, now) = match parsed {
        Ok(x) => x,
        Err(m) => return usage_err(&m),
    };
    let refused = |why: String| {
        eprintln!("harness: provider judge refused: {why}");
        3
    };
    // `open_marks` refuses a link, a folder and a fifo before `read_launches` opens the path again.
    let launches = match open_marks(Path::new(records), false).and_then(|_| read_launches(Path::new(records))).map_err(|w| format!("records file: {w}")) {
        Ok(l) => l,
        Err(why) => return refused(why),
    };
    // `max_by_key` keeps the last row among those with the largest `ts_ms`.
    let Some(l) = launches.iter().filter(|l| l.name == name).max_by_key(|l| l.ts_ms) else { return refused("records file: no launch row of the name".into()) };
    if l.state != "bound" {
        return refused(format!("records file: the newest launch of the name is {}, not bound", l.state));
    }
    let real = match std::fs::canonicalize(cwd) {
        Ok(p) if p.is_dir() => p,
        Ok(_) => return refused("--cwd is a file, not a folder".into()),
        Err(e) => return refused(format!("--cwd is missing or cannot be read: {}", e.kind())),
    };
    let Some(real) = real.to_str() else { return refused("--cwd is not UTF-8".into()) };
    let flat: String = real.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let transcript = Path::new(root).join(format!("{flat}/{}.jsonl", l.session_id.as_deref().unwrap_or_default()));
    let f = match open_marks(&transcript, false).map_err(|w| format!("transcript: {w}")) {
        Ok(f) => f,
        Err(why) => return refused(why),
    };
    let (f, stop) = match stop_ms(&f, now) {
        Ok(s) => (f, s),
        Err(why) => return refused(format!("transcript: {why}")),
    };
    let judged = match judge_open(f, l.provider.as_deref().unwrap_or(""), offset, stop).map_err(|w| format!("transcript: {w}")) {
        Ok(j) => j,
        Err(why) => return refused(why),
    };
    // The marks file is read before the answer: one `pick` refuses is refused where the answer would be exit 6 or 9 too.
    let rows = match marks.map_or(Ok(Vec::new()), |m| read_marks(Path::new(m))).map_err(|w| format!("marks file: {w}")) {
        Ok(r) => r,
        Err(why) => return refused(why),
    };
    let not_a_limit = || {
        eprintln!("harness: provider judge: reason=not-a-limit");
        6
    };
    let hold = |why: String| {
        println!("judge=hold reason={why}");
        9
    };
    let (limit, text) = match judged {
        None | Some((Verdict::Other, _)) => return not_a_limit(),
        Some((Verdict::Limit(x), text)) => (Some(x), text),
        Some((Verdict::Unknown, text)) => (None, text),
    };
    let Some(p @ ("claude" | "zai")) = l.provider.as_deref() else { return hold("no-provider".into()) };
    match limit {
        Some(x) if x.scope == "provider" => {
            // A back row of the provider with a `ts_ms` at or after the stop makes the limit stale.
            let stale = || rows.iter().any(|r| !r.out && r.provider == p && r.ts_ms as i128 >= stop);
            match x.resets {
                Some(r) if r * 1000 <= now => hold("reset-passed".into()),
                _ if stale() => hold("stale".into()),
                _ => {
                    let until = x.resets.map_or_else(|| "unknown".to_string(), fmt_utc);
                    // The row goes before the line is printed: one that cannot be written is refused with nothing on stdout.
                    if let Some(Err(why)) = marks.map(|m| append(Path::new(m), &row_text(true, now as u64, p, &until, x.code))) {
                        return refused(format!("marks file: {why}"));
                    }
                    println!("judge=limit provider={p} code={} until={until}", x.code);
                    0
                }
            }
        }
        Some(_) => hold("fable".into()),
        None => hold(format!("unknown-text text={text}")),
    }
}

/// `harness provider out|back|pick|judge ...`: `out` marks a provider that hit its usage limit, `back` one that is available again, `pick`
/// says which of two is not out, `judge` whether a seat hit the limit of its provider.
pub fn provider_cmd(a: &[String]) -> i32 {
    let usage_err = |m: &str| {
        eprintln!("harness: error: {m}");
        eprintln!("{USAGE}");
        2
    };
    let Some((verb, rest)) = a.split_first() else { return usage_err("the verb out, back, pick or judge is required") };
    let (out, flags, needed): (bool, &[&str], &[&str]) = match verb.as_str() {
        "out" => (true, &["marks", "provider", "until", "code", "now-ms"], &["marks", "provider", "until", "code"]),
        "back" => (false, &["marks", "provider", "now-ms"], &["marks", "provider"]),
        "pick" => return pick_cmd(rest, &usage_err),
        "judge" => return judge_cmd(rest, &usage_err),
        _ => return usage_err(&format!("the verb is out, back, pick or judge, not {verb:?}")),
    };
    let parsed = take(rest, flags, needed).and_then(|v| -> Result<_, String> {
        let get = |k: &str| v.iter().find(|&&(n, _)| n == k).map_or("", |(_, x)| *x);
        if !Path::new(get("marks")).is_absolute() {
            return Err("--marks must be an absolute path".into());
        }
        if !provider_ok(get("provider")) {
            return Err("--provider must be 1 to 16 bytes: a lowercase ASCII letter, then lowercase ASCII letters or digits".into());
        }
        let code = get("code");
        if out && !code_ok(code) {
            return Err("--code must be 1 to 16 of a-z, 0-9 and -, not starting with -".into());
        }
        let now = clock(&v)?;
        if out && !until_ok(get("until"), now as i128) {
            return Err("--until must be unknown or a real UTC second as YYYY-MM-DDTHH:MM:SSZ, after now and at most 8 days after now".into());
        }
        Ok((get("marks"), get("provider"), now, out.then(|| (get("until"), code))))
    });
    let (marks, provider, now, mark) = match parsed {
        Ok(x) => x,
        Err(m) => return usage_err(&m),
    };
    let row = row_text(out, now, provider, mark.map_or("", |(t, _)| t), mark.map_or("", |(_, c)| c));
    if let Err(why) = append(Path::new(marks), &row) {
        eprintln!("harness: provider {verb} refused: marks file: {why}");
        return 3;
    }
    println!("provider={provider} mark={verb}{}", mark.map_or_else(String::new, |(t, c)| format!(" until={t} code={c}")));
    0
}
