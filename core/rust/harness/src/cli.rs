//! Command line. Exit 0 clean, 1 hit, 2 error (nothing on stdout when erroring).
use crate::classes;
use crate::explain;
use crate::gitio;
use crate::overlay;
use crate::scan::{scan_text, scan_text_located, Ctx, Hit};
use std::io::Read;

fn take_testmode(args: &mut Vec<String>) -> bool {
    let mut on = false;
    if let Some(i) = args.iter().position(|a| a == "--testmode") {
        args.remove(i);
        if i < args.len() {
            on = args.remove(i) == "synthetic-test";
        }
    }
    on
}

fn take_surface(args: &mut Vec<String>) -> Result<String, String> {
    let mut surface = "text".to_string();
    if let Some(i) = args.iter().position(|a| a == "--surface") {
        args.remove(i);
        if i >= args.len() {
            return Err("missing surface".to_string());
        }
        surface = args.remove(i);
    }
    if surface.is_empty() || !surface.bytes().all(|c| c.is_ascii_lowercase() || c == b'_' || c == b'.') {
        return Err("bad surface".to_string());
    }
    Ok(surface)
}

/// Opt-in flags of the text mode: `--no-loose-secret` turns off only the loose assigned-secret rule, `--locate` also
/// writes one location line per hit on stderr. Both are refused outside `privacy scan --text`.
#[derive(Default, Clone, Copy)]
struct TextOpts {
    loose_off: bool,
    locate: bool,
}

fn take_text_opts(args: &mut Vec<String>) -> TextOpts {
    let o = TextOpts {
        loose_off: args.iter().any(|a| a == "--no-loose-secret"),
        locate: args.iter().any(|a| a == "--locate"),
    };
    args.retain(|a| a != "--no-loose-secret" && a != "--locate");
    o
}

struct Outcome {
    hits: Vec<Hit>,
    stderr: Vec<String>,
    text_mode: bool,
}

fn run_scan(args: &[String], testmode: bool, surface: &str, opts: TextOpts) -> Result<Outcome, String> {
    let list = overlay::load()?;
    let ctx = Ctx { list: &list, testmode };
    let mode = args.first().map(|s| s.as_str()).ok_or("no mode given")?;
    let mut stderr = Vec::new();
    let mut text_mode = false;
    let hits = match mode {
        "--staged" => gitio::staged(&ctx)?,
        "--range" => {
            let (h, n) = gitio::range(&ctx, &args[1..])?;
            stderr.push(format!("scanned_commits={}", n));
            h
        }
        "--tag" => gitio::tag(&ctx, args.get(1).ok_or("no tag object")?)?,
        "--tree" => {
            let (h, n) = gitio::tree(&ctx)?;
            stderr.push(format!("files={}", n));
            h
        }
        "--text" => {
            text_mode = true;
            let mut buf = Vec::new();
            std::io::stdin().read_to_end(&mut buf).map_err(|_| "stdin unreadable".to_string())?;
            let t = String::from_utf8(buf).map_err(|_| "invalid utf-8".to_string())?;
            if opts.loose_off || opts.locate {
                let (h, locs) = scan_text_located(&ctx, surface, &t, opts.loose_off);
                if opts.locate {
                    stderr.extend(locs.iter().map(|l| explain::loc_line(surface, l)));
                }
                h
            } else {
                scan_text(&ctx, surface, &t)
            }
        }
        _ => return Err("unknown mode".to_string()),
    };
    Ok(Outcome { hits, stderr, text_mode })
}

/// `harness fixtures names | list | near-miss | line <name> | marker <name> | class <name> | extra <name>`:
/// prints synthetic test material for drivers. It reads nothing. Debug builds only.
#[cfg(debug_assertions)]
fn fixtures_cmd(a: &[String]) -> i32 {
    use crate::fixtures;
    let cases = fixtures::cases();
    let pick = |n: &str| cases.iter().find(|c| c.name == n);
    match a.iter().map(|s| s.as_str()).collect::<Vec<&str>>().as_slice() {
        ["names"] => cases.iter().for_each(|c| println!("{}", c.name)),
        ["list"] => print!("{}", fixtures::synthetic_list()),
        ["near-miss"] => fixtures::near_misses().iter().for_each(|l| println!("{}", l)),
        ["line", n] => match pick(n) {
            Some(c) => println!("{}", c.line),
            None => return 2,
        },
        ["marker", n] => match pick(n) {
            Some(c) => println!("{}", c.marker),
            None => return 2,
        },
        ["class", n] => match pick(n) {
            Some(c) => println!("{}", c.class),
            None => return 2,
        },
        ["extra", n] => match fixtures::extra(n) {
            Some(t) => println!("{}", t),
            None => return 2,
        },
        _ => return 2,
    }
    0
}

const EVENTS_USAGE: &str = "usage: harness events append [--log <path>] [--root <dir>] --kind <kind> --ticket <t> --repo <r> --reason <x> --role <r> --model <m> [--ts-ms <n>] | events list|verify [--log <path>] (role/model also from HARNESS_ROLE/HARNESS_MODEL; run id from HARNESS_RUN_ID or self-issued)";
/// Default log, relative to the working folder (the ticket's repo). Git-ignored (`.harness/`).
const EVENTS_DEFAULT_LOG: &str = ".harness/events.jsonl";

/// Collect `--flag value` pairs. Only the flags in `allowed` are accepted, each at most once, each with a value.
fn take_event_opts(rest: &[String], allowed: &[&str]) -> Result<std::collections::HashMap<String, String>, String> {
    let mut out = std::collections::HashMap::new();
    let mut it = rest.iter();
    while let Some(flag) = it.next() {
        let name = flag.strip_prefix("--").filter(|n| allowed.contains(n)).ok_or_else(|| format!("unknown option {:?}", flag))?;
        let val = it.next().ok_or_else(|| format!("{} needs a value", flag))?;
        if out.insert(name.to_string(), val.clone()).is_some() {
            return Err(format!("{} given twice", flag));
        }
    }
    Ok(out)
}

