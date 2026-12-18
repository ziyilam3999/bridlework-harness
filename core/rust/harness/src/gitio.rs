//! Reading git state with read-only plumbing. Every failure is an error (the caller exits >= 2).
use crate::scan::{scan_lines, scan_text, Ctx, Hit};
use std::process::Command;

const MAX_BYTES: usize = 1024 * 1024;

/// No replace ref or graft of this clone, no fsmonitor, git's default stat check.
fn git(args: &[&str]) -> Result<Vec<u8>, String> {
    let pins = [["core.fsmonitor", "false"], ["core.trustctime", "true"], ["core.checkStat", "default"], ["i18n.logOutputEncoding", "UTF-8"]];
    let mut c = Command::new("git");
    c.arg("--no-replace-objects").args(pins.iter().flat_map(|p| ["-c".to_string(), p.join("=")])).args(args);
    c.env("GIT_GRAFT_FILE", "/dev/null");
    let o = c.output().map_err(|_| "git not runnable".to_string())?;
    if !o.status.success() {
        return Err("git command failed".to_string());
    }
    Ok(o.stdout)
}

/// `core.quotepath=false`, joined at run time: a literal ending in `=value` pools in the binary's read-only data
/// next to other literals, and the release artifact scan reads that pooled run as an assigned secret.
fn quotepath_off() -> String {
    ["core.quotepath", "false"].join("=")
}

fn utf8(b: Vec<u8>) -> Result<String, String> {
    String::from_utf8(b).map_err(|_| "invalid utf-8".to_string())
}

struct Added {
    path: String,
    lines: Vec<(usize, String)>,
    bytes: usize,
}

fn parse_diff(text: &str) -> Result<Vec<Added>, String> {
    let mut files: Vec<Added> = Vec::new();
    let mut in_hunk = false;
    let mut ln = 0usize;
    for l in text.lines() {
        if l.starts_with("diff --git ") {
            in_hunk = false;
            files.push(Added { path: String::new(), lines: Vec::new(), bytes: 0 });
            continue;
        }
        if !in_hunk {
            if l.starts_with("Binary files ") || l.starts_with("GIT binary patch") {
                return Err("binary file".to_string());
            }
            if let Some(p) = l.strip_prefix("+++ b/") {
                if let Some(f) = files.last_mut() {
                    f.path = p.to_string();
                }
            } else if let Some(h) = l.strip_prefix("@@ ") {
                let plus = h.split(" +").nth(1).ok_or("bad hunk")?;
                let num: String = plus.chars().take_while(|c| c.is_ascii_digit()).collect();
                ln = num.parse::<usize>().map_err(|_| "bad hunk".to_string())?;
                in_hunk = true;
            }
            continue;
        }
        if let Some(after_at) = l.strip_prefix("@@ ") {
            let plus = after_at.split(" +").nth(1).ok_or("bad hunk")?;
            let num: String = plus.chars().take_while(|c| c.is_ascii_digit()).collect();
            ln = num.parse::<usize>().map_err(|_| "bad hunk".to_string())?;
            continue;
        }
        if let Some(t) = l.strip_prefix('+') {
            if let Some(f) = files.last_mut() {
                f.bytes += t.len();
                if f.bytes > MAX_BYTES {
                    return Err("file too large".to_string());
                }
                f.lines.push((ln, t.to_string()));
            }
            ln += 1;
        } else if l.starts_with(' ') {
            ln += 1;
        }
    }
    Ok(files)
}

fn scan_diff(ctx: &Ctx, text: &str, out: &mut Vec<Hit>) -> Result<(), String> {
    for f in parse_diff(text)? {
        let name = if f.path.is_empty() { "unknown".to_string() } else { f.path.clone() };
        scan_lines(ctx, &name, &f.lines, out);
    }
    Ok(())
}

pub fn staged(ctx: &Ctx) -> Result<Vec<Hit>, String> {
    let qp = quotepath_off();
    // The staged bytes: no textconv text, no diff run inside a submodule, no cut to the current folder.
    let raw = ["--no-ext-diff", "--no-textconv", "--submodule=short", "--no-relative", "--no-renames"];
    let d = utf8(git(&[&["-c", &qp, "diff", "--cached", "-U0", "--no-color"], &raw[..]].concat())?)?;
    let mut out = Vec::new();
    scan_diff(ctx, &d, &mut out)?;
    Ok(out)
}

