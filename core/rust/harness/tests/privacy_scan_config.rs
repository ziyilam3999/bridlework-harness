//! Git settings of a clone, and a commit's encoding header, that the privacy scan must not follow.
use std::path::{Path, PathBuf};
use std::process::Command;

const DENY: &str = "zzdenyzz";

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
    let o = at(dir, env!("CARGO_BIN_EXE_harness")).env("HARNESS_PRIVACY_LIST_SECRET", DENY).args(["privacy", "scan"]).args(args).output().unwrap();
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