/// `harness events append | list | verify`. Exit 0 ok; 1 the log is not clean (torn tail or corruption; `list` still prints the
/// intact events before it); 2 error or refusal (usage, bad input, unreadable or unwritable log, torn-tail append). A refused
/// append writes nothing to the log and says on stderr that the event was not recorded.
fn events_cmd(a: &[String]) -> i32 {
    use crate::events::{self, Event, Kind};
    use std::path::{Path, PathBuf};
    let fail = |m: &str| {
        eprintln!("harness: error: {}", m);
        2
    };
    let Some((sub, rest)) = a.split_first() else {
        eprintln!("{}", EVENTS_USAGE);
        return 2;
    };
    match sub.as_str() {
        "append" => {
            let o = match take_event_opts(rest, &["log", "root", "kind", "ticket", "repo", "reason", "role", "model", "ts-ms"]) {
                Ok(o) => o,
                Err(e) => {
                    eprintln!("harness: error: {}", e);
                    eprintln!("harness: EVENT NOT RECORDED");
                    return 2;
                }
            };
            let need = |k: &str| o.get(k).cloned().ok_or_else(|| format!("--{} is required", k));
            // Role and model come from the flag or the environment, never a default; a missing or non-token value refuses the event.
            let flag_or_env = |k: &str, env: &str| -> Result<String, String> {
                if let Some(v) = o.get(k) {
                    return Ok(v.clone());
                }
                match std::env::var_os(env) {
                    Some(v) => Ok(v.to_string_lossy().to_string()),
                    None => Err(format!("--{k} is required (or set {env}); the role and model of the run are never guessed")),
                }
            };
            let built = (|| -> Result<Event, String> {
                let kind = Kind::parse(&need("kind")?).ok_or("unknown kind")?;
                let ts_ms = match o.get("ts-ms") {
                    Some(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => s.parse::<u64>().map_err(|_| "--ts-ms out of range".to_string())?,
                    Some(_) => return Err("--ts-ms must be a non-negative integer".to_string()),
                    None => std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|_| "clock is before the epoch".to_string())?.as_millis() as u64,
                };
                let role = flag_or_env("role", "HARNESS_ROLE")?;
                let model = flag_or_env("model", "HARNESS_MODEL")?;
                for (name, v) in [("role", &role), ("model", &model)] {
                    if !crate::events::token_ok(v) {
                        return Err(format!("--{name} must be a plain token (lowercase letters, digits, '-', '_', '.'; not empty, not '.' or '..')"));
                    }
                }
                Ok(Event { kind, ts_ms, run_id: String::new(), ticket: need("ticket")?, repo: need("repo")?, reason: need("reason")?, role, model })
            })();
            let ev = match built {
                Ok(e) => e,
                Err(e) => {
                    eprintln!("harness: error: {}", e);
                    eprintln!("harness: EVENT NOT RECORDED");
                    return 2;
                }
            };
            let default_log = !o.contains_key("log");
            let log = PathBuf::from(o.get("log").map(|s| s.as_str()).unwrap_or(EVENTS_DEFAULT_LOG));
            let root = match o.get("root") {
                Some(r) => PathBuf::from(r),
                None if default_log => PathBuf::from("."),
                None => match log.parent() {
                    Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
                    _ => PathBuf::from("."),
                },
            };
            if default_log {
                if let Some(dir) = log.parent() {
                    // The default folder is created inside the working folder, so it must lie under the root: check that BEFORE
                    // creating anything, so a refused append leaves no empty folder behind.
                    if !dir.exists() {
                        let inside = match (std::path::Path::new(".").canonicalize(), root.canonicalize()) {
                            (Ok(cwd), Ok(r)) => cwd.starts_with(r),
                            _ => false,
                        };
                        if !inside {
                            eprintln!("harness: error: log path refused: the working folder is outside the root");
                            eprintln!("harness: EVENT NOT RECORDED");
                            return 2;
                        }
                    }
                    if let Err(e) = std::fs::create_dir_all(dir) {
                        eprintln!("harness: error: cannot create the default log folder: {}", e.kind());
                        eprintln!("harness: EVENT NOT RECORDED");
                        return 2;
                    }
                }
            }
            // The run id: inherited from HARNESS_RUN_ID only when this log shows it was issued, else self-issued here
            // (a `run_issued` line is appended first). `append_under_run` refuses an unissued or malformed id and writes nothing.
            let inherited = std::env::var_os("HARNESS_RUN_ID").map(|v| v.to_string_lossy().to_string());
            match events::append_under_run(&root, &log, &ev, inherited.as_deref()) {
                Ok(_) => 0,
                Err(e) => {
                    eprintln!("harness: error: {}", e);
                    eprintln!("harness: EVENT NOT RECORDED");
                    2
                }
            }
        }
        "list" | "verify" => {
            let o = match take_event_opts(rest, &["log"]) {
                Ok(o) => o,
                Err(e) => return fail(&e),
            };
            let log = o.get("log").map(|s| s.as_str()).unwrap_or(EVENTS_DEFAULT_LOG);
            let r = match events::read_log(Path::new(log)) {
                Ok(r) => r,
                Err(e) => return fail(&e),
            };
            if sub == "list" {
                for e in &r.events {
                    match e.encode() {
                        Ok(l) => print!("{}", l),
                        Err(e) => return fail(&e.to_string()),
                    }
                }
            }
            if let Some(c) = &r.corrupt {
                eprintln!("harness: log is corrupt at line {}: {}", c.line, c.msg);
                return 1;
            }
            if let Some(t) = &r.torn_tail {
                eprintln!("harness: log has a torn tail at line {} ({} bytes, no newline); not read as an event", t.line, t.bytes);
                return 1;
            }
            0
        }
        _ => {
            eprintln!("{}", EVENTS_USAGE);
            2
        }
    }
}

const CONFIG_USAGE: &str = "usage: harness config check [--config <file>] [--repo <repo_id>] [--budget <S|M|L>]\n       harness config approval-message --config <file> --from <new-file> --expires-ms <n>\n       harness config write --config <file> --from <new-file> [--approval <sig> --expires-ms <n>] [--log <file>] [--root <dir>]";
/// Parse `--flag value` pairs against `allowed`; each flag at most once.
pub(crate) fn take_flags(a: &[String], allowed: &[&str]) -> Result<std::collections::HashMap<String, String>, String> {
    let mut m = std::collections::HashMap::new();
    let mut it = a.iter();
    while let Some(flag) = it.next() {
        let Some(k) = flag.strip_prefix("--").filter(|k| allowed.contains(k)) else { return Err("unknown option".to_string()) };
        let Some(v) = it.next() else { return Err("an option is missing its value".to_string()) };
        if m.insert(k.to_string(), v.clone()).is_some() {
            return Err("an option was given twice".to_string());
        }
    }
    Ok(m)
}

/// `harness config approval-message` and `harness config write` (the one human-origin write verb), through the shared
/// `handback::run_verb`. Exit 0 done; 2 usage/bad content/log failure; 3 refused for lack of human origin (the config is untouched).
#[cfg(unix)]
fn config_write_cmd(sub: &str, a: &[String]) -> i32 {
    let spec = crate::handback::Spec {
        target: crate::human_origin::Target::Config,
        flag: "config",
        noun: "config",
        env: Some("HARNESS_CONFIG"),
        validate: |t| crate::config::Config::parse(t).map(|_| ()),
    };
    crate::handback::run_verb(&spec, sub, a)
}

