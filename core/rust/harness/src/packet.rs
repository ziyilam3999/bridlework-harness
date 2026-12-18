//! `harness session packet-check --packet <abs file>`: says whether a handover packet (the mirror is
//! `schemas/handover-packet.schema.json`) is whole. Exit 0 whole, 10 a field is not filled (one stdout line), 2 a bad call, 3 a refusal.
//! It writes nothing and starts no child process. `packet-write` below is the one writer of this file; `packet-resume` starts git calls and, with `--gate`, the named gates.
use crate::gate_result::Status;
use crate::gates::{to_check, Gates};
use crate::launcher::{parse_json, J};
use crate::open_flags::OPEN_NOFOLLOW_NONBLOCK;
use crate::runner::run;
use crate::workspace::{filter_refusal, git, git_no_fetch, CONFIG_KEYS};
use crate::limit_check::rotation_check::judge as rotation_judge;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

const USAGE: &str = "usage: harness session packet-check --packet <abs file>";
const WRITE_USAGE: &str = "usage: harness session packet-write --draft <abs file> --out-dir <abs dir> <the flags of rotation-check>";
const RESUME_USAGE: &str = "usage: harness session packet-resume --packet <abs file> --repo <abs dir> [--gate <id>]...";
pub const CAP: usize = 65536;
pub const FIELDS: [&str; 16] = ["objective", "focus_groups", "active_tickets", "acceptance_criteria", "completed_work", "decisions", "constraints", "blockers", "do_not_repeat", "wiki_pages", "controls", "git_state", "verification", "review_status", "main_plan", "next_action"];

/// Write to stdout; a broken stdout is no failure of the verb, the exit code stays the verdict.
fn say(line: &str) {
    let _ = writeln!(std::io::stdout(), "{line}");
}

fn get<'a>(kv: &'a [(String, J)], key: &str) -> Option<&'a J> {
    kv.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// The bytes of the packet: the open refuses a link, the handle must be a regular file, the size is capped.
fn read(path: &Path) -> Result<Vec<u8>, String> {
    use std::os::unix::fs::OpenOptionsExt;
    let io = |e: std::io::Error| format!("the file cannot be opened: {}", e.kind());
    let file = match std::fs::OpenOptions::new().read(true).custom_flags(OPEN_NOFOLLOW_NONBLOCK).open(path) {
        Ok(f) => f,
        // The open fails on a link; the kind of the path then names the reason.
        Err(_) if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) => return Err("the file is a symbolic link".into()),
        Err(e) => return Err(io(e)),
    };
    if !file.metadata().map_err(io)?.is_file() { return Err("not a regular file".into()); }
    let mut bytes = Vec::new();
    file.take(CAP as u64 + 1).read_to_end(&mut bytes).map_err(io)?;
    if bytes.len() > CAP { return Err("over 65536 bytes".into()); }
    Ok(bytes)
}

/// The fields that are not filled, or the reason the packet is refused.
fn judge(bytes: &[u8]) -> Result<Vec<&'static str>, String> {
    let J::Obj(kv) = parse_json(bytes).map_err(|_| "not one JSON object".to_string())? else { return Err("not one JSON object".into()); };
    if kv.iter().enumerate().any(|(i, (k, _))| kv[i + 1..].iter().any(|(k2, _)| k2 == k)) { return Err("a key is given twice".into()); }
    for f in FIELDS {
        if get(&kv, f).is_some_and(|v| !matches!(v, J::Str(_))) { return Err(format!("{f} is not a string")); }
    }
    if kv.iter().any(|(k, _)| k != "v" && !FIELDS.contains(&k.as_str())) { return Err("an unknown key".into()); }
    if get(&kv, "v") != Some(&J::Num(1)) { return Err("v is not 1".into()); }
    let text = |f: &str| match get(&kv, f) { Some(J::Str(s)) => Some(s.as_str()), _ => None };
    // Blank as the schema pattern `\S` judges it: U+FEFF is white space there and U+0085 is not.
    let blank = |s: &str| s.chars().all(|c| c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}'));
    if text("next_action").is_some_and(|s| !blank(s) && s.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))) { return Err("next_action is not one line".into()); }
    Ok(FIELDS.iter().copied().filter(|f| !text(f).is_some_and(|s| !blank(s))).collect())
}

pub fn packet_check_cmd(a: &[String]) -> i32 {
    let call = match a { [flag, p] if flag == "--packet" && !p.is_empty() && !p.ends_with('/') && Path::new(p).is_absolute() => Some(p.as_str()), _ => None };
    let Some(packet) = call else { eprintln!("{USAGE}"); return 2; };
    match read(Path::new(packet)).and_then(|b| judge(&b).map(|missing| (b.len(), missing))) {
        Ok((bytes, missing)) => {
            say(&format!("packet fields={} of=16 bytes={bytes} missing={}", FIELDS.len() - missing.len(), if missing.is_empty() { "none".to_string() } else { missing.join(",") }));
            if missing.is_empty() { 0 } else { 10 }
        }
        Err(why) => { eprintln!("harness: packet-check refused: {why}"); 3 }
    }
}

