//! `harness session packet-check --packet <abs file>`: says whether a handover packet (the mirror is
//! `schemas/handover-packet.schema.json`) is whole. Exit 0 whole, 10 a field is not filled (one stdout line), 2 a bad call, 3 a refusal.
//! It writes nothing and starts no child process.
use crate::launcher::{parse_json, J};
use crate::open_flags::OPEN_NOFOLLOW_NONBLOCK;
use std::io::Read;
use std::path::Path;

const USAGE: &str = "usage: harness session packet-check --packet <abs file>";
pub const CAP: usize = 65536;
pub const FIELDS: [&str; 16] = ["objective", "focus_groups", "active_tickets", "acceptance_criteria", "completed_work", "decisions", "constraints", "blockers", "do_not_repeat", "wiki_pages", "controls", "git_state", "verification", "review_status", "main_plan", "next_action"];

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
    let blank = |s: &str| s.trim().is_empty();
    if text("next_action").is_some_and(|s| !blank(s) && s.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))) { return Err("next_action is not one line".into()); }
    Ok(FIELDS.iter().copied().filter(|f| !text(f).is_some_and(|s| !blank(s))).collect())
}

pub fn packet_check_cmd(a: &[String]) -> i32 {
    let call = match a { [flag, p] if flag == "--packet" && !p.is_empty() && !p.ends_with('/') && Path::new(p).is_absolute() => Some(p.as_str()), _ => None };
    let Some(packet) = call else { eprintln!("{USAGE}"); return 2; };
    match read(Path::new(packet)).and_then(|b| judge(&b).map(|missing| (b.len(), missing))) {
        Ok((bytes, missing)) => {
            println!("packet fields={} of=16 bytes={bytes} missing={}", FIELDS.len() - missing.len(), if missing.is_empty() { "none".to_string() } else { missing.join(",") });
            if missing.is_empty() { 0 } else { 10 }
        }
        Err(why) => { eprintln!("harness: packet-check refused: {why}"); 3 }
    }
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