/// `harness config check`. Exit 0 the config loaded (stdout: `config ok repos=<n> shadow=ok`, plus `repo_id=<id> mapped` and
/// `budget size=<S> wall_seconds=<n> tokens=<n>` when asked, plus `rotate_context_tokens=<n>` when the file sets
/// `budgets.rotate_context_tokens`); 1 `--repo` names an id that is not in the map; 2 everything else (no config configured,
/// an empty source, a bad file, a bad command line). The source is `--config`, else `HARNESS_CONFIG`, nothing else:
/// an empty value is refused and never falls back. No folder is ever printed.
fn config_cmd(a: &[String]) -> i32 {
    use crate::config::Config;
    use crate::repo_id::RepoId;
    let fail = |m: &str| {
        eprintln!("harness: error: {}", m);
        2
    };
    #[cfg(unix)]
    if let Some(sub @ ("write" | "approval-message")) = a.first().map(|s| s.as_str()) {
        return config_write_cmd(sub, &a[1..]);
    }
    if a.first().map(|s| s.as_str()) != Some("check") {
        eprintln!("{}", CONFIG_USAGE);
        return 2;
    }
    let (mut file, mut repo, mut size): (Option<&str>, Option<&str>, Option<&str>) = (None, None, None);
    let mut it = a[1..].iter();
    while let Some(flag) = it.next() {
        let slot = match flag.as_str() {
            "--config" => &mut file,
            "--repo" => &mut repo,
            "--budget" => &mut size,
            _ => return fail("unknown option"),
        };
        let Some(val) = it.next() else { return fail("an option is missing its value") };
        if slot.replace(val.as_str()).is_some() {
            return fail("an option was given twice");
        }
    }
    let id = match repo.map(RepoId::parse) {
        Some(Ok(id)) => Some(id),
        Some(Err(e)) => return fail(&e),
        None => None,
    };
    let path = match file {
        Some(f) => std::ffi::OsString::from(f),
        None => match std::env::var_os("HARNESS_CONFIG") {
            Some(v) => v,
            None => return fail("no config configured (pass --config <file> or set HARNESS_CONFIG)"),
        },
    };
    if path.is_empty() {
        return fail("the config source is empty");
    }
    let cfg = match Config::load(std::path::Path::new(&path)) {
        Ok(c) => c,
        Err(e) => return fail(&e),
    };
    // A bad size is a command-line error (2) and is decided BEFORE the repo lookup (1), so a bad size never reads as a lookup refusal.
    let budget_line = match size {
        Some(s) => match cfg.budget(s) {
            Some(b) => Some(format!("budget size={} wall_seconds={} tokens={}", s, b.wall_seconds, b.tokens)),
            None => return fail("--budget must be exactly S, M or L"),
        },
        None => None,
    };
    if let Some(id) = &id {
        if cfg.repo_dir(id).is_none() {
            eprintln!("harness: repo_id {} is not in the config map", id.as_str());
            return 1;
        }
    }
    println!("config ok repos={} shadow=ok", cfg.repo_count());
    if let Some(id) = &id {
        println!("repo_id={} mapped", id.as_str());
    }
    // The optional hand-over size is printed only when the file sets it, so the value is read and seen.
    if let Some(n) = cfg.rotate_context_tokens() {
        println!("rotate_context_tokens={n}");
    }
    if let Some(l) = budget_line {
        println!("{}", l);
    }
    0
}

const SESSION_USAGE: &str = "usage: harness session check-name <name> [--config <file>] [--new] | session record-start --session-id <uuid> --log <absolute-path> [--root <dir>] [--ts-ms <n>] | session launch --name <n> --brief <file> --cwd <dir> --host <abs-path> [--records <file>] [--config <file>] [--provider <name>] [--turn <name>[,<name>]] [--turn-reason <text>] [--start-timeout-ms <n>] | session launches [--records <file>] | session next-provider --providers <name>[,<name>] [--records <file>] | session sign-off-check --ticket <t> --role <gov|e-rvw> --session <id> --claim <verdict|done> [--records <file>] [--manifest-dir <dir>] [--log <path>] [--root <dir>] | session done-check --host <abs-path> --config <file> --done <ticket-id> [--done <ticket-id> ...] | session close --host <abs-path> --config <file> --ticket <ticket-id> | session watch (see docs/session-watch.md) | session tokens --transcript <file> [--first] | session cost --transcript <file> --model <id> [--prices <file>] [--label <text>] [--out <file>] | session limit-check --transcript <file> --provider <claude|zai> [--utc-offset <+HH:MM|-HH:MM>] [--now-ms <n>] | session rotation-check --log <abs file> --session-id <uuid> --transcript <abs file> --utc-offset <+HH:MM|-HH:MM> [--now-ms <n>] [--config <abs file>] | session packet-check --packet <abs file> | session packet-write --draft <abs file> --out-dir <abs dir> <the flags of rotation-check> | session packet-resume --packet <abs file> --repo <abs dir> [--gate <id>]...";

/// `harness session check-name <name> [--config <file>] [--new]` (S-1.6.2, P1B-16). Exit 0 the name
/// is allowed (one stdout line: `ok kind=<k> role=<r> lane=<n|-> ticket=<slug|->` for the launcher
/// family, plus ` round=<n>` exactly when the name carries the round token `r<n>`, #177); 1 the name is
/// refused (stdout empty, one stderr line naming the name and the reason); 2 usage or config error
/// (stdout empty). The config source is resolved exactly as `harness config check` resolves it:
/// `--config`, else `HARNESS_CONFIG`, no third source, an empty value refused and never defaulted.
/// The lane bound is the config's `lanes.count` only. Read-only: no file is written, no event logged.
fn session_cmd(a: &[String]) -> i32 {
    use crate::config::Config;
    use crate::session_name;
    let fail = |m: &str| {
        eprintln!("harness: error: {}", m);
        2
    };
    if a.first().map(|s| s.as_str()) == Some("record-start") {
        return session_record_start(&a[1..]);
    }
    if a.first().map(|s| s.as_str()) == Some("tokens") {
        return crate::session_tokens::tokens_cmd(&a[1..]);
    }
    if a.first().map(|s| s.as_str()) == Some("cost") {
        return crate::session_tokens::cost_cmd(&a[1..]);
    }
    if a.first().map(|s| s.as_str()) == Some("limit-check") {
        return crate::limit_check::limit_check_cmd(&a[1..]);
    }
    if a.first().map(|s| s.as_str()) == Some("rotation-check") {
        return crate::limit_check::rotation_check::rotation_check_cmd(&a[1..]);
    }
    #[cfg(unix)]
    match a.first().map(|s| s.as_str()) {
        Some("packet-check") => return crate::packet::packet_check_cmd(&a[1..]),
        Some("packet-write") => return crate::packet::packet_write_cmd(&a[1..]),
        Some("packet-resume") => return crate::packet::packet_resume_cmd(&a[1..]),
        Some("launch") => return crate::launcher::launch_cmd(&a[1..]),
        Some("launches") => return crate::launcher::launches_cmd(&a[1..]),
        Some("next-provider") => return crate::launcher::next_provider_cmd(&a[1..]),
        Some("sign-off-check") => return crate::signoff::sign_off_check_cmd(&a[1..]),
        Some("done-check") => return crate::session_close::done_check_cmd(&a[1..]),
        Some("close") => return crate::session_close::close_cmd(&a[1..]),
        Some("watch") => return crate::session_watch::watch_cmd(&a[1..]),
        _ => {}
    }
    if a.first().map(|s| s.as_str()) != Some("check-name") {
        eprintln!("{}", SESSION_USAGE);
        return 2;
    }
    let mut name: Option<&str> = None;
    let mut file: Option<&str> = None;
    let mut new_only = false;
    let mut it = a[1..].iter();
    while let Some(flag) = it.next() {
        match flag.as_str() {
            "--new" => new_only = true,
            "--config" => {
                let Some(v) = it.next() else { return fail("--config is missing its value") };
                if file.replace(v.as_str()).is_some() {
                    return fail("--config was given twice");
                }
            }
            s if s.starts_with("--") => return fail("unknown option"),
            s => {
                if name.replace(s).is_some() {
                    return fail("more than one session name given");
                }
            }
        }
    }
    let Some(name) = name else {
        eprintln!("{}", SESSION_USAGE);
        return 2;
    };
    let path = match file {
        Some(f) => std::ffi::OsString::from(f),
        None => match std::env::var_os("HARNESS_CONFIG") {
            Some(v) => v,
            None => return fail("no config configured (pass --config <file> or set HARNESS_CONFIG)"),
        },
    };
    if path.is_empty() {
        return fail("the config source is empty");
    }
    let cfg = match Config::load(std::path::Path::new(&path)) {
        Ok(c) => c,
        Err(e) => return fail(&e),
    };
    match session_name::check(name, cfg.lane_count(), new_only) {
        Ok(v) => {
            println!("{}", v.line());
            0
        }
        Err(reason) => {
            eprintln!("harness: session name refused: {}: {}", name, reason);
            1
        }
    }
}