/// Puts `bytes` down as `<dir>/<name>`: a temp file with a name of its own, synced, then a hard link, which fails when
/// anything has the final name. A stop before the link leaves the temp file at most.
fn put(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let io = |e: std::io::Error| format!("the packet cannot be written: {}", e.kind());
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp).map_err(io)?;
    let written = f.write_all(bytes).and_then(|()| f.sync_all()).map_err(io);
    let taken = |e: std::io::Error| if e.kind() == ErrorKind::AlreadyExists { format!("{name} is already there") } else { io(e) };
    let linked = written.and_then(|()| std::fs::hard_link(&tmp, dir.join(name)).map_err(taken));
    let _ = std::fs::remove_file(&tmp);
    linked
}

/// Judges the draft, then the out folder, then writes. The stdout line of a packet that is written.
fn write(draft: &Path, out: &Path, name: &str) -> Result<String, String> {
    let bytes = read(draft).map_err(|why| format!("draft: {why}"))?;
    let gone = judge(&bytes).map_err(|why| format!("draft: {why}"))?;
    if !gone.is_empty() {
        return Err(format!("draft: not filled: {}", gone.join(",")));
    }
    if !std::fs::symlink_metadata(out).is_ok_and(|m| m.is_dir()) {
        return Err("out folder: missing, a link or not a folder".to_string());
    }
    put(out, name, &bytes).map_err(|why| format!("out folder: {why}"))?;
    Ok(format!("packet written={name} bytes={}", bytes.len()))
}

/// `harness session packet-write` (`docs/handover-packet.md`): exit 0 not due and nothing written, 10 due and written, 2 usage, 3 refusal. `rotation_judge` prints its own refusals.
pub fn packet_write_cmd(a: &[String]) -> i32 {
    let (draft, out, rest) = match a {
        [d, draft, o, out, rest @ ..] if d == "--draft" && o == "--out-dir" && [draft, out].iter().all(|p| Path::new(p).is_absolute()) => (draft, out, rest),
        _ => {
            eprintln!("{WRITE_USAGE}");
            return 2;
        }
    };
    let v = match rotation_judge(rest) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if !v.due {
        say(&v.line);
        return 0;
    }
    // Put together from its parts, so an end slash does not make the link check follow a link.
    let out: PathBuf = Path::new(out).components().collect();
    match write(Path::new(draft), &out, &format!("{}.json", v.session_id)) {
        Ok(line) => {
            say(&format!("{}\n{line}", v.line));
            10
        }
        Err(why) => {
            eprintln!("harness: packet-write refused: {why}");
            3
        }
    }
}

/// The one word that starts with `key` (`head=`), and what follows it; none when there is no such word or there are two.
fn word<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let mut hits = text.split_whitespace().filter_map(|w| w.strip_prefix(key));
    hits.next().filter(|_| hits.next().is_none())
}

