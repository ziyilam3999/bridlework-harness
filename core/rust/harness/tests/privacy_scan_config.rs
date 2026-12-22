//! Git settings and odd commit or tag objects the privacy scan must not follow or miss.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const DENY: &str = "zzdenyzz";
/// Two letters past U+00FF (U+4E1A U+4E3B): in UTF-16 they have no NUL byte.
const WIDE: &str = "\u{4E1A}\u{4E3B}";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Inherited names that can send a call to another repo, index, object store or config file.
fn at(dir: &Path, program: &str) -> Command {
    let mut c = Command::new(program);
    for k in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "GIT_OBJECT_DIRECTORY", "GIT_CONFIG"] {
        c.env_remove(k);
    }
    c.current_dir(dir);
    c
}

fn git(dir: &Path, args: &[&str]) -> String {
    let contact = ["user.email=1+t", "@", "users.", "noreply.example"].concat();
    let o = at(dir, "git").args(["-c", "user.name=Tester", "-c", &contact, "-c", "commit.gpgsign=false"]).args(args).output().unwrap();
    assert!(o.status.success(), "git failed: {args:?}");
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

fn repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q"]);
    for (k, v) in [("maintenance.auto", "false"), ("gc.auto", "0"), ("gc.autoDetach", "false")] {
        git(dir, &["config", k, v]);
    }
}