/// `harness session record-start --session-id <uuid> --log <absolute-path> [--root <dir>] [--ts-ms <n>]` (P1B-21). Appends ONE
/// `session_started` event with `source=hook` through the library record writer. Exit 0 recorded (stdout EMPTY: a SessionStart
/// hook's stdout reaches the model); 2 any refusal (usage, unknown or duplicate flag, bad id shape, relative log, append error),
/// with nothing written. The root defaults to the log's parent, as `events append` does with an explicit `--log`.
fn session_record_start(rest: &[String]) -> i32 {
    use crate::events::{self, Field, Kind, Record};
    let refuse = |m: &str| {
        eprintln!("harness: error: {}", m);
        eprintln!("harness: EVENT NOT RECORDED");
        2
    };
    let o = match take_event_opts(rest, &["session-id", "log", "root", "ts-ms"]) {
        Ok(o) => o,
        Err(e) => return refuse(&e),
    };
    let Some(id) = o.get("session-id") else { return refuse("--session-id is required") };
    let Some(log) = o.get("log") else { return refuse("--log is required") };
    let log = std::path::PathBuf::from(log);
    if !log.is_absolute() {
        return refuse("--log must be an absolute path");
    }
    let ts_ms = match o.get("ts-ms") {
        Some(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => match s.parse::<u64>() {
            Ok(n) => n,
            Err(_) => return refuse("--ts-ms out of range"),
        },
        Some(_) => return refuse("--ts-ms must be a non-negative integer"),
        None => match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => d.as_millis() as u64,
            Err(_) => return refuse("clock is before the epoch"),
        },
    };
    let root = match o.get("root") {
        Some(r) => std::path::PathBuf::from(r),
        None => match log.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => return refuse("--log has no parent folder"),
        },
    };
    let rec = match Record::build(Kind::SessionStarted, ts_ms, &[("session_id", Field::Str(id.clone())), ("source", Field::Str("hook".to_string()))]) {
        Ok(r) => r,
        Err(e) => return refuse(&e),
    };
    match events::append_record(&root, &log, &rec) {
        Ok(()) => 0,
        Err(e) => refuse(&e.to_string()),
    }
}

const TICKET_USAGE: &str = "usage: harness ticket intake <ticket-file> --repo-map <repo_id>=<absolute-dir> [--repo-map ...] [--plan-index <absolute-file>] [--goal-store <absolute-file> [--goal-before <absolute-file>]] | ticket gate <ticket-file> --repo-map <repo_id>=<absolute-dir> [--repo-map ...] --base <full-sha> --result-dir <absolute-dir> --caps-dir <absolute-dir> [--log <absolute-path>] | ticket finalize <ticket-file> --manifest-dir <absolute-dir> --repo-dir <absolute-dir> --workspace-root <absolute-dir> --quarantine-dir <absolute-dir> --result-dir <absolute-dir> --caps-dir <absolute-dir> --log <absolute-path> --role <token> --model <token> [--grace-ms <n>] [--ts-ms <n>] | ticket merge-text <ticket-file> --pr <n> --body-file <absolute-file> --out-dir <absolute-dir> | ticket words-only --repo-dir <absolute-dir> --from <full-sha> --to <full-sha> | ticket body-cites --repo-dir <absolute-dir> --head <full-sha> --base <full-sha> --body-file <absolute-file> [--cite-ok \"<cite or token>\"]... | ticket review-fail <ticket-file> --repo-map <repo_id>=<absolute-dir> [--repo-map ...] --caps-dir <absolute-dir> --head <full-sha> | ticket fix-round-check <ticket-file> --repo-map <repo_id>=<absolute-dir> [--repo-map ...] --caps-dir <absolute-dir> --role <token> --model <token> | ticket risk <ticket-file> --repo-dir <absolute-dir> --from <full-sha> --to <full-sha> [--override <low|high> --by <jev|model|human> --reason <text> --log <absolute-file>] | ticket plan-gate <ticket-file> --plan-records <absolute-dir> | ticket ac-lock <ticket-file> (--write <absolute-file> | --check <absolute-file> [--pcp <absolute-file>])";
/// One byte over the 1 MiB ticket cap: an oversize file is read no further than this, then refused by the strict reader.
const TICKET_READ_LIMIT: u64 = 1024 * 1024 + 1;