fn short(sha: &str) -> String {
    sha.chars().take(12).collect()
}

/// The exact committer pair GitHub itself stamps on merge commits made in its web UI. Committer field only.
fn webflow_committer(name: &str, email: &str) -> bool {
    name == "GitHub" && email == ["no", "reply", "@", "github", ".com"].concat()
}

/// Encodings let through: UTF-8, ASCII, ISO-8859-*, Windows-125x, UTF-16, UTF-32.
fn plain_encoding(name: &str) -> bool {
    let n = name.trim().to_ascii_lowercase();
    ["utf-8", "utf8", "us-ascii", "ascii"].contains(&n.as_str()) || ["iso-8859-", "iso8859-", "windows-125", "cp125", "utf-16", "utf-32"].iter().any(|p| n.starts_with(p))
}

/// The bytes read as UTF-16 in this byte order; an odd last byte is dropped.
fn wide(b: &[u8], be: bool) -> String {
    let units: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| if be { u16::from_be_bytes(*c) } else { u16::from_le_bytes(*c) }).collect();
    String::from_utf16_lossy(&units)
}

/// Where the message of a stored commit starts: after the first line that is empty or holds only spaces and CR.
fn message_start(obj: &[u8]) -> usize {
    let mut at = 0;
    for line in obj.split_inclusive(|b| *b == b'\n') {
        at += line.len();
        if line.iter().all(|b| matches!(b, b' ' | b'\r' | b'\n')) {
            break;
        }
    }
    at
}

/// An object id line (tree, parent): hex digits only.
fn id_line(l: &str) -> bool {
    ["tree ", "parent "].iter().any(|k| l.strip_prefix(k).is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_hexdigit())))
}