/// A repo with one clean commit, then a.txt with a deny token staged; `true` commits it too, with the token in the message.
fn fixture(name: &str, commit: bool) -> (Scratch, PathBuf) {
    let s = Scratch(std::env::temp_dir().join(format!("hpsc-{name}-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&s.0);
    let r = s.0.join("repo");
    repo(&r);
    git(&r, &["commit", "-q", "--allow-empty", "-m", "first"]);
    std::fs::write(r.join("a.txt"), format!("name {DENY}\n")).unwrap();
    git(&r, &["add", "a.txt"]);
    if commit {
        git(&r, &["commit", "-q", "-m", &format!("note {DENY}")]);
    }
    (s, r)
}

fn scan(dir: &Path, args: &[&str]) -> (i32, String, String) {
    scan_list(dir, DENY, args)
}

/// A scan with this deny list.
fn scan_list(dir: &Path, list: &str, args: &[&str]) -> (i32, String, String) {
    let o = at(dir, env!("CARGO_BIN_EXE_harness")).env("HARNESS_PRIVACY_LIST_SECRET", list).args(["privacy", "scan"]).args(args).output().unwrap();
    (o.status.code().unwrap(), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

/// A program that leaves the marker `ran` and prints a clean line.
fn program(s: &Scratch) -> (String, PathBuf) {
    let (p, marker) = (s.0.join("prog.sh"), s.0.join("ran"));
    std::fs::write(&p, format!("#!/bin/sh\ntouch '{}'\necho clean\n", marker.display())).unwrap();
    assert!(Command::new("chmod").arg("755").arg(&p).status().unwrap().success());
    (p.to_str().unwrap().to_string(), marker)
}

fn attribute(dir: &Path) {
    std::fs::write(dir.join(".git/info/attributes"), "*.txt diff=x\n").unwrap();
}

#[test]
fn a_textconv_program_hides_no_staged_token() {
    let (s, r) = fixture("textconv", false);
    let before = scan(&r, &["--staged"]);
    assert_eq!((before.0, before.1.as_str()), (1, "a.txt:1:deny-token\n"));
    let (prog, marker) = program(&s);
    git(&r, &["config", "diff.x.textconv", &prog]);
    attribute(&r);
    assert!(!git(&r, &["diff", "--cached"]).contains(DENY) && marker.exists(), "the plant is not live");
    std::fs::remove_file(&marker).unwrap();
    assert_eq!(scan(&r, &["--staged"]), before);
    assert!(!marker.exists(), "the scan started the textconv program");
}

#[test]
fn a_staged_scan_runs_no_diff_in_a_submodule() {
    let (s, r) = fixture("submodule", false);
    let sub = r.join("sub");
    repo(&sub);
    let mut tips = Vec::new();
    for body in ["one\n", "two\n"] {
        std::fs::write(sub.join("f.txt"), body).unwrap();
        git(&sub, &["add", "f.txt"]);
        git(&sub, &["commit", "-q", "-m", "sub"]);
        tips.push(format!("160000,{},sub", git(&sub, &["rev-parse", "HEAD"])));
    }
    git(&r, &["update-index", "--add", "--cacheinfo", &tips[0]]);
    git(&r, &["commit", "-q", "-m", "gitlink"]);
    git(&r, &["update-index", "--cacheinfo", &tips[1]]);
    let before = scan(&r, &["--staged"]);
    assert_eq!((before.0, before.1.as_str()), (0, ""));
    let (prog, marker) = program(&s);
    git(&sub, &["config", "diff.x.textconv", &prog]);
    attribute(&sub);
    git(&r, &["config", "diff.submodule", "diff"]);
    git(&r, &["diff", "--cached"]);
    assert!(marker.exists(), "the plant is not live");
    std::fs::remove_file(&marker).unwrap();
    assert_eq!(scan(&r, &["--staged"]), before);
    assert!(!marker.exists(), "the scan started the program of the submodule");
}

#[test]
fn a_scan_from_a_subfolder_reads_the_whole_repo() {
    let (_s, r) = fixture("relative", false);
    let before = scan(&r, &["--staged"]);
    git(&r, &["config", "diff.relative", "true"]);
    std::fs::create_dir(r.join("below")).unwrap();
    assert_eq!(git(&r.join("below"), &["diff", "--cached"]), "", "the setting is not live");
    assert_eq!((before.0, scan(&r.join("below"), &["--staged"])), (1, before));
    git(&r, &["commit", "-q", "-m", "second"]);
    let tree = scan(&r, &["--tree"]);
    assert_eq!((tree.0, scan(&r.join("below"), &["--tree"])), (1, tree));
}

#[test]
fn a_staged_scan_reads_the_index_and_not_a_work_file_of_the_same_stat() {
    for (key, value) in [("core.trustctime", "false"), ("core.checkStat", "minimal")] {
        let (_s, r) = fixture(key, false);
        let before = scan(&r, &["--staged"]);
        git(&r, &["config", key, value]);
        let put = |text: &str| {
            std::fs::write(r.join("a.txt"), text).unwrap();
            let f = std::fs::File::options().write(true).open(r.join("a.txt")).unwrap();
            f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000)).unwrap();
        };
        put(&format!("name {DENY}\n"));
        git(&r, &["add", "a.txt"]);
        // the work file gets a later change time
        std::thread::sleep(std::time::Duration::from_millis(1100));
        put("name cleanabc\n");
        assert!(!git(&r, &["diff", "--cached"]).contains(DENY), "{key}: the plant is not live");
        assert_eq!((before.0, scan(&r, &["--staged"])), (1, before), "{key}");
    }
}

#[test]
fn a_range_scan_reads_a_message_under_a_foreign_encoding_header() {
    let (_s, r) = fixture("header", false);
    git(&r, &["-c", "i18n.commitEncoding=UTF-16LE", "commit", "-q", "-m", &format!("note {DENY}")]);
    assert!(!git(&r, &["log", "-1", "--format=%B"]).contains(DENY), "the plant is not live");
    let after = scan(&r, &["--range", "HEAD"]);
    let labels = (after.1.contains(".message:1:deny-token"), after.1.contains("a.txt:1:deny-token"));
    assert_eq!((after.0, after.1.lines().count(), labels), (1, 2, (true, true)), "{after:?}");
}

#[test]
fn a_range_or_tree_scan_reads_the_stored_commit() {
    for plant in ["encoding", "replace", "graft"] {
        let (_s, r) = fixture(plant, true);
        let before = (scan(&r, &["--range", "HEAD"]), scan(&r, &["--tree"]));
        let hits = (before.0 .1.lines().count(), before.1 .1.lines().count());
        assert_eq!((before.0 .0, before.1 .0, hits), (1, 1, (2, 1)), "{:?}", before);
        let empty = git(&r, &["rev-parse", "HEAD~1^{tree}"]);
        let clean = git(&r, &["commit-tree", "-m", "clean", &empty]);
        match plant {
            "encoding" => drop(git(&r, &["config", "i18n.logOutputEncoding", "UTF-16LE"])),
            "replace" => drop(git(&r, &["replace", "HEAD", &clean])),
            _ => {
                git(&r, &["commit", "-q", "--allow-empty", "-m", "third"]);
                std::fs::write(r.join(".git/info/grafts"), git(&r, &["rev-parse", "HEAD"])).unwrap();
            }
        }
        assert!(!git(&r, &["log", "--format=%B"]).contains(DENY), "{plant}: the plant is not live");
        let after = (scan(&r, &["--range", "HEAD"]), scan(&r, &["--tree"]));
        assert_eq!((after.0 .0, &after.0 .1, &after.1), (1, &before.0 .1, &before.1), "{plant}");
    }
}

#[test]
fn the_scan_starts_no_fsmonitor_program() {
    let (s, r) = fixture("fsmonitor", true);
    let (prog, marker) = program(&s);
    git(&r, &["config", "core.fsmonitor", &prog]);
    git(&r, &["status", "--porcelain"]);
    assert!(marker.exists(), "the plant is not live");
    std::fs::remove_file(&marker).unwrap();
    for args in [&["--staged"][..], &["--range", "HEAD"]] {
        scan(&r, args);
        assert!(!marker.exists(), "{args:?} started the fsmonitor program");
    }
}

#[test]
fn a_scan_names_the_file_under_any_diff_prefix_setting() {
    let sets: [(&str, &[(&str, &str)]); 3] = [
        ("noprefix", &[("diff.noprefix", "true")]),
        ("mnemonic", &[("diff.mnemonicPrefix", "true")]),
        ("custom", &[("diff.srcPrefix", "Q/"), ("diff.dstPrefix", "Z/")]),
    ];
    for (name, set) in sets {
        let (_s, r) = fixture(name, false);
        git(&r, &["commit", "-q", "-m", "second"]);
        for (key, value) in set {
            git(&r, &["config", key, value]);
        }
        std::fs::write(r.join("b.txt"), format!("note {DENY}\n")).unwrap();
        git(&r, &["add", "b.txt"]);
        let plain = git(&r, &["diff", "--cached"]);
        assert!(name == "custom" || !plain.contains("+++ b/b.txt"), "{name}: the setting is not live");
        assert_eq!(scan(&r, &["--staged"]), (1, "b.txt:1:deny-token\n".to_string(), String::new()), "{name}: {plain}");
    }
}

/// Writes these bytes as an object with hash-object --literally; returns its id.
fn raw_object(dir: &Path, ty: &str, body: &[u8]) -> String {
    let mut c = at(dir, "git").args(["hash-object", "-t", ty, "-w", "--literally", "--stdin"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    c.stdin.take().unwrap().write_all(body).unwrap();
    String::from_utf8(c.wait_with_output().unwrap().stdout).unwrap().trim().to_string()
}

/// A commit: its tree line, then this header text and one newline, then these message bytes (end the header in a newline for a
/// blank line); `damaged` points at it.
fn raw_commit_after_tree(dir: &Path, header: &str, msg: &[u8]) -> String {
    let mut body = format!("tree {}\n{header}\n", git(dir, &["rev-parse", "HEAD^{tree}"])).into_bytes();
    body.extend_from_slice(msg);
    let id = raw_object(dir, "commit", &body);
    git(dir, &["update-ref", "refs/heads/damaged", &id]);
    id
}

/// A commit with this header text (each line ends in a newline) after its author and committer lines, and message bytes.
fn raw_commit(dir: &Path, header: &str, msg: &[u8]) -> String {
    let who = ["Tester <1+t", "@", "users.noreply.example> 1 +0000"].concat();
    raw_commit_after_tree(dir, &format!("author {who}\ncommitter {who}\n{header}"), msg)
}

/// The text in UTF-16, in this byte order.
fn utf16(text: &str, be: bool) -> Vec<u8> {
    text.encode_utf16().flat_map(|u| if be { u.to_be_bytes() } else { u.to_le_bytes() }).collect()
}

fn refused(out: &(i32, String, String), why: &str, id: &str) -> bool {
    *out == (2, String::new(), format!("harness: error: {why} {}\n", &id[..12]))
}

#[test]
fn a_range_scan_refuses_a_commit_with_a_nul_byte() {
    let (_s, r) = fixture("nul", false);
    raw_commit(&r, "", format!("note {DENY}\n").as_bytes());
    let plain = scan(&r, &["--range", "damaged"]);
    assert_eq!((plain.0, plain.1.contains(".message:1:deny-token")), (1, true), "{plain:?}");
    let cases = [
        ("", format!("before\0 {DENY} after\n").into_bytes()),
        ("encoding UTF-16LE\n", utf16(&format!("note {DENY}\n"), false)),
        (&format!("x-extra a\0 {DENY}\n"), b"clean\n".to_vec()),
        // UTF-32 letters hold a NUL byte.
        ("encoding UTF-32LE\n", WIDE.chars().flat_map(|c| (c as u32).to_le_bytes()).collect()),
    ];
    for (header, msg) in cases {
        let id = raw_commit(&r, header, &msg);
        let after = scan(&r, &["--range", "damaged"]);
        assert!(refused(&after, "NUL byte in commit", &id), "{header:?}: {after:?}");
    }
}

#[test]
fn a_range_scan_refuses_an_encoding_that_hides_a_token() {
    let (_s, r) = fixture("enc", false);
    let ebcdic = [0xA9, 0xA9, 0x84, 0x85, 0x95, 0xA8, 0xA9, 0xA9, 0x15];
    let cases = [("encoding UTF-7\n", b"note +AHoAegBkAGUAbgB5AHoAeg-\n".to_vec()), ("encoding IBM037\n", ebcdic.to_vec()), ("encoding UTF-16LE\nencoding UTF-7\n", b"clean\n".to_vec()),
        ("encoding UCS-2\n", b"clean\n".to_vec()),
        ("encoding ISO646-DE\n", b"clean\n".to_vec()),
        ("encoding latin11\n", b"clean\n".to_vec()),
        ("encoding latin1x\n", b"clean\n".to_vec()),
        ("encoding \n", b"clean\n".to_vec()),
    ];
    for (header, msg) in cases {
        let id = raw_commit(&r, header, &msg);
        let after = scan(&r, &["--range", "damaged"]);
        assert!(refused(&after, "unsupported encoding in commit", &id), "{header:?}: {after:?}");
    }
    let names = ["ISO-8859-1", "iso8859-15", "ISO_8859-2", "windows-1252", "cp1252", "US-ASCII", "ascii", "ANSI_X3.4-1968", "utf8", "latin-1", "LATIN1", "latin1 ", " latin1"];
    for label in names.map(String::from).into_iter().chain((1..=10).map(|n| format!("latin{n}"))) {
        let id = raw_commit(&r, &format!("encoding {label}\n"), format!("note {DENY}\n").as_bytes());
        let after = scan(&r, &["--range", "damaged"]);
        assert_eq!((after.0, after.1.contains(".message:1:deny-token")), (1, true), "{label} {id}: {after:?}");
    }
}

#[test]
fn a_range_scan_reads_the_header_lines_of_a_commit() {
    let cases = ["x-extra {T}\n", "x-sig first\n  second {T}\n", "encoding UTF-8\nx-extra {T}\n", "mergetag object abc\n type commit\n \n note {T}\n"];
    for header in cases {
        let (_s, r) = fixture("hdr", false);
        raw_commit(&r, &header.replace("{T}", DENY), b"clean\n");
        let after = scan(&r, &["--range", "damaged"]);
        assert_eq!((after.0, after.1.contains(".header:1:deny-token")), (1, true), "{header:?}: {after:?}");
    }
    // A token only in the one author line and the one committer line stays in those two fields.
    let (_s, r) = fixture("hdr", false);
    let who = format!("{DENY} <1+t{}users.noreply.example> 1 +0000", "@");
    let id = raw_commit_after_tree(&r, &format!("author {who}\ncommitter {who}"), b"clean\n");
    let after = scan(&r, &["--range", "damaged"]);
    let id = &id[..12];
    assert_eq!(after.1.lines().collect::<Vec<_>>(), [format!("{id}.author:1:deny-token"), format!("{id}.committer:1:deny-token")], "{after:?}");
    assert_eq!(after.0, 1);
}

#[test]
fn a_tag_scan_refuses_a_tag_with_a_nul_byte() {
    let (_s, r) = fixture("tag", false);
    let who = ["Tester <1+t", "@", "users.noreply.example> 1 +0000"].concat();
    let head = format!("object {}\ntype commit\ntag t\ntagger {who}\n\n", git(&r, &["rev-parse", "HEAD"]));
    let plain = raw_object(&r, "tag", format!("{head}note {DENY}\n").as_bytes());
    let out = scan(&r, &["--tag", &plain]);
    assert_eq!((out.0, out.1.contains(".tag:1:deny-token")), (1, true), "{out:?}");
    // A NUL byte in a header line, in UTF-16LE text, in UTF-32 text (whose letters hold NUL bytes), and before the token.
    let hdr = head.trim_end_matches('\n');
    let wide32: Vec<u8> = WIDE.chars().flat_map(|c| (c as u32).to_le_bytes()).collect();
    let cases = [
        (format!("{hdr}\nx-extra a\0 {DENY}\n\nclean\n").into_bytes()),
        ([head.as_bytes(), &utf16(&format!("note {DENY}\n"), false)].concat()),
        ([head.as_bytes(), &wide32].concat()),
        ([head.as_bytes(), format!("before\0 {DENY}\n").as_bytes()].concat()),
    ];
    for body in cases {
        let id = raw_object(&r, "tag", &body);
        let out = scan(&r, &["--tag", &id]);
        assert!(refused(&out, "NUL byte in tag", &id), "{out:?}");
    }
}

#[test]
fn a_range_scan_reads_a_message_that_is_odd_but_has_no_nul() {
    let cases: [(&str, String, i32); 6] = [
        ("", format!("note {DENY}"), 1),
        ("", format!("note {DENY}\r\n"), 1),
        ("", format!("\n\n  \nnote {DENY}\n"), 1),
        ("extra-field x\n", format!("note {DENY}\n"), 1),
        ("", String::new(), 0),
        ("encoding UTF-16LE\n", String::new(), 0),
    ];
    for (header, msg, code) in cases {
        let (_s, r) = fixture("odd", false);
        raw_commit(&r, header, msg.as_bytes());
        let after = scan(&r, &["--range", "damaged"]);
        assert_eq!((after.0, after.1.contains(".message:1:deny-token") || code == 0), (code, true), "{header:?} {msg:?}: {after:?}");
    }
}

#[test]
fn a_range_scan_reads_a_wide_message_under_an_encoding_header() {
    // These letters in UTF-16 have no NUL byte, and read as UTF-8 they hide the token.
    let (_s, r) = fixture("wide", false);
    for (tok, be) in [(WIDE, false), (WIDE, true), ("\u{0416}\u{0416}", false), ("\u{0416}\u{0416}", true)] {
        // (encoding named, a stray byte before the text, one after it, a byte order mark first)
        for (label, lead, tail, bom) in [
            ("UTF-16LE", false, false, false),
            ("UTF-16BE", false, false, false),
            ("UTF-16", false, false, false),
            ("utf-16le", false, false, false),
            ("ISO-8859-1", false, false, false),
            ("UTF-32", false, false, false),
            ("utf16", false, false, false),
            ("utf32", false, false, false),
            ("UTF16LE", false, false, false),
            ("UTF-8", false, false, false),
            ("UTF-16LE", true, false, false),
            ("UTF-16LE", false, true, false),
            ("UTF-16LE", true, true, false),
            ("UTF-16", false, false, true),
        ] {
            let mut msg = utf16(tok, be);
            if bom {
                msg.splice(0..0, if be { [0xFE, 0xFF] } else { [0xFF, 0xFE] });
            }
            if lead {
                msg.insert(0, b'x');
            }
            if tail {
                msg.push(b'x');
            }
            assert!(!msg.contains(&0), "{label}: the plant has a NUL byte");
            let id = raw_commit(&r, &format!("encoding {label}\n"), &msg);
            let after = scan_list(&r, tok, &["--range", "damaged"]);
            assert_eq!((after.0, after.1.contains(".message:1:deny-token")), (1, true), "{label} be={be} lead={lead} tail={tail} bom={bom} {id}: {after:?}");
        }
    }
    // A blank line that holds a CR or a space, or header lines that end in CR, leave the stored commit with no "\n\n".
    // The wide text is read all the same.
    let who = ["Tester <1+t", "@", "users.noreply.example> 1 +0000"].concat();
    let enc = format!("author {who}\ncommitter {who}\nencoding UTF-16LE");
    let crlf = format!("author {who}\r\ncommitter {who}\r\nencoding UTF-16LE");
    for (header, gap, tail) in [(enc.as_str(), b"\r\n".to_vec(), false), (enc.as_str(), b" \n".to_vec(), false), (enc.as_str(), b"\r\r\n".to_vec(), false), (enc.as_str(), b" \r\n".to_vec(), false), (enc.as_str(), b"\t\n".to_vec(), false), (enc.as_str(), b"\x0c\n".to_vec(), false), (enc.as_str(), b"".to_vec(), false), (enc.as_str(), b"\r\n".to_vec(), true), (crlf.as_str(), b"\r\n".to_vec(), false)] {
        let mut msg = gap;
        msg.extend(utf16(WIDE, false));
        if tail {
            msg.push(b'\n');
        }
        let id = raw_commit_after_tree(&r, header, &msg);
        let after = scan_list(&r, WIDE, &["--range", "damaged"]);
        assert_eq!((after.0, after.1.contains(".message:1:deny-token")), (1, true), "{header:?} {msg:?} {id}: {after:?}");
    }
    // The read starts at byte 0: it finds the first four bytes ("tree" is U+7274 U+6565) and wide letters in an author name.
    let named = who.replace("Tester", std::str::from_utf8(&utf16(WIDE, false)).unwrap());
    raw_commit_after_tree(&r, &format!("author {named}\ncommitter {who}\nencoding UTF-16LE"), b"\nclean\n");
    for tok in ["\u{7274}\u{6565}", WIDE] {
        let after = scan_list(&r, tok, &["--range", "damaged"]);
        assert_eq!((after.0, after.1.contains(".message:1:deny-token")), (1, true), "{tok:?}: {after:?}");
    }
    // With no encoding line the message is not read as UTF-16.
    raw_commit(&r, "", &utf16(WIDE, false));
    assert_eq!(scan_list(&r, WIDE, &["--range", "damaged"]).0, 0);
    // The token between other wide letters is read too, and those letters alone are clean.
    let pad = "\u{5907}\u{6CE8}";
    let id = raw_commit(&r, "encoding UTF-16LE\n", &utf16(&format!("{pad}{WIDE}{pad}"), false));
    let after = scan_list(&r, WIDE, &["--range", "damaged"]);
    assert_eq!((after.0, after.1.contains(".message:1:deny-token")), (1, true), "{id}: {after:?}");
    raw_commit(&r, "encoding UTF-16LE\n", &utf16(&format!("{pad}{pad}"), false));
    let clean = scan_list(&r, WIDE, &["--range", "damaged"]);
    assert_eq!((clean.0, clean.1.as_str()), (0, ""), "{clean:?}");
}

#[test]
fn a_range_scan_reads_header_lines_git_log_does_not_report() {
    // git log reports one author and one committer line, the last of each, by name and email. A tree or parent line that is not hex, or an author or committer line git log does not report in full, is read in the header field.
    let (_s, r) = fixture("lines", false);
    let mail = ["1+t", "@", "users.noreply.example"].concat();
    let who = format!("Tester <{mail}> 1 +0000");
    let token = format!("zzdenyzz <{mail}> 1 +0000");
    let web = ["GitHub <no", "reply", "@", "github", ".com"].concat();
    // (header lines after the tree line, the field that reports the token)
    let cases = [
        (format!("author {token}\nauthor {who}\ncommitter {who}"), "header"),
        (format!("author {who}\nauthor {token}\nauthor {who}\ncommitter {who}"), "header"),
        (format!("author {who}\nauthor {token}\ncommitter {who}"), "author"),
        (format!("author {who}\ncommitter {token}\ncommitter {who}"), "header"),
        (format!("author {who}\ncommitter {token}\ncommitter {web} 1 +0000"), "header"),
        (format!("author {who}\ncommitter {who}\ncommitter {token}"), "committer"),
        (format!("author Tester <{mail}> zzdenyzz\ncommitter {who}"), "header"),
        (format!("author Tester <{mail}> zzdenyzz 1 +0000\ncommitter {who}"), "header"),
        (format!("author Tester <{mail}> zzdenyzz +0000\ncommitter {who}"), "header"),
        (format!("author Tester <{mail}> 1 zzdenyzz\ncommitter {who}"), "header"),
        (format!("author Tester <{mail}> 1 +0000 zzdenyzz\ncommitter {who}"), "header"),
        (format!("author {who}\ncommitter {web} 1 +0000 zzdenyzz"), "header"),
        (format!("author {who}\ncommitter {who}\ntree zzdenyzz"), "header"),
        (format!("author {who}\ncommitter {who}\nparent zzdenyzz"), "header"),
    ];
    for (header, label) in cases {
        let id = raw_commit_after_tree(&r, &header, b"clean\n");
        let after = scan(&r, &["--range", "damaged"]);
        assert_eq!((after.0, after.1.contains(&format!(".{label}:1:deny-token"))), (1, true), "{header:?}{id}: {after:?}");
    }
    // Neither of these author lines holds a token, so the scan passes.
    for header in [format!("author Tester <{mail}>\ncommitter {who}"), format!("author Tester  <{mail}> 1 +0000\ncommitter {who}")] {
        raw_commit_after_tree(&r, &header, b"clean\n");
        let after = scan(&r, &["--range", "damaged"]);
        assert_eq!(after, (0, String::new(), "scanned_commits=1\n".to_string()), "{header:?}");
    }
}

#[test]
fn a_range_scan_reads_a_wide_message_after_header_letters_that_are_no_valid_utf16() {
    // A name with U+0630 (bytes D8 B0) gives a lone surrogate unit in the big-endian read from byte 1; the wide text after it is read all the same.
    let (_s, r) = fixture("stray", false);
    let mail = ["1+t", "@", "users.noreply.example"].concat();
    for pad in ["", "x"] {
        let header = format!("author \u{0630}{pad} <{mail}> 1 +0000\ncommitter Tester <{mail}> 1 +0000\nencoding UTF-16LE");
        for be in [false, true] {
            let mut msg = b"\n\n".to_vec();
            msg.extend(utf16(WIDE, be));
            let id = raw_commit_after_tree(&r, &header, &msg);
            let after = scan_list(&r, WIDE, &["--range", "damaged"]);
            assert_eq!((after.0, after.1.contains(".message:1:deny-token")), (1, true), "pad={pad:?} be={be} {id}: {after:?}");
        }
    }
}