/// `harness ticket intake <ticket-file> --repo-map <id>=<dir> [--repo-map ...] [--plan-index <absolute-file>] [--goal-store <absolute-file>
/// [--goal-before <absolute-file>]]`. Exit 0 accepted (one stdout line: `ticket=<id> repo_id=<id> head=<sha>`); 1 the ticket is refused (stdout
/// empty, stderr names the field, the repo id, the plan link or the goal); 2 usage error, a plan index refusal, the ticket file cannot be
/// read, or the goal step cannot run: no privacy list, or the goal store or the before-list is missing, unreadable or damaged (stdout
/// empty). The repo comes from the ticket and the map only, never from the working folder. Read-only. No folder (mapped, ticket file,
/// goal store or before-list) is ever printed.
///
/// The goal step runs only with `--goal-store` (`docs/goal.md`): before the ticket is judged, the goal store is read as `harness goal check`
/// reads it and the before-list is read, and any problem is exit 2 whatever the ticket. Then a ticket with a `goal` key must name an open goal
/// of the store (exit 1 `goal: unknown` or `goal: closed`; a goal value with a privacy hit is exit 1 `goal: privacy hit (<classes>)`), and a
/// ticket with no goal passes only when `--goal-before` lists its id with the sha256 of its unchanged bytes (exit 1 `goal: none given`,
/// `goal: not on the before-list` or `goal: changed since the before-list`). Without `--goal-store` a goal key is read and not judged.
fn ticket_cmd(a: &[String], testmode: bool) -> i32 {
    use crate::intake::{intake, RepoMap};
    use crate::ticket::Ticket;
    let fail = |m: &str| {
        eprintln!("harness: error: {}", m);
        2
    };
    if a.first().map(|s| s.as_str()) == Some("gate") {
        #[cfg(unix)]
        return crate::ticket_gate::gate_cmd(&a[1..]);
        #[cfg(not(unix))]
        return fail("ticket gate is not available on this platform");
    }
    if a.first().map(|s| s.as_str()) == Some("finalize") {
        #[cfg(unix)]
        return crate::finalize::finalize_cmd(&a[1..]);
        #[cfg(not(unix))]
        return fail("ticket finalize is not available on this platform");
    }
    if a.first().map(|s| s.as_str()) == Some("review-fail") {
        #[cfg(unix)]
        return crate::review_cap::review_fail_cmd(&a[1..]);
        #[cfg(not(unix))]
        return fail("ticket review-fail is not available on this platform");
    }
    if a.first().map(|s| s.as_str()) == Some("fix-round-check") {
        #[cfg(unix)]
        return crate::review_cap::fix_round_check_cmd(&a[1..]);
        #[cfg(not(unix))]
        return fail("ticket fix-round-check is not available on this platform");
    }
    if a.first().map(|s| s.as_str()) == Some("merge-text") {
        #[cfg(unix)]
        return crate::merge_text::merge_text_cmd(&a[1..]);
        #[cfg(not(unix))]
        return fail("ticket merge-text is not available on this platform");
    }
    if a.first().map(|s| s.as_str()) == Some("body-cites") {
        #[cfg(unix)]
        return crate::body_cites::body_cites_cmd(&a[1..]);
        #[cfg(not(unix))]
        return fail("ticket body-cites is not available on this platform");
    }
    if a.first().map(|s| s.as_str()) == Some("words-only") {
        #[cfg(unix)]
        return crate::words_only::words_only_cmd(&a[1..]);
        #[cfg(not(unix))]
        return fail("ticket words-only is not available on this platform");
    }
    if a.first().map(|s| s.as_str()) == Some("risk") {
        #[cfg(unix)]
        return crate::risk::risk_cmd(&a[1..]);
        #[cfg(not(unix))]
        return fail("ticket risk is not available on this platform");
    }
    if a.first().map(|s| s.as_str()) == Some("plan-gate") {
        #[cfg(unix)]
        return crate::plan_gate::plan_gate_cmd(&a[1..]);
        #[cfg(not(unix))]
        return fail("ticket plan-gate is not available on this platform");
    }
    if a.first().map(|s| s.as_str()) == Some("ac-lock") {
        #[cfg(unix)]
        return crate::ac_lock::ac_lock_cmd(&a[1..]);
        #[cfg(not(unix))]
        return fail("ticket ac-lock is not available on this platform");
    }
    if a.first().map(|s| s.as_str()) != Some("intake") {
        eprintln!("{}", TICKET_USAGE);
        return 2;
    }
    let mut map = RepoMap::new();
    let mut file: Option<&str> = None;
    let mut index: Option<&str> = None;
    let mut goal_store: Option<&str> = None;
    let mut goal_before: Option<&str> = None;
    let mut it = a[1..].iter();
    while let Some(arg) = it.next() {
        if arg == "--repo-map" {
            let Some(spec) = it.next() else { return fail("--repo-map is missing its value") };
            if let Err(e) = map.add(spec) {
                return fail(&e);
            }
        } else if arg == "--plan-index" {
            let Some(v) = it.next() else { return fail("--plan-index is missing its value") };
            if index.replace(v.as_str()).is_some() {
                return fail("--plan-index was given twice");
            }
            let p = std::path::Path::new(v);
            if !p.is_absolute() || p.components().any(|c| c == std::path::Component::ParentDir) {
                return fail("--plan-index must be an absolute path with no .. part");
            }
        } else if arg == "--goal-store" || arg == "--goal-before" {
            let Some(v) = it.next() else { return fail(&format!("{arg} is missing its value")) };
            let slot = if arg == "--goal-store" { &mut goal_store } else { &mut goal_before };
            if slot.replace(v.as_str()).is_some() {
                return fail(&format!("{arg} was given twice"));
            }
            let p = std::path::Path::new(v);
            if !p.is_absolute() || p.components().any(|c| c == std::path::Component::ParentDir) {
                return fail(&format!("{arg} must be an absolute path with no .. part"));
            }
        } else if arg.starts_with("--") {
            return fail("unknown option");
        } else if file.replace(arg.as_str()).is_some() {
            return fail("more than one ticket file given");
        }
    }
    let Some(file) = file else {
        eprintln!("{}", TICKET_USAGE);
        return 2;
    };
    // The rules of the goal flags, before anything is read: the before-list comes only with the store, and the two name two files.
    if goal_before.is_some() && goal_store.is_none() {
        return fail("--goal-before needs --goal-store");
    }
    if let (Some(a), Some(b)) = (goal_store, goal_before) {
        let same = std::path::Path::new(a) == std::path::Path::new(b) || matches!((std::path::Path::new(a).canonicalize(), std::path::Path::new(b).canonicalize()), (Ok(x), Ok(y)) if x == y);
        if same {
            return fail("--goal-store and --goal-before must not name the same file");
        }
    }
    #[cfg(not(unix))]
    if goal_store.is_some() {
        return fail("ticket intake --goal-store is not available on this platform");
    }
    let plan_rows = match index {
        Some(p) => match crate::plan_index::read(std::path::Path::new(p)) {
            Ok(rows) if crate::plan_index::repeated_ids(&rows).is_empty() => Some(rows),
            Ok(_) => return fail("plan index: an id appears on more than one row"),
            Err(e) => return fail(&format!("plan index: {e}")),
        },
        None => None,
    };
    // The goal step's inputs are read before the ticket is, so a damaged store or before-list is exit 2 whatever the ticket holds.
    #[cfg(unix)]
    let goal = match goal_store {
        Some(s) => match crate::intake::goal_step::Gate::load(std::path::Path::new(s), goal_before.map(std::path::Path::new), testmode) {
            Ok(g) => Some(g),
            Err(m) => return fail(&m),
        },
        None => None,
    };
    let mut bytes = Vec::new();
    let read = std::fs::File::open(file).and_then(|f| f.take(TICKET_READ_LIMIT).read_to_end(&mut bytes));
    if read.is_err() {
        return fail("the ticket file cannot be read");
    }
    let ticket = match Ticket::parse_bytes(&bytes) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("harness: ticket refused: {}", e);
            return 1;
        }
    };
    if let Some(rows) = &plan_rows {
        if let Err(e) = crate::intake::plan_link(&ticket, rows) {
            eprintln!("harness: ticket refused: {}", e);
            return 1;
        }
    }
    // The goal step, after the plan link and before the repo map and the head check.
    #[cfg(unix)]
    if let Some(gate) = &goal {
        if let Err(e) = gate.judge(&ticket, &bytes) {
            eprintln!("harness: ticket refused: {}", e);
            return 1;
        }
    }
    match intake(&ticket, &map) {
        Ok(ok) => {
            println!("ticket={} repo_id={} head={}", ok.ticket_id, ok.repo_id.as_str(), ok.head_sha);
            0
        }
        Err(r) => {
            eprintln!("harness: ticket refused: {}", r);
            1
        }
    }
}