fn sha(v: Option<&str>) -> Option<&str> {
    v.filter(|s| s.len() == 40 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

/// `harness session packet-resume` (`docs/handover-packet.md`): exit 0 the next action is printed,
/// 10 a reason is printed and the next action is not, 11 a named gate is red, 2 usage, 3 refusal.
pub fn packet_resume_cmd(a: &[String]) -> i32 {
    let (packet, repo, rest) = match a {
        [p, packet, r, repo, rest @ ..] if p == "--packet" && r == "--repo" && !packet.ends_with('/') && [packet, repo].iter().all(|p| Path::new(p).is_absolute()) => (packet, repo, rest),
        _ => { eprintln!("{RESUME_USAGE}"); return 2; }
    };
    let gates: Vec<String> = match rest.chunks(2).map(|c| match c { [f, id] if f == "--gate" => Some(id.clone()), _ => None }).collect() {
        Some(g) => g,
        None => { eprintln!("{RESUME_USAGE}"); return 2; }
    };
    match resume(Path::new(packet), Path::new(repo), &gates) {
        Ok((line, code)) => { println!("{line}"); code }
        Err(why) => { eprintln!("harness: packet-resume refused: {why}"); 3 }
    }
}

/// The packet is judged whole, then what it names is read, then the repo is asked: config keys first, then the top, HEAD, the index list and the tree.
fn resume(packet: &Path, repo: &Path, ids: &[String]) -> Result<(String, i32), String> {
    let bytes = read(packet).map_err(|why| format!("packet: {why}"))?;
    let gone = judge(&bytes).map_err(|why| format!("packet: {why}"))?;
    if !gone.is_empty() {
        return Err(format!("packet: not filled: {}", gone.join(",")));
    }
    let J::Obj(kv) = parse_json(&bytes).map_err(|_| "packet: not one JSON object".to_string())? else { return Err("packet: not one JSON object".into()); };
    let text = |f: &str| match get(&kv, f) { Some(J::Str(s)) => s.clone(), _ => String::new() };
    let (state, check) = (text("git_state"), text("verification"));
    let (Some(want), true) = (sha(word(&state, "head=")), word(&state, "tree=") == Some("clean")) else { return Err("git_state: needs one head=<40 hex> word and one tree=clean word".into()); };
    let (Some(at), Some(result @ ("pass" | "fail"))) = (sha(word(&check, "at=")), word(&check, "result=")) else { return Err("verification: needs one at=<40 hex> word and one result=pass or result=fail word".into()); };
    let top = repo.canonicalize().map_err(|_| "repo: cannot be read".to_string())?;
    if let Some(why) = filter_refusal(git(&top, &CONFIG_KEYS).as_deref()) { return Err(format!("repo: {why}")); }
    let named = git(&top, &["rev-parse", "--path-format=absolute", "--show-toplevel"]).and_then(|t| Path::new(&t).canonicalize().ok());
    if named.as_deref() != Some(top.as_path()) { return Err("repo: not the top of a git work tree".into()); }
    let head_now = || git(&top, &["rev-parse", "--verify", "--quiet", "HEAD"]).ok_or("repo: HEAD cannot be read");
    let head = head_now()?;
    let listed = git_no_fetch(&top, &["ls-files", "--stage", "-v"]).ok_or("repo: the tree cannot be read")?;
    if listed.lines().any(|l| l.contains(" 160000 ") || !l.starts_with(['H', 'M'])) { return Err("repo: a submodule, or a file git is told not to look at".into()); }
    let changes = || git_no_fetch(&top, &["--no-optional-locks", "--no-replace-objects", "status", "--porcelain", "--untracked-files=all"]).ok_or("repo: the tree cannot be read");
    let mut off = Vec::new();
    if head != want { off.push("head"); }
    if !changes()?.is_empty() { off.push("tree"); }
    if result != "pass" || at != head { off.push("verification"); }
    if !off.is_empty() {
        return Ok((format!("resume ok=no reason={}", off.join(",")), 10));
    }
    let red = red_gates(&top, &head, ids)?;
    if !red.is_empty() {
        return Ok((format!("resume ok=no repair={}", red.join(",")), 11));
    }
    // Green gates speak for the tree the packet names, so it is asked again after them.
    if head_now()? != head || !changes()?.is_empty() { return Err("gate: HEAD or the tree changed while the gates ran".into()); }
    Ok((format!("resume ok=yes next_action={}", text("next_action")), 0))
}

/// Runs the named gates once each, one after the other in the order given; the ids of the red ones. All names are checked before the first run; no name at all is a refusal.
fn red_gates(top: &Path, head: &str, named: &[String]) -> Result<Vec<String>, String> {
    let bad = |why: String| format!("gate: {why}");
    if named.is_empty() { return Err(bad("no test is named; name one with --gate".into())); }
    let all = Gates::load(top).map_err(bad)?;
    let mut checks = Vec::new();
    for (i, id) in named.iter().enumerate() {
        if id.is_empty() { return Err(bad("an empty id".into())); }
        if named[..i].contains(id) { return Err(bad(format!("{id} is given twice"))); }
        let gate = all.get(id).ok_or_else(|| bad(format!("{id} is not a gate of the repo")))?;
        if gate.both_ends { return Err(bad(format!("{id} needs a base commit (both_ends), and this verb has none"))); }
        checks.push(to_check(top, gate).map_err(|why| bad(format!("{id}: {why}")))?);
    }
    Ok(checks.iter().filter(|c| run(top, c, head).status != Status::Pass).map(|c| c.id.clone()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(j: &J) -> &[(String, J)] { let J::Obj(o) = j else { panic!("not an object") }; o }
    fn field<'a>(j: &'a J, key: &str) -> &'a J { get(obj(j), key).unwrap() }
    fn names(o: &[(String, J)]) -> Vec<String> { o.iter().map(|(k, _)| k.clone()).collect() }
    fn list(a: &[J]) -> Vec<String> { a.iter().map(|v| match v { J::Str(s) => s.clone(), _ => panic!("not a string") }).collect() }

    #[test]
    fn schema_mirrors_the_packet() {
        let schema = parse_json(std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../schemas/handover-packet.schema.json")).unwrap().as_slice()).unwrap();
        assert_eq!(field(&schema, "additionalProperties"), &J::Bool(false));
        let want: Vec<String> = std::iter::once("v").chain(FIELDS).map(String::from).collect();
        assert_eq!(list(match field(&schema, "required") { J::Arr(a) => a, _ => panic!("not an array") }), want, "required list");
        let props = obj(field(&schema, "properties"));
        assert_eq!(names(props), want, "properties, in the same order");
        assert_eq!(names(obj(&props[0].1)), ["const"], "`v` holds a const and nothing else");
        assert_eq!(props[0].1.get("const"), Some(&J::Num(1)));
        let one_line = "^(?![\\s\\S]*[\\x00-\\x1f\\x7f-\\x9f\\u2028\\u2029])[\\s\\S]*\\S";
        for (name, prop) in &props[1..] {
            assert_eq!(prop.get("type"), Some(&J::Str("string".into())), "{name}: type");
            assert_eq!(prop.get("pattern"), Some(&J::Str(if name == "next_action" { one_line } else { "\\S" }.into())), "{name}: pattern");
            assert!(matches!(prop.get("description"), Some(J::Str(d)) if d.trim_end().ends_with('.')), "{name}: description of one sentence");
        }
    }
}
