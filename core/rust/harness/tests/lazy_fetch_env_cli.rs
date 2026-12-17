//! Seven verbs set GIT_NO_LAZY_FETCH=1 on the git calls that read the missing object (an inherited 0 is replaced): one object is gone, and a promisor remote's program makes a marker.
#![cfg(unix)]
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_harness");
const FIELDS: &str = "objective focus_groups active_tickets acceptance_criteria completed_work decisions constraints blockers do_not_repeat wiki_pages controls git_state verification review_status main_plan next_action";

/// No inherited repo name or user config, and lazy fetch asked for.
fn cmd(prog: &str) -> Command {
    let mut c = Command::new(prog);
    for k in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR"] { c.env_remove(k); }
    c.env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_NO_LAZY_FETCH", "0");
    c
}

fn git(d: &Path, args: &[&str]) -> String {
    let who = format!("user.email=t{}scratch", '@');
    let o = cmd("git").arg("-C").arg(d.join("repo")).args(["-c", "user.name=t", "-c", &who, "-c", "commit.gpgsign=false"]).args(args).output().unwrap();
    assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

fn program(p: &Path, text: String) {
    fs::write(p, format!("#!/bin/sh\n{text}\n")).unwrap();
    fs::set_permissions(p, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A repo of two commits (the first holds a risk map), `gone` ("tree" of the second, or the first "commit") deleted, a promisor remote.
/// `bin/git` passes a call on to git; it makes the marker for the option `--no-lazy-fetch` (git 2.39.5 refuses it), and for an `ls-files`
/// call without the variable.
fn fixture(tag: &str, gone: &str) -> (PathBuf, String, String) {
    let d = std::env::temp_dir().join(format!("lazy-env-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(d.join("repo/gates")).unwrap();
    fs::create_dir(d.join("bin")).unwrap();
    git(&d, &["init", "-q"]);
    for (k, v) in [("maintenance.auto", "false"), ("gc.auto", "0"), ("gc.autoDetach", "false")] { git(&d, &["config", k, v]); }
    fs::write(d.join("repo/gates/risk-map.txt"), "a.txt low\n").unwrap();
    let mut c = Vec::new();
    for text in ["one", "two"] {
        fs::write(d.join("repo/a.txt"), text).unwrap();
        git(&d, &["add", "-A"]);
        git(&d, &["commit", "-q", "-m", text]);
        c.push(git(&d, &["rev-parse", "HEAD"]));
    }
    let id = if gone == "tree" { git(&d, &["rev-parse", &format!("{}^{{tree}}", c[1])]) } else { c[0].clone() };
    fs::remove_file(d.join("repo/.git/objects").join(&id[..2]).join(&id[2..])).unwrap();
    let prog = d.join("prog");
    let mark = format!("touch '{}'", d.join("marker").display());
    program(&prog, format!("{mark}\nexit 1"));
    program(&d.join("bin/git"), format!("case \" $* \" in\n*' --no-lazy-fetch '*) {mark}; exit 129;;\n*' ls-files '*) [ \"$GIT_NO_LAZY_FETCH\" = 1 ] || {mark};;\nesac\nPATH=${{PATH#*:}}\nexec git \"$@\""));
    for (k, v) in [("core.repositoryformatversion", "1"), ("extensions.partialClone", "origin"), ("remote.origin.url", "/nonexistent"), ("remote.origin.promisor", "true"), ("remote.origin.uploadpack", prog.to_str().unwrap())] {
        git(&d, &["config", k, v]);
    }
    (d, c[0].clone(), c[1].clone())
}

#[test]
fn seven_verbs_start_no_remote_program() {
    for verb in ["plain git", "words-only", "body-cites", "risk", "plan-size", "lesson", "packet-resume", "build-check"] {
        let (d, c1, c2) = fixture(&verb.replace(' ', "-"), if verb == "build-check" { "commit" } else { "tree" });
        let p = |n: &str| d.join(n).to_str().unwrap().to_string();
        let (repo, ticket, body, pk, les) = (p("repo"), p("t.json"), p("body.md"), p("pk.json"), p("lessons"));
        fs::write(&body, format!("{c2}:a.txt:1 \"two\"\n")).unwrap();
        fs::write(&ticket, r#"{"id":"T-1","repo_id":"scratch-1","title":"A title","group":"grp","size":"S","objective":"An objective","acceptance_criteria":["one"],"dependencies":[],"risk":"normal","owner_role":"execution_verification","evidence_links":[]}"#).unwrap();
        let rows: Vec<String> = FIELDS.split(' ').map(|f| match f {
            "git_state" => format!("\"{f}\":\"on main head={c2} tree=clean\""),
            "verification" => format!("\"{f}\":\"t at={c2} result=pass\""),
            _ => format!("\"{f}\":\"x\""),
        }).collect();
        fs::write(&pk, format!("{{\"v\":1,{}}}", rows.join(","))).unwrap();
        fs::create_dir_all(&les).unwrap();
        let failed = "a git call failed";
        let (a, says): (Vec<&str>, &str) = match verb {
            "words-only" => (vec!["ticket", "words-only", "--repo-dir", &repo, "--from", &c1, "--to", &c2], failed),
            "body-cites" => (vec!["ticket", "body-cites", "--repo-dir", &repo, "--head", &c2, "--base", &c1, "--body-file", &body], failed),
            "risk" => (vec!["ticket", "risk", &ticket, "--repo-dir", &repo, "--from", &c1, "--to", &c2], failed),
            "plan-size" => (vec!["plan", "size", &ticket, "--repo-dir", &repo, "--from", &c1, "--to", &c2], failed),
            "lesson" => (vec!["lesson", "lookup", &les, "--repo-dir", &repo, "--from", &c1, "--to", &c2], failed),
            "packet-resume" => (vec!["session", "packet-resume", "--packet", &pk, "--repo", &repo], "the tree cannot be read"),
            "build-check" => (vec!["--testmode", "synthetic-test", "build", "check", "--repo-dir", &repo, "--ref", &c2, "--stamp-for-test", &c1], "the build stamp is not a commit of the repo dir"),
            _ => (vec![], ""),
        };
        // the plain git call is the control: the remote's program runs there
        let mut c = if a.is_empty() { cmd("git") } else { cmd("/bin/sh") };
        if a.is_empty() { c.args(["-C", &repo, "diff-tree", &c1, &c2]); } else { c.args(["-c", "PATH=\"$0:$PATH\" exec \"$@\"", &p("bin"), BIN]).args(&a).env("HOME", &d); }
        let o = c.output().unwrap();
        let (err, marker) = (String::from_utf8_lossy(&o.stderr).to_string(), d.join("marker").exists());
        let _ = fs::remove_dir_all(&d);
        assert_eq!(marker, a.is_empty(), "{verb}: marker (exit {:?}: {err})", o.status.code());
        assert!(err.contains(says), "{verb}: did not reach the missing object: {err}");
    }
}