/// The `review` arms that are built on Unix only: one stderr line, exit 2.
#[cfg(not(unix))]
fn review_platform_fail(verb: &str) -> i32 {
    eprintln!("harness: error: {verb} is not available on this platform");
    2
}

pub fn run(mut args: Vec<String>) -> i32 {
    if args.len() == 1 && args[0] == "--version" {
        println!("{}", crate::version_line());
        return 0;
    }
    let testmode = take_testmode(&mut args);
    if args.len() == 2 && args[0] == "privacy" && args[1] == "classes" {
        for c in classes::ALL {
            println!("{}", c);
        }
        return 0;
    }
    if !args.is_empty() && args[0] == "events" {
        return events_cmd(&args[1..]);
    }
    if !args.is_empty() && args[0] == "config" {
        return config_cmd(&args[1..]);
    }
    #[cfg(unix)]
    if !args.is_empty() && args[0] == "controls" {
        return crate::handback::controls_cmd(&args[1..]);
    }
    #[cfg(unix)]
    if !args.is_empty() && args[0] == "permission" {
        return crate::handback::permission_cmd(&args[1..]);
    }
    #[cfg(unix)]
    if !args.is_empty() && args[0] == "provider" {
        return crate::launcher::provider_marks::provider_cmd(&args[1..]);
    }
    if !args.is_empty() && args[0] == "session" {
        return session_cmd(&args[1..]);
    }
    if !args.is_empty() && args[0] == "ticket" {
        return ticket_cmd(&args[1..], testmode);
    }
    if !args.is_empty() && args[0] == "manifest" {
        return manifest_cmd(&args[1..]);
    }
    if !args.is_empty() && args[0] == "workspace" {
        #[cfg(unix)]
        return crate::workspace::workspace_cmd(&args[1..]);
        #[cfg(not(unix))]
        {
            eprintln!("harness: error: workspace create is not available on this platform");
            return 2;
        }
    }
    if !args.is_empty() && args[0] == "quarantine" {
        #[cfg(unix)]
        return crate::quarantine::quarantine_cmd(&args[1..]);
        #[cfg(not(unix))]
        {
            eprintln!("harness: error: quarantine is not available on this platform");
            return 2;
        }
    }
    #[cfg(unix)]
    if !args.is_empty() && args[0] == "scratch" {
        return crate::scratch::scratch_cmd(&args[1..]);
    }
    #[cfg(not(unix))]
    if !args.is_empty() && args[0] == "scratch" {
        eprintln!("harness: error: scratch is not available on this platform");
        return 2;
    }
    if !args.is_empty() && args[0] == "plugin" {
        return crate::plugin::plugin_cmd(&args[1..]);
    }
    if !args.is_empty() && args[0] == "status" {
        return crate::status::status_cmd(&args[1..]);
    }
    #[cfg(unix)]
    if !args.is_empty() && args[0] == "process" {
        return crate::supervisor::process_cmd(&args[1..]);
    }
    #[cfg(unix)]
    if !args.is_empty() && args[0] == "evidence" {
        return crate::evidence::evidence_cmd(&args[1..], testmode);
    }
    if !args.is_empty() && args[0] == "fixtures" {
        #[cfg(debug_assertions)]
        return fixtures_cmd(&args[1..]);
        #[cfg(not(debug_assertions))]
        {
            eprintln!("harness: fixtures are not built into release binaries");
            return 2;
        }
    }
    if !args.is_empty() && args[0] == "friction" {
        return crate::friction::friction_cmd(&args[1..], testmode);
    }
    #[cfg(unix)]
    if !args.is_empty() && args[0] == "owed" {
        return crate::owed::owed_cmd(&args[1..], testmode);
    }
    #[cfg(unix)]
    if !args.is_empty() && args[0] == "goal" {
        return crate::goal::goal_cmd(&args[1..], testmode);
    }
    if !args.is_empty() && args[0] == "lesson" {
        return crate::lesson::lesson_cmd(&args[1..]);
    }
    if !args.is_empty() && args[0] == "lane" {
        return crate::lane::lane_cmd(&args[1..]);
    }
    #[cfg(unix)]
    if !args.is_empty() && args[0] == "recover" {
        return crate::recover::recover_cmd(&args[1..]);
    }
    if !args.is_empty() && args[0] == "plan" {
        return crate::plan::plan_cmd(&args[1..]);
    }
    if !args.is_empty() && args[0] == "review" {
        if args.get(1).map(String::as_str) == Some("spot-check") {
            #[cfg(unix)]
            return crate::spot_check::spot_check_cmd(&args[2..]);
            #[cfg(not(unix))]
            return review_platform_fail("review spot-check");
        }
        if args.get(1).map(String::as_str) == Some("spot-check-replay") {
            #[cfg(unix)]
            return crate::spot_check::spot_check_replay_cmd(&args[2..]);
            #[cfg(not(unix))]
            return review_platform_fail("review spot-check-replay");
        }
        return crate::review_recall::review_cmd(&args[1..]);
    }
    if !args.is_empty() && args[0] == "build" {
        return crate::build_check::build_check_cmd(&args[1..], testmode);
    }
    if args.len() < 3 || args[0] != "privacy" || (args[1] != "scan" && args[1] != "explain") {
        eprintln!("usage: harness --version | privacy classes | privacy scan|explain <mode> | friction add|lint|patterns|close-check | status <ticket-file> ... | process start|stop|check|step <ticket> ... | evidence show|check|quote <ticket> ... | workspace create <ticket-file> ... | workspace check <ticket> ... | controls approval-message|write ... | permission approval-message|write ... | session check-name|record-start ... | lesson lint <path> ... | lesson lookup <lessons-dir> --ticket <ticket-file> --scope-file <file> | lane claim|release|list|admission-check ... | friction open|sweep|rank|suggest|triage|bind|page|controls-check|set-status ... | owed add|list|close ... | goal add|list|show|close|reword|check|mark|unmark|status ... | build check --repo-dir <dir> --ref <ref> | scratch clean --config <file> --lanes-dir <abs> --lanes-config <file> --job-tmp <abs> [--only <name> ...] [--quarantine] [--apply --record <abs file>] [--ts-ms <n>] | scratch clean --config <file> --lanes-dir <abs> --lanes-config <file> --quarantine [--apply --record <abs file>] [--ts-ms <n>] | scratch alarm --config <abs file> | review recall <cases-file> --results <dir> | review spot-check|spot-check-replay ... | provider out|back|pick|judge ... | plan fresh --index <absolute-file> | plan check|status ...");
        return 2;
    }
    let explain_mode = args[1] == "explain";
    let mut rest: Vec<String> = args[2..].to_vec();
    let surface = match take_surface(&mut rest) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("harness: error: {}", e);
            return 2;
        }
    };
    let opts = take_text_opts(&mut rest);
    if (opts.loose_off || opts.locate) && (explain_mode || rest.first().map(String::as_str) != Some("--text")) {
        eprintln!("harness: error: --no-loose-secret and --locate apply to privacy scan --text only");
        return 2;
    }
    match run_scan(&rest, testmode, &surface, opts) {
        Err(e) => {
            eprintln!("harness: error: {}", e);
            2
        }
        Ok(o) => {
            for l in &o.stderr {
                eprintln!("{}", l);
            }
            for h in &o.hits {
                let line = if explain_mode {
                    explain::explain_line(h, o.text_mode)
                } else if o.text_mode {
                    explain::text_line(h)
                } else {
                    explain::hit_line(h)
                };
                println!("{}", line);
            }
            if o.hits.is_empty() {
                0
            } else {
                1
            }
        }
    }
}