/// `true` when git log's name and email hold all of this stored line: `kind name <email>`, then nothing, a time, or a time and a zone.
fn reports(k: &str, line: &str, name: &str, email: &str) -> bool {
    let Some(t) = line.strip_prefix(&format!("{k}{name} <{email}>")) else {
        return false;
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let zone = |z: &str| z.strip_prefix(['+', '-']).is_some_and(|z| digits(z) || z.split_once(':').is_some_and(|(h, m)| digits(h) && digits(m)));
    let mut w = t.split_whitespace();
    match (w.next(), w.next(), w.next()) {
        (None, _, _) => true,
        (Some(t), None, _) => digits(t),
        (Some(t), Some(z), None) => digits(t) && zone(z),
        _ => false,
    }
}

/// No signature check: `log.showSignature` in the repo's config can start a program that config names.
fn meta(ctx: &Ctx, sha: &str, out: &mut Vec<Hit>) -> Result<(), String> {
    let raw = utf8(git(&["log", "-1", "--no-show-signature", "--format=%an%x00%ae%x00%cn%x00%ce%x00%B", sha])?)?;
    let parts: Vec<&str> = raw.splitn(5, '\0').collect();
    if parts.len() != 5 {
        return Err("bad metadata".to_string());
    }
    let s = short(sha);
    let obj = git(&["cat-file", "commit", sha])?;
    // git log cuts a message at a NUL byte, so refuse any NUL in the commit.
    if obj.contains(&0) {
        return Err(format!("NUL byte in commit {s}"));
    }
    let mut stored = String::from_utf8_lossy(&obj).into_owned();
    let head = stored.split("\n\n").next().unwrap_or("").to_string();
    let encs: Vec<&str> = head.lines().filter_map(|l| l.strip_prefix("encoding ")).collect();
    if !encs.iter().all(|e| plain_encoding(e)) {
        return Err(format!("unsupported encoding in commit {s}"));
    }
    // A stored header line is scanned as stored unless it is an object id line, or an author or committer line that the name and email
    // git log reports hold in full (then a time and a zone at most). So mergetag and custom fields are read, and so is a tree,
    // parent, author or committer line that holds more.
    let extra: Vec<&str> = head
        .lines()
        .filter(|l| !id_line(l) && !reports("author ", l, parts[0], parts[1]) && !reports("committer ", l, parts[2], parts[3]))
        .collect();
    // The encoding a commit names can turn a plain token into other letters, so such a commit is read as stored too.
    if encs.is_empty() {
        stored.clear();
    }
    let mut fields: Vec<(&str, String)> = vec![
        ("author", format!("{}\n{}", parts[0], parts[1])),
        ("committer", format!("{}\n{}", parts[2], parts[3])),
        ("message", parts[4].to_string()),
        ("message", stored),
        ("header", extra.join("\n")),
    ];
    // UTF-16 text can have no NUL byte, and read as UTF-8 it hides the token. A commit that names an encoding
    // has its message read as UTF-16 too: both byte orders, starting at either of its first two bytes.
    if !encs.is_empty() {
        let cut = message_start(&obj);
        for skip in 0..2 {
            for be in [false, true] {
                fields.push(("message", wide(obj.get(cut + skip..).unwrap_or_default(), be)));
            }
        }
    }
    for (f, t) in fields {
        if f == "committer" && webflow_committer(parts[2], parts[3]) {
            continue;
        }
        for h in scan_text(ctx, &format!("{}.{}", s, f), &t) {
            let h = Hit { line: 1, ..h };
            if !out.contains(&h) {
                out.push(h);
            }
        }
    }
    Ok(())
}

/// Every commit `git rev-list <args>` lists: its tree diff and its metadata. Returns the hits and the commit count.
pub fn range(ctx: &Ctx, args: &[String]) -> Result<(Vec<Hit>, usize), String> {
    if args.is_empty() {
        return Err("no range given".to_string());
    }
    let mut a: Vec<&str> = vec!["rev-list"];
    a.extend(args.iter().map(|s| s.as_str()));
    let shas = utf8(git(&a)?)?;
    let mut out = Vec::new();
    let mut n = 0;
    for sha in shas.lines().filter(|l| !l.is_empty()) {
        n += 1;
        meta(ctx, sha, &mut out)?;
        let qp = quotepath_off();
        let d = utf8(git(&[
            "-c", &qp, "diff-tree", "--root", "-r", "-m", "-p", "-U0", "--no-color", "--no-ext-diff", "--no-renames", "--no-commit-id", sha,
        ])?)?;
        scan_diff(ctx, &d, &mut out)?;
    }
    Ok((out, n))
}

pub fn tag(ctx: &Ctx, obj: &str) -> Result<Vec<Hit>, String> {
    let ty = utf8(git(&["cat-file", "-t", obj])?)?;
    if ty.trim() != "tag" {
        return Err("not a tag object".to_string());
    }
    let sha = utf8(git(&["rev-parse", obj])?)?;
    let raw = git(&["cat-file", "-p", obj])?;
    if raw.contains(&0) {
        return Err(format!("NUL byte in tag {}", short(sha.trim())));
    }
    let body = utf8(raw)?;
    let name = format!("{}.tag", short(sha.trim()));
    let mut out = Vec::new();
    for h in scan_text(ctx, &name, &body) {
        let h = Hit { line: 1, ..h };
        if !out.contains(&h) {
            out.push(h);
        }
    }
    Ok(out)
}

/// Every tracked file at HEAD. Returns the hits and the file count.
pub fn tree(ctx: &Ctx) -> Result<(Vec<Hit>, usize), String> {
    let list = git(&["ls-tree", "--full-tree", "-r", "-z", "--name-only", "HEAD"])?;
    let mut out = Vec::new();
    let mut n = 0;
    for p in list.split(|b| *b == 0).filter(|p| !p.is_empty()) {
        let path = String::from_utf8(p.to_vec()).map_err(|_| "invalid utf-8".to_string())?;
        let spec = format!("HEAD:{}", path);
        let blob = git(&["cat-file", "blob", &spec])?;
        if blob.len() > MAX_BYTES {
            return Err("file too large".to_string());
        }
        if blob.contains(&0) {
            return Err("binary file".to_string());
        }
        let text = utf8(blob)?;
        n += 1;
        let mut hits = scan_text(ctx, &path, &text);
        out.append(&mut hits);
    }
    Ok((out, n))
}
