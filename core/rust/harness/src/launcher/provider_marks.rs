//! `harness provider out|back`: appends one row to the marks file under its exclusive lock. See docs/provider-marks.md.
//! Exit 0 the row is written, 2 usage, 3 the marks file is refused or the write failed. No provider is called.
use super::{jstr, now_ms, provider_ok, write_locked};
use crate::open_flags::OPEN_NOFOLLOW_NONBLOCK;
use std::fs::OpenOptions;
use std::io::ErrorKind;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

const USAGE: &str = "usage: harness provider out --marks <abs file> --provider <name> --until <YYYY-MM-DDTHH:MM:SSZ|unknown> --code <token> [--now-ms <n>]\n       harness provider back --marks <abs file> --provider <name> [--now-ms <n>]";
/// The largest `--now-ms` taken, the bound of `session limit-check`.
const MAX_NOW_MS: u64 = 253_401_609_599_000;
const DAY_MS: i128 = 86_400_000;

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

/// Open the marks file without following a link at its last step, take the exclusive lock, append the row through it.
fn append(path: &Path, row: &str) -> Result<(), String> {
    if std::fs::symlink_metadata(path).map(|m| m.file_type().is_symlink()).unwrap_or(false) {
        return Err("the path is a link".into());
    }
    let mut f = OpenOptions::new().read(true).append(true).create(true).custom_flags(OPEN_NOFOLLOW_NONBLOCK).open(path).map_err(|e| {
        let why = if matches!(e.kind(), ErrorKind::AlreadyExists | ErrorKind::IsADirectory) { "not a regular file".into() } else { e.kind().to_string() };
        format!("open: {why}")
    })?;
    if !f.metadata().map_err(|e| format!("stat: {}", e.kind()))?.is_file() {
        return Err("not a regular file".into());
    }
    f.lock().map_err(|e| format!("lock: {e}"))?;
    write_locked(&mut f, row).map_err(|e| e.replacen("the records file", "the marks file", 1))
}

/// `harness provider out|back ...`: `out` marks a provider that hit its usage limit, `back` one that is available again.
pub fn provider_cmd(a: &[String]) -> i32 {
    let usage_err = |m: &str| {
        eprintln!("harness: error: {m}");
        eprintln!("{USAGE}");
        2
    };
    let Some((verb, rest)) = a.split_first() else { return usage_err("the verb out or back is required") };
    let (out, flags, needed): (bool, &[&str], &[&str]) = match verb.as_str() {
        "out" => (true, &["marks", "provider", "until", "code", "now-ms"], &["marks", "provider", "until", "code"]),
        "back" => (false, &["marks", "provider", "now-ms"], &["marks", "provider"]),
        _ => return usage_err(&format!("the verb is out or back, not {verb:?}")),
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
        if out && (!(1..=16).contains(&code.len()) || code.starts_with('-') || !code.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')) {
            return Err("--code must be 1 to 16 of a-z, 0-9 and -, not starting with -".into());
        }
        let now = match v.iter().find(|&&(n, _)| n == "now-ms") {
            None => now_ms(),
            Some((_, s)) => match (s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()), s.parse::<u64>()) {
                (false, Ok(n)) if n <= MAX_NOW_MS => n,
                (false, _) => return Err(format!("--now-ms must be at most {MAX_NOW_MS}")),
                _ => return Err("--now-ms must be digits".into()),
            },
        };
        if out && !until_ok(get("until"), now as i128) {
            return Err("--until must be unknown or a real UTC second as YYYY-MM-DDTHH:MM:SSZ, after now and at most 8 days after now".into());
        }
        Ok((get("marks"), get("provider"), now, out.then(|| (get("until"), code))))
    });
    let (marks, provider, now, mark) = match parsed {
        Ok(x) => x,
        Err(m) => return usage_err(&m),
    };
    let row = match mark {
        Some((until, code)) => format!("{{\"v\":1,\"kind\":\"out\",\"ts_ms\":{now},\"provider\":{},\"until\":{},\"code\":{}}}", jstr(provider), jstr(until), jstr(code)),
        None => format!("{{\"v\":1,\"kind\":\"back\",\"ts_ms\":{now},\"provider\":{}}}", jstr(provider)),
    };
    if let Err(why) = append(Path::new(marks), &row) {
        eprintln!("harness: provider {verb} refused: marks file: {why}");
        return 3;
    }
    println!("provider={provider} mark={verb}{}", mark.map_or_else(String::new, |(t, c)| format!(" until={t} code={c}")));
    0
}