const MANIFEST_USAGE: &str = "usage: harness manifest init <ticket> --root <dir> [--root <dir> ...] [--dir <manifest-dir>] [--ts-ms <n>] | manifest add <ticket> --class <c> --id <id> (--path <p> | --pid <n> | --port <n>) [--dir <manifest-dir>] [--ts-ms <n>] | manifest remove <ticket> --id <id> [--dir <manifest-dir>] [--ts-ms <n>] | manifest list <ticket> [--dir <manifest-dir>] | manifest owns <ticket> (--path <p> | --pid <n> | --port <n>) [--dir <manifest-dir>] | manifest verify <ticket> [--dir <manifest-dir>]";
/// Default manifest dir, relative to the working folder (the same pattern as the event log's default). Git-ignored (`.harness/`).
const MANIFEST_DEFAULT_DIR: &str = ".harness/manifests";

/// One parsed `harness manifest <sub> ...` command line: one positional (the ticket), repeatable `--root`, and the
/// single-valued flags. Everything is kept as the raw string; each subcommand validates its own values, so a refusal
/// names the exact flag. An unknown flag, a flag without a value, a single-valued flag given twice, or a second
/// positional is a usage error.
struct ManifestArgs {
    ticket: Option<String>,
    roots: Vec<String>,
    o: std::collections::HashMap<String, String>,
}

fn take_manifest_args(rest: &[String]) -> Result<ManifestArgs, String> {
    let single = ["dir", "ts-ms", "class", "id", "path", "pid", "port"];
    let mut out = ManifestArgs { ticket: None, roots: Vec::new(), o: std::collections::HashMap::new() };
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        if let Some(name) = arg.strip_prefix("--") {
            if name == "root" {
                let Some(v) = it.next() else { return Err("--root needs a value".to_string()) };
                out.roots.push(v.clone());
            } else if single.contains(&name) {
                let Some(v) = it.next() else { return Err(format!("{arg} needs a value")) };
                if out.o.insert(name.to_string(), v.clone()).is_some() {
                    return Err(format!("{arg} given twice"));
                }
            } else {
                return Err(format!("unknown option {arg}"));
            }
        } else if out.ticket.replace(arg.clone()).is_some() {
            return Err("more than one ticket given".to_string());
        }
    }
    Ok(out)
}

