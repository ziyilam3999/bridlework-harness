//! `harness session packet-resume`: the real binary on a made-up repo and made-up packets.
#![cfg(unix)]
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_harness");
const SID: &str = "11111111-2222-4333-8444-555555555555";
const FIELDS: &str = "objective focus_groups active_tickets acceptance_criteria completed_work decisions constraints blockers do_not_repeat wiki_pages controls git_state verification review_status main_plan next_action";
const USAGE: &str = "usage: harness session packet-resume --packet <abs file> --repo <abs dir>";
const GS: &str = "git_state: needs one head=<40 hex> word and one tree=clean word";
const VF: &str = "verification: needs one at=<40 hex> word and one result=pass or result=fail word";
const FILTER: &str = "repo: the repo's git config sets a filter or a conditional include, so git could run a program named there";
type Answer = (Option<i32>, String, String);

struct Case { dir: PathBuf, c1: String, c2: String }
impl Case {
    /// A repo with two commits (HEAD is the second), an empty home, a folder to run from.
    fn new(tag: &str) -> Case {
        let dir = std::env::temp_dir().join(format!("packet-resume-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for d in ["home", "repo", "cwd", "out"] { fs::create_dir_all(dir.join(d)).unwrap(); }
        let mut c = Case { dir, c1: String::new(), c2: String::new() };
        c.init("repo");
        for (n, text) in [("c1", "one"), ("c2", "two")] {
            fs::write(c.p("repo/a.txt"), text).unwrap();
            c.git(&["add", "a.txt"]);
            c.git(&["commit", "-q", "-m", n]);
            let sha = c.git(&["rev-parse", "HEAD"]);
            if n == "c1" { c.c1 = sha } else { c.c2 = sha }
        }
        c
    }
    fn p(&self, name: &str) -> String { self.dir.join(name).to_str().unwrap().to_string() }
    fn init(&self, sub: &str) { self.git_in(sub, &["init", "-q"]); for (k, v) in [("maintenance.auto", "false"), ("gc.auto", "0"), ("gc.autoDetach", "false")] { self.git_in(sub, &["config", k, v]); } }
    fn git(&self, args: &[&str]) -> String { self.git_in("repo", args) }
    fn git_in(&self, sub: &str, args: &[&str]) -> String {
        let who = format!("user.email=t{}scratch", '@');
        let o = Command::new("git").arg("-C").arg(self.p(sub)).args(["-c", "core.hooksPath=/dev/null", "-c", "user.name=t", "-c", &who, "-c", "commit.gpgsign=false"]).args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1").output().unwrap();
        assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }
    /// The words of a packet that fit the repo as it is.
    fn fit(&self) -> (String, String) { (format!("on main head={} tree=clean", self.c2), format!("cargo test at={} result=pass", self.c2)) }
    /// Writes `<dir>/<name>`: 16 fields of `x`, but for the three given.
    fn packet(&self, name: &str, state: &str, check: &str, next: &str) -> String {
        let rows: Vec<String> = FIELDS.split(' ').map(|f| {
            let v = match f { "git_state" => state, "verification" => check, "next_action" => next, _ => "x" };
            format!("\"{f}\":\"{v}\"")
        }).collect();
        fs::write(self.p(name), format!("{{\"v\":1,{}}}", rows.join(","))).unwrap();
        self.p(name)
    }
    fn run(&self, args: &[&str]) -> Answer {
        let o = Command::new(BIN).args(["session", "packet-resume"]).args(args).current_dir(self.p("cwd")).env("HOME", self.p("home")).output().unwrap();
        (o.status.code(), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
    }
    fn resume(&self, packet: &str) -> Answer { self.run(&["--packet", packet, "--repo", &self.p("repo")]) }
    fn prog(&self) -> String {
        fs::write(self.p("prog"), format!("#!/bin/sh\ntouch '{}'\n", self.p("ran"))).unwrap();
        fs::set_permissions(self.p("prog"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        self.p("prog")
    }
    /// The `.git` folder's time of change and the index bytes: a status that refreshes the index changes one of them.
    fn snapshot(&self) -> (std::time::SystemTime, Vec<u8>) { (fs::metadata(self.p("repo/.git")).unwrap().modified().unwrap(), fs::read(self.p("repo/.git/index")).unwrap()) }
}
impl Drop for Case {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.dir); }
}
fn refused(why: &str) -> Answer { (Some(3), String::new(), format!("harness: packet-resume refused: {why}\n")) }
fn off(reason: &str) -> Answer { (Some(10), format!("resume ok=no reason={reason}\n"), String::new()) }

#[test]
fn a_fresh_run_reaches_the_next_action_the_packet_was_written_with() {
    let c = Case::new("same");
    let (state, check) = c.fit();
    let (log, tr) = (c.p("log"), c.p(&format!("{SID}.jsonl")));
    fs::write(&log, format!("{{\"v\":2,\"kind\":\"session_started\",\"ts_ms\":1795190400000,\"session_id\":\"{SID}\",\"source\":\"hook\"}}\n")).unwrap();
    let usage = "{\"input_tokens\":250000,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0,\"output_tokens\":1}";
    fs::write(&tr, format!("{{\"type\":\"assistant\",\"message\":{{\"id\":\"m1\",\"usage\":{usage}}}}}\n")).unwrap();
    for next in ["Run the 3 tests of ticket t-9, then merge.", "none", "  next_action=a  b=c  "] {
        let draft = c.packet("draft", &state, &check, next);
        let w = Command::new(BIN).args(["session", "packet-write", "--draft", &draft, "--out-dir", &c.p("out"), "--log", &log, "--session-id", SID, "--transcript", &tr, "--utc-offset", "+08:00", "--now-ms", "1795276800000"]).output().unwrap();
        assert_eq!(w.status.code(), Some(10));
        let packet = c.p(&format!("out/{SID}.json"));
        fs::write(c.p("repo/a.txt"), "two").unwrap(); // same bytes, new time: a status would refresh the index
        let (before, snap) = (fs::read(&packet).unwrap(), c.snapshot());
        assert_eq!(c.resume(&packet), (Some(0), format!("resume ok=yes next_action={next}\n"), String::new()), "{next:?}");
        assert_eq!((fs::read(&packet).unwrap(), c.snapshot()), (before, snap), "the run wrote nothing");
        fs::remove_file(&packet).unwrap();
    }
}

#[test]
fn a_repo_off_the_packet_is_10_and_says_why_but_not_the_next_action() {
    let c = Case::new("off");
    let (c1, c2) = (c.c1.clone(), c.c2.clone());
    let run = |head: &str, at: &str, result: &str| {
        let p = c.packet("p", &format!("head={head} tree=clean"), &format!("at={at} result={result}"), "SECRET-NEXT");
        c.resume(&p)
    };
    // Each reason alone, then together.
    assert_eq!(run(&c1, &c2, "pass"), off("head"));
    assert_eq!(run(&c2, &c1, "pass"), off("verification"));
    assert_eq!(run(&c2, &c2, "fail"), off("verification"));
    c.git(&["config", "status.showUntrackedFiles", "no"]);
    fs::write(c.p("repo/new.txt"), "x").unwrap();
    assert_eq!(run(&c2, &c2, "pass"), off("tree"));
    assert_eq!(run(&c1, &c2, "pass"), off("head,tree"));
    assert_eq!(run(&c2, &c2, "fail"), off("tree,verification"));
    assert_eq!(run(&c1, &c1, "pass"), off("head,tree,verification"));
    fs::remove_file(c.p("repo/new.txt")).unwrap();
    assert_eq!(run(&c1, &c1, "pass"), off("head,verification"));
    fs::write(c.p("repo/a.txt"), "three").unwrap();
    assert_eq!(run(&c2, &c2, "pass"), off("tree"));
    c.git(&["add", "a.txt"]);
    assert_eq!(run(&c2, &c2, "pass"), off("tree"));
}

#[test]
fn a_packet_that_cannot_be_judged_is_refused_and_the_words_must_be_single() {
    let c = Case::new("words");
    let (c1, c2) = (c.c1.clone(), c.c2.clone());
    let (ok_state, ok_check) = c.fit();
    for state in ["tree=clean".to_string(), format!("head={c2}"), format!("head={c2} head={c1} tree=clean"), format!("head={c2} tree=clean tree=clean"), format!("head={c2} tree=dirty"),
        format!("head={} tree=clean", c2.to_uppercase()), format!("head={} tree=clean", &c2[..39]), format!("xhead={c2} tree=clean"), format!("head= {c2} tree=clean")] {
        assert_eq!(c.resume(&c.packet("p", &state, &ok_check, "n")), refused(GS), "{state}");
    }
    for check in ["result=pass".to_string(), format!("at={c2}"), format!("at={c2} result=maybe"), format!("at={c2} result=pass result=pass"), format!("at={c2} at={c2} result=pass"), format!("at={} result=pass", &c2[..8]), format!("xat={c2} result=pass")] {
        assert_eq!(c.resume(&c.packet("p", &ok_state, &check, "n")), refused(VF), "{check}");
    }
    std::os::unix::fs::symlink(c.packet("p", &ok_state, &ok_check, "n"), c.p("link")).unwrap();
    assert_eq!(c.resume(&c.p("link")), refused("packet: the file is a symbolic link"));
    assert_eq!(c.resume(&c.p("nofile")), refused("packet: the file cannot be opened: entity not found"));
}

#[test]
fn the_checks_run_in_order_and_the_earlier_one_answers_when_two_fail() {
    let c = Case::new("order");
    let (ok_state, ok_check) = c.fit();
    let good = c.packet("good", &ok_state, &ok_check, "n");
    let repo = c.p("repo");
    // The call, before the packet: a relative repo and a packet that is not there.
    let usage = (Some(2), String::new(), format!("{USAGE}\n"));
    for args in [vec!["--packet", "gone", "--repo", &repo], vec!["--packet", &good, "--repo", "repo"], vec!["--repo", &repo, "--packet", &good], vec!["--packet", &good], vec![], vec!["--packet", "/gone/", "--repo", &repo], vec!["--packet", &good, "--repo", &repo, "--x"]] {
        assert_eq!(c.run(&args), usage, "{args:?}");
    }
    assert!(String::from_utf8_lossy(&Command::new(BIN).arg("session").output().unwrap().stderr).contains(&USAGE["usage: harness ".len()..]), "the verb is in the session usage");
    // The packet whole, before its words: a blank field and no head.
    let blank = fs::read_to_string(c.packet("a", "tree=clean", "x", "n")).unwrap().replace("\"objective\":\"x\"", "\"objective\":\"\"");
    fs::write(c.p("a"), blank).unwrap();
    assert_eq!(c.resume(&c.p("a")), refused("packet: not filled: objective"));
    assert_eq!(c.resume(&c.packet("b", "tree=clean", "x", "n")), refused(GS));
    // The words, before the repo: both bad, the repo is not there.
    assert_eq!(c.run(&["--packet", &c.packet("b", "x", "x", "n"), "--repo", &c.p("gone")]), refused(GS));
    assert_eq!(c.run(&["--packet", &c.packet("b", &ok_state, "x", "n"), "--repo", &c.p("gone")]), refused(VF));
    assert_eq!(c.run(&["--packet", &good, "--repo", &c.p("gone")]), refused("repo: cannot be read"));
    // The repo: a filter before the top (a sub folder of a repo with a filter), the top before HEAD (a sub folder of a repo with no commit), HEAD before the tree.
    fs::create_dir_all(c.p("repo/sub")).unwrap();
    let sub = c.p("repo/sub");
    c.git(&["config", "filter.x.clean", "cat"]);
    assert_eq!(c.run(&["--packet", &good, "--repo", &sub]), refused(FILTER));
    c.git(&["config", "--unset", "filter.x.clean"]);
    assert_eq!(c.run(&["--packet", &good, "--repo", &sub]), refused("repo: not the top of a git work tree"));
    let fresh = c.p("fresh");
    fs::create_dir_all(format!("{fresh}/sub")).unwrap();
    c.init("fresh");
    fs::write(c.p("fresh/new.txt"), "x").unwrap();
    assert_eq!(c.run(&["--packet", &good, "--repo", &format!("{fresh}/sub")]), refused("repo: not the top of a git work tree"));
    assert_eq!(c.run(&["--packet", &good, "--repo", &fresh]), refused("repo: HEAD cannot be read"));
    fs::write(c.p("fresh/.git/index"), "garbage").unwrap();
    assert_eq!(c.run(&["--packet", &good, "--repo", &fresh]), refused("repo: HEAD cannot be read"));
    // A tree that cannot be read.
    fs::write(c.p("repo/.git/index"), "garbage").unwrap();
    assert_eq!(c.resume(&good), refused("repo: the tree cannot be read"));
}

#[test]
fn a_planted_filter_hook_or_include_starts_no_program() {
    for (key, value, why) in [("filter.x.clean", "RUN", FILTER), ("filter.x.smudge", "RUN", FILTER), ("includeIf.gitdir:/never/.path", "none", FILTER),
        ("hook.x.command", "RUN", "repo: the repo's git config has a hook.<name> section, so git could run a program named there; git config --list --show-origin, run in the same repo or tree, shows the file to remove it from")] {
        let c = Case::new("filter");
        let (state, check) = c.fit();
        fs::write(c.p("repo/.git/info/attributes"), "* filter=x\n").unwrap();
        c.git(&["config", key, &if value == "RUN" { c.prog() } else { value.to_string() }]);
        fs::write(c.p("repo/a.txt"), "changed").unwrap();
        assert_eq!(c.resume(&c.packet("p", &state, &check, "n")), refused(why), "{key}");
        assert!(!Path::new(&c.p("ran")).exists(), "{key}: git ran the program");
    }
    // More repo states.
    let c = Case::new("unseen");
    let (state, check) = c.fit();
    let p = c.packet("p", &state, &check, "n");
    for args in [vec!["--assume-unchanged", "a.txt"], vec!["--skip-worktree", "a.txt"], vec!["--add", "--cacheinfo", &format!("160000,{},sm", c.c1)]] {
        c.git(&["read-tree", "HEAD"]);
        c.git(&[vec!["update-index"], args.clone()].concat());
        assert_eq!(c.resume(&p), refused("repo: a submodule, or a file git is told not to look at"), "{args:?}");
    }
    c.git(&["replace", &c.c2, &c.c1]);
    c.git(&["read-tree", "HEAD"]);
    fs::write(c.p("repo/a.txt"), "one").unwrap();
    assert_eq!(c.resume(&p), off("tree"));
    for (k, v) in [("core.repositoryformatversion", "1"), ("extensions.partialClone", "origin"), ("remote.origin.promisor", "true"), ("remote.origin.url", &c.p("out")), ("remote.origin.uploadpack", &c.prog())] { c.git(&["config", k, v]); }
    let tree = c.git(&["--no-replace-objects", "rev-parse", "HEAD^{tree}"]);
    fs::remove_file(c.p(&format!("repo/.git/objects/{}/{}", &tree[..2], &tree[2..]))).unwrap();
    assert_eq!(c.resume(&p), refused("repo: the tree cannot be read"));
    assert!(!Path::new(&c.p("ran")).exists(), "git ran the upload program");
    c.git(&["update-index", "--assume-unchanged", "a.txt"]); assert_eq!(c.resume(&p), refused("repo: a submodule, or a file git is told not to look at"), "the index list is asked ahead of the tree");
}

#[test]
fn a_linked_work_tree_is_a_repo_of_its_own() {
    let c = Case::new("linked");
    let tree = c.p("tree");
    c.git(&["worktree", "add", "-q", "--detach", &tree, &c.c1.clone()]);
    let (_, check) = c.fit();
    let at_c1 = check.replace(&c.c2, &c.c1);
    let p = c.packet("p", &format!("head={} tree=clean", c.c1), &at_c1, "n");
    assert_eq!(c.run(&["--packet", &p, "--repo", &tree]), (Some(0), "resume ok=yes next_action=n\n".into(), String::new()));
    assert_eq!(c.run(&["--packet", &p, "--repo", &c.p("repo")]), off("head,verification"));
}