/// An unsigned integer flag value: digits only (no sign, no spaces, no empty string), else a usage error naming it.
fn manifest_num(o: &std::collections::HashMap<String, String>, k: &str) -> Result<Option<u64>, String> {
    match o.get(k) {
        None => Ok(None),
        Some(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => {
            s.parse::<u64>().map(Some).map_err(|_| format!("--{k} is out of range"))
        }
        Some(_) => Err(format!("--{k} must be a non-negative integer")),
    }
}

/// The `--ts-ms` flag: a non-negative integer, else the wall clock (the same rule as `harness events`).
fn manifest_ts_ms(o: &std::collections::HashMap<String, String>) -> Result<u64, String> {
    match o.get("ts-ms") {
        Some(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => {
            s.parse::<u64>().map_err(|_| "--ts-ms out of range".to_string())
        }
        Some(_) => Err("--ts-ms must be a non-negative integer".to_string()),
        None => std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| "clock is before the epoch".to_string())
            .map(|d| d.as_millis() as u64),
    }
}

/// `harness manifest init|add|remove|list|owns|verify` (see `docs/resource-manifest.md`). Exit 0 ok / owned; 1 a torn tail or
/// corruption on a read, or `owns` answers not owned, or the manifest is missing for `owns` (it owns nothing); 2 a usage error
/// or any refusal (a refused write leaves the file byte-identical and says on stderr what was refused).
fn manifest_cmd(a: &[String]) -> i32 {
    use crate::manifest::{self, Class, Op, Query};
    use std::path::{Path, PathBuf};
    let fail = |m: &str| {
        eprintln!("harness: error: {}", m);
        2
    };
    let usage = || {
        eprintln!("{}", MANIFEST_USAGE);
        2
    };
    let Some((sub, rest)) = a.split_first() else { return usage() };
    let parsed = match take_manifest_args(rest) {
        Ok(p) => p,
        Err(e) => return fail(&e),
    };
    let ticket = match &parsed.ticket {
        Some(t) => t.clone(),
        None => return fail("a ticket is required"),
    };
    // The ticket names the file (`<dir>/<ticket>.jsonl`), so a non-token value is refused before anything is touched.
    if !crate::events::token_ok(&ticket) {
        return fail("ticket must be a plain token (lowercase letters, digits, '-', '_', '.'; not empty, not '.' or '..')");
    }
    // A malformed numeric flag is a usage error on every subcommand, whatever the subcommand does with the value.
    let (pid_v, port_v) = match (manifest_num(&parsed.o, "pid"), manifest_num(&parsed.o, "port")) {
        (Ok(p), Ok(n)) => (p, n),
        (_, Err(e)) | (Err(e), _) => return fail(&e),
    };
    // An empty --dir value is refused, never silently treated as the working folder.
    if parsed.o.get("dir").map(|v| v.is_empty()).unwrap_or(false) {
        return fail("the manifest dir is empty");
    }
    let dir = PathBuf::from(parsed.o.get("dir").map(|s| s.as_str()).unwrap_or(MANIFEST_DEFAULT_DIR));
    let need = |k: &str| parsed.o.get(k).cloned().ok_or_else(|| format!("--{k} is required"));
    let ts_ms = match manifest_ts_ms(&parsed.o) {
        Ok(t) => t,
        Err(e) => return fail(&e),
    };
    match sub.as_str() {
        "init" => {
            if parsed.roots.is_empty() {
                return fail("init needs at least one --root");
            }
            let roots: Vec<PathBuf> = parsed.roots.iter().map(PathBuf::from).collect();
            match manifest::apply(&dir, &ticket, &Op::Init { roots: &roots }, ts_ms) {
                Ok(()) => 0,
                Err(e) => fail(&e.to_string()),
            }
        }
        "add" => {
            let class = match need("class").ok().and_then(|c| Class::parse(&c)) {
                Some(c) => c,
                None => return fail("unknown --class (worktree, temp_dir, log, evidence, process, port)"),
            };
            let id = match need("id") {
                Ok(v) => v,
                Err(e) => return fail(&e),
            };
            // `--class` must match the target flag: exactly one of --path / --pid / --port, and the one the class takes.
            let path;
            let op = if class.is_path() {
                if pid_v.is_some() || port_v.is_some() {
                    return fail(&format!("class {} takes --path, not --pid or --port", class.as_str()));
                }
                path = match need("path") {
                    Ok(v) => v,
                    Err(e) => return fail(&e),
                };
                Op::AddPath { id: &id, class, path: Path::new(&path) }
            } else if class == Class::Process {
                if parsed.o.contains_key("path") || port_v.is_some() {
                    return fail("class process takes --pid, not --path or --port");
                }
                let Some(pid) = pid_v else { return fail("--pid is required") };
                // The start time is identity metadata read by the writer (the doc's tolerance note); a pid whose start
                // time cannot be read is refused, so a dead pid can never be signed out.
                let pid_start_ms = match manifest::process_start_ms(pid) {
                    Ok(ms) => ms,
                    Err(e) => return fail(&format!("cannot read the start time of pid {pid}: {e}")),
                };
                Op::AddProcess { id: &id, pid, pid_start_ms }
            } else {
                if parsed.o.contains_key("path") || pid_v.is_some() {
                    return fail("class port takes --port, not --path or --pid");
                }
                let Some(port) = port_v else { return fail("--port is required") };
                Op::AddPort { id: &id, port }
            };
            match manifest::apply(&dir, &ticket, &op, ts_ms) {
                Ok(()) => 0,
                Err(e) => fail(&e.to_string()),
            }
        }
        "remove" => {
            let id = match need("id") {
                Ok(v) => v,
                Err(e) => return fail(&e),
            };
            match manifest::apply(&dir, &ticket, &Op::Remove { id: &id }, ts_ms) {
                Ok(()) => 0,
                Err(e) => fail(&e.to_string()),
            }
        }
        "list" | "verify" => {
            if parsed.o.contains_key("path") || pid_v.is_some() || port_v.is_some() || parsed.o.contains_key("class") || parsed.o.contains_key("id") {
                return fail(&format!("manifest {sub} takes only --dir"));
            }
            let r = match manifest::read_manifest(&dir, &ticket) {
                Ok(r) => r,
                // A file that is not there is not a manifest: `list` and `verify` call it an error, never an empty state.
                Err(e) => return fail(&e),
            };
            if sub == "list" {
                for e in &r.live {
                    match &e.target {
                        manifest::Target::Path(p) => println!("{}\t{}\t{}", e.id, e.class.as_str(), p),
                        manifest::Target::Port(n) => println!("{}\t{}\t{}", e.id, e.class.as_str(), n),
                        manifest::Target::Process { pid, pid_start_ms } => {
                            println!("{}\t{}\t{}\t{}", e.id, e.class.as_str(), pid, pid_start_ms)
                        }
                    }
                }
            }
            if let Some(c) = &r.corrupt {
                eprintln!("harness: manifest is corrupt at line {}: {}", c.line, c.msg);
                return 1;
            }
            if let Some(t) = &r.torn_tail {
                eprintln!("harness: manifest has a torn tail at line {} ({} bytes, no newline); not read as a line", t.line, t.bytes);
                return 1;
            }
            0
        }
        "owns" => {
            if parsed.o.contains_key("class") || parsed.o.contains_key("id") {
                return fail("manifest owns takes (--path <p> | --pid <n> | --port <n>) and --dir only");
            }
            let resolved_path;
            let q = if parsed.o.contains_key("path") {
                if pid_v.is_some() || port_v.is_some() {
                    return fail("owns takes exactly one of --path, --pid, --port");
                }
                let p = PathBuf::from(parsed.o["path"].as_str());
                if !p.is_absolute() {
                    return fail("--path must be absolute");
                }
                // The query resolves exactly the way entries are stored, so the answer is about the path the caller means;
                // a path that does not resolve (a dangling link) is NOT owned: the query fails closed.
                match manifest::resolve_for_manifest(&p) {
                    Ok(r) => {
                        resolved_path = r;
                        Query::Path(&resolved_path)
                    }
                    Err(_) => return 1,
                }
            } else if let Some(pid) = pid_v {
                if port_v.is_some() {
                    return fail("owns takes exactly one of --path, --pid, --port");
                }
                Query::Pid(pid)
            } else if let Some(port) = port_v {
                Query::Port(port)
            } else {
                return fail("owns takes exactly one of --path, --pid, --port");
            };
            // A manifest that cannot be read cleanly owns nothing: missing, torn or corrupt all answer not owned.
            match manifest::read_manifest(&dir, &ticket) {
                Ok(r) if r.is_clean() && manifest::owns(&r, q) => 0,
                Ok(r) => {
                    if let Some(c) = &r.corrupt {
                        eprintln!("harness: manifest is corrupt at line {}: {}", c.line, c.msg);
                    } else if let Some(t) = &r.torn_tail {
                        eprintln!("harness: manifest has a torn tail at line {} ({} bytes, no newline); not read as a line", t.line, t.bytes);
                    }
                    1
                }
                Err(e) => {
                    eprintln!("harness: {}", e);
                    1
                }
            }
        }
        _ => usage(),
    }
}
