//! A planted filter (friction row f-20261213-39): workspace create, teardown, the ticket gate and tree preparation refuse a repo whose own git config
//! names a filter or a conditional include, and git starts no program named there. Each scenario has its own scratch repo under the system temp folder.
#![cfg(unix)]
use harness::tree_prep::{prepare_and_run, Spec};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
const BIN: &str = env!("CARGO_BIN_EXE_harness");
const REASON: &str = "the repo's git config sets a filter or a conditional include, so git could run a program named there";
const TICKET: &str = r#"{"id":"t1","repo_id":"r","title":"A title","group":"grp","size":"M","objective":"An objective","acceptance_criteria":["one"],"dependencies":[],"risk":"normal","owner_role":"execution_verification","evidence_links":[]}"#;
static SEQ: AtomicUsize = AtomicUsize::new(0);
struct Tmp(PathBuf);
// The scratch folder goes with its fixture, after a failed assertion too.
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn child(program: &str, home: Option<&Path>) -> Command {
    let mut c = Command::new(program);
    if let Some(h) = home {
        c.env("HOME", h);
    }
    for k in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR"] { c.env_remove(k); }
    c
}
/// One git call in a scratch repo: no hooks, no inherited repo-redirecting names, no stdin, fixed identity, no system config; with `home`, that folder's `.gitconfig` stands in for the user's config, without it no user config is read.
fn git_with(home: Option<&Path>, dir: &Path, args: &[&str]) -> String {
    let contact = format!("user.email=t{}scratch", '@');
    let mut c = child("git", home);
    c.arg("-C").arg(dir).args(["-c", "core.hooksPath=/dev/null", "-c", "user.name=t", "-c", contact.as_str()]).args(args);
    if home.is_none() { c.env("GIT_CONFIG_GLOBAL", "/dev/null"); }
    c.env("GIT_CONFIG_NOSYSTEM", "1");
    let o = c.stdin(Stdio::null()).output().unwrap();
    assert!(o.status.success(), "scratch git call failed: {:?}: {}", args, String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}
fn git(dir: &Path, args: &[&str]) -> String {
    git_with(None, dir, args)
}
fn run(home: Option<&Path>, args: &[&str]) -> Output {
    let mut c = child(BIN, home);
    c.args(args).stdin(Stdio::null());
    c.output().unwrap()
}
fn parts(o: &Output) -> (i32, String, String) {
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}
fn write(p: &Path, body: &str, exec: bool) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
    fs::set_permissions(p, fs::Permissions::from_mode(if exec { 0o755 } else { 0o644 })).unwrap();
}
struct Fx {
    t: Tmp,
    home: PathBuf,
    repo: PathBuf,
    marker: PathBuf,
    script: String,
    base: String,
    head: String,
}
/// A scratch world: `home` holds a marker-making filter program and its marker, `r` a repo; `@HOME@` in a file body is the home folder, and `* filter=x` sits in the attributes file the repo's trees share.
fn fx(tag: &str, base: &[(&str, &str, bool)], head: &[(&str, &str, bool)]) -> Fx {
    let raw = std::env::temp_dir().join(format!("fguard-{tag}-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::SeqCst)));
    let _ = fs::remove_dir_all(&raw);
    fs::create_dir_all(&raw).unwrap();
    let t = Tmp(raw.canonicalize().unwrap());
    let (home, repo) = (t.0.join("home"), t.0.join("r"));
    for d in ["home", "r", "w", "m", "l", "res", "caps"] { fs::create_dir_all(t.0.join(d)).unwrap(); }
    let (marker, script) = (home.join("filter-ran"), home.join("filter.sh"));
    write(&script, &format!("#!/bin/sh\ntouch '{}'\n", marker.display()), true);
    git(&repo, &["init", "-q"]);
    for (k, v) in [("maintenance.auto", "false"), ("gc.auto", "0"), ("gc.autoDetach", "false")] { git(&repo, &["config", k, v]); }
    write(&repo.join(".git/info/attributes"), "* filter=x\n", false);
    let commit = |files: &[(&str, &str, bool)]| {
        for (p, b, x) in files {
            write(&repo.join(p), &b.replace("@HOME@", &home.display().to_string()), *x);
        }
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "c"]);
        git(&repo, &["rev-parse", "HEAD"])
    };
    let first = commit(base);
    let head = if head.is_empty() { first.clone() } else { commit(head) };
    fs::write(t.0.join("t1.json"), TICKET).unwrap();
    Fx { t, home, repo, marker, script: script.to_str().unwrap().to_string(), base: first, head }
}
impl Fx {
    fn create(&self, home: Option<&Path>) -> Output {
        run(home, &["workspace", "create", &format!("{}/t1.json", self.t.0.display()), "--repo-map", &format!("r={}", self.repo.display()), "--base", &self.head, "--workspace-root", &format!("{}/w", self.t.0.display()), "--manifest-dir", &format!("{}/m", self.t.0.display())])
    }
    fn teardown(&self, home: Option<&Path>) -> Output {
        run(home, &["workspace", "teardown", "t1", "--manifest-dir", &format!("{}/m", self.t.0.display()), "--repo-dir", self.repo.to_str().unwrap(), "--log", &format!("{}/l/events.jsonl", self.t.0.display()), "--repo", "r"])
    }
    fn gate(&self, id: &str, home: Option<&Path>) -> Output {
        fs::write(self.t.0.join(format!("{id}.json")), TICKET.replace(r#""t1""#, &format!("\"{id}\""))).unwrap();
        run(home, &["ticket", "gate", &format!("{}/{id}.json", self.t.0.display()), "--repo-map", &format!("r={}", self.repo.display()), "--base", &self.base, "--result-dir", &format!("{}/res", self.t.0.display()), "--caps-dir", &format!("{}/caps", self.t.0.display())])
    }
    /// How many lines of the checks' log `ran` start with `name`.
    fn ran(&self, name: &str) -> usize {
        fs::read_to_string(self.home.join("ran")).map(|s| s.lines().filter(|l| l.starts_with(name)).count()).unwrap_or(0)
    }
}
/// The plant is live: `touch` gets a new time, so git compares the file's content again, and a plain `git status` in `dir` starts the program.
fn live_status(fx: &Fx, dir: &Path, touch: &Path) {
    fs::OpenOptions::new().append(true).open(touch).unwrap().set_modified(std::time::SystemTime::now()).unwrap();
    git(dir, &["--no-optional-locks", "status", "--porcelain"]);
    assert!(fx.marker.exists(), "the planted filter did not run, so a missing marker below would prove nothing");
    fs::remove_file(&fx.marker).unwrap();
}

/// C: `workspace create` refuses a repo whose own config names a filter, directly or through an include, and writes nothing.
#[test]
fn filter_planted_workspace_create_refuses_and_writes_nothing() {
    for (name, key) in [("a filter key", "filter.x.smudge"), ("include.path", "include.path"), ("a conditional include", "includeIf.gitdir:**/worktrees/**.path")] {
        let fx = fx("create", &[("f.txt", "one", false)], &[]);
        let inc = fx.home.join("inc");
        write(&inc, &format!("[filter \"x\"]\n\tsmudge = {}\n", fx.script), false);
        git(&fx.repo, &["config", key, if key == "filter.x.smudge" { fx.script.as_str() } else { inc.to_str().unwrap() }]);
        // The plant is live: a plain `git worktree add`, outside the engine, starts the program at its checkout.
        git(&fx.repo, &["worktree", "add", "-q", "--detach", fx.home.join("linked").to_str().unwrap(), "HEAD"]);
        assert!(fx.marker.exists(), "the planted filter did not run, so a missing marker below would prove nothing");
        fs::remove_file(&fx.marker).unwrap();
        let o = fx.create(None);
        assert_eq!(parts(&o), (2, String::new(), format!("harness: error: {REASON}\n")), "{name}");
        assert!(["w", "m"].iter().all(|d| fs::read_dir(fx.t.0.join(d)).unwrap().count() == 0), "{name}: the workspace root or the manifest dir holds an entry");
        assert_eq!(git(&fx.repo, &["branch", "--list", "ws/t1"]), "", "{name}: the branch ws/t1 was made");
        assert!(!fx.marker.exists(), "{name}: the planted filter ran");
    }
}

/// D: `workspace teardown` asks in the listed tree, where a worktree-scope key shows, and keeps the tree until the key is gone.
#[test]
fn filter_planted_teardown_keeps_the_tree_until_the_key_is_gone() {
    let fx = fx("teardown", &[("f.txt", "one", false)], &[]);
    assert_eq!(parts(&fx.create(None)).0, 0);
    let tree = fx.t.0.join("w/t1/tree");
    git(&fx.repo, &["config", "extensions.worktreeConfig", "true"]);
    git(&tree, &["config", "--worktree", "filter.x.clean", &fx.script]);
    assert!(!git(&fx.repo, &["config", "--list", "--name-only"]).contains("filter."), "the key shows in the repo folder");
    live_status(&fx, &tree, &tree.join("f.txt"));
    let kept = fx.teardown(None);
    assert!(!fx.marker.exists(), "the planted filter ran during teardown");
    assert_eq!((parts(&kept).0, parts(&kept).1), (1, "teardown=fail ticket=t1 manifest_left=1\n".to_string()));
    let text = parts(&kept).2;
    assert_eq!(text.lines().next(), Some(format!("harness: the worktree was not removed: {REASON}").as_str()));
    assert!(text.lines().count() == 2 && text.lines().nth(1).unwrap().starts_with("harness: teardown incomplete: 1 step failure(s), 1 entries left"), "{text}");
    assert!(tree.is_dir(), "the tree was removed");
    git(&tree, &["config", "--worktree", "--unset", "filter.x.clean"]);
    let done = fx.teardown(None);
    assert_eq!(parts(&done), (0, "teardown=pass ticket=t1 manifest_left=0\n".to_string(), String::new()), "{}", parts(&done).2);
}

/// The gate fixture: `t` (both ends, green when `src/value.txt` holds `ok`) and `p` (runs at head, green on a non-empty `src/value.txt`) each write a line to `ran` in the home folder; with `planting`, `p` also sets a clean filter in the repo config and gives `src/value.txt` a new time.
fn gate_fx(tag: &str, planting: bool) -> Fx {
    let p = if planting { "git config filter.x.clean '@HOME@/filter.sh'\ntouch src/value.txt\n[ -s src/value.txt ]" } else { "[ -s src/value.txt ]" };
    let line = |id: &str, body: &str| format!("#!/bin/sh\necho {id} >> '@HOME@/ran'\n{body}\n");
    fx(
        tag,
        &[
            ("gates/t.json", r#"{"id":"t","program":"ci/t.sh","args":[],"timeout_ms":20000,"max_output_bytes":4096,"both_ends":true}"#, false),
            ("gates/p.json", r#"{"id":"p","program":"ci/p.sh","args":[],"timeout_ms":20000,"max_output_bytes":4096,"both_ends":false}"#, false),
            ("gates/path-map.json", r#"{"src":["t","p"]}"#, false),
            ("ci/t.sh", &line("t", "[ \"$(cat src/value.txt)\" = ok ]"), true),
            ("ci/p.sh", &line("p", p), true),
            ("src/value.txt", "bad", false),
        ],
        &[("src/value.txt", "ok", false)],
    )
}

/// G: the ticket gate asks before each `git status` of its clean check, so a filter planted before the run and one a check sets during the run are both caught and no check runs after it.
#[test]
fn filter_planted_ticket_gate_refuses_and_runs_no_check() {
    let fx = gate_fx("gate", false);
    let twin = fx.gate("t1", None);
    assert_eq!(parts(&twin).0, 0, "{}", parts(&twin).2);
    assert_eq!(fx.ran("p"), 1);
    git(&fx.repo, &["config", "filter.x.clean", &fx.script]);
    live_status(&fx, &fx.repo, &fx.repo.join("src/value.txt"));
    let o = fx.gate("t2", None);
    assert!(!fx.marker.exists(), "the planted filter ran during the gate");
    assert_eq!(parts(&o), (2, String::new(), format!("harness: error: {REASON}\n")));
    assert_eq!(fx.ran("p"), 1, "a check ran");
    assert!(!fx.t.0.join("res/t2.json").exists(), "a result file was written");
    let fx = gate_fx("gate-check", true);
    let o = fx.gate("t1", None);
    assert_eq!(fx.ran("p"), 1, "the planting check ran at head");
    assert!(!fx.marker.exists(), "the filter the check set ran during the gate");
    assert_eq!(parts(&o), (2, String::new(), format!("harness: error: {REASON}\n")));
    assert!(!fx.t.0.join("res/t1.json").exists(), "a result file was written");
}

fn prep_fx(planting: bool) -> Fx {
    let body = if planting { "git config filter.x.smudge '@HOME@/filter.sh'\n" } else { "" };
    fx("prep", &[("value.txt", "bad", false)], &[("value.txt", "good", false), ("ci/check.sh", &format!("#!/bin/sh\necho ran >> '@HOME@/ran'\n{body}"), true)])
}

/// P: tree preparation asks each time it makes a tree, so a filter planted before the run and one the base check sets are both caught; no head tree follows the second.
#[test]
fn filter_planted_tree_prep_refuses_at_each_end() {
    let spec = Spec { id: "ticket-test", program: "ci/check.sh", args: &[], budget: Duration::from_secs(20), max_output: 4000 };
    let prep = |fx: &Fx| prepare_and_run(&fx.repo, &fx.base, &fx.head, &fx.head, &spec);
    let planted = prep_fx(false);
    git(&planted.repo, &["config", "filter.x.smudge", &planted.script]);
    assert_eq!(prep(&planted).unwrap_err(), REASON);
    assert!(!planted.marker.exists() && planted.ran("ran") == 0, "the filter ran or the check ran");
    let fx = prep_fx(true);
    assert_eq!(prep(&fx).unwrap_err(), REASON);
    assert!(!fx.marker.exists(), "the filter the check set ran");
    assert_eq!(fx.ran("ran"), 1, "the check ran at the head tree too");
}

/// U: a `filter.lfs` block and a conditional include in the user's own config are not refused: create, a both-ends gate and teardown exit 0.
#[test]
fn filter_in_the_user_config_is_not_refused() {
    let fx = gate_fx("user", false);
    write(&fx.home.join("lfs.inc"), "[init]\n\tdefaultBranch = main\n", false);
    write(&fx.home.join(".gitconfig"), &format!("[filter \"lfs\"]\n\tclean = git-lfs clean -- %f\n\tsmudge = git-lfs smudge -- %f\n\tprocess = git-lfs filter-process\n\trequired = true\n[includeIf \"gitdir:**/r/\"]\n\tpath = {}\n", fx.home.join("lfs.inc").display()), false);
    let list = git_with(Some(&fx.home), &fx.repo, &["config", "--list", "--show-scope", "--name-only"]);
    assert!(list.lines().filter(|l| l.starts_with("global")).any(|l| l.ends_with("filter.lfs.process")) && list.contains("includeif."), "{list}");
    assert_eq!(git_with(Some(&fx.home), &fx.repo, &["config", "init.defaultBranch"]), "main", "the conditional include was not taken");
    let created = fx.create(Some(&fx.home));
    assert_eq!(parts(&created).0, 0, "{}", parts(&created).2);
    let gated = fx.gate("t1", Some(&fx.home));
    assert_eq!(parts(&gated).0, 0, "{}", parts(&gated).2);
    assert_eq!(fx.ran("t"), 2, "the both-ends check ran at base and at head, so tree preparation ran");
    let torn = fx.teardown(Some(&fx.home));
    assert_eq!(parts(&torn), (0, "teardown=pass ticket=t1 manifest_left=0\n".to_string(), String::new()), "{}", parts(&torn).2);
}

const HOOK_REASON: &str = "the repo's git config has a hook.<name> section, so git could run a program named there; git config --list --show-origin, run in the same repo or tree, shows the file to remove it from";

/// The marker shows that the plant is live, or this git is older than 2.54 and has no config hooks; the refusal is checked on both.
fn hook_ran(fx: &Fx) -> bool {
    let v = git(&fx.repo, &["version"]);
    let mut n = v.trim_start_matches("git version ").split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    let old = (n.next().unwrap_or(0), n.next().unwrap_or(0)) < (2, 54);
    fs::remove_file(&fx.marker).is_ok() || old
}

/// Sets a config hook that starts the marker program; `key` says where it is set.
fn plant_hook(fx: &Fx, dir: &Path, key: &str) {
    let inc = fx.home.join("hook.inc");
    write(&inc, &format!("[hook \"x\"]\n\tcommand = {}\n\tevent = post-checkout\n\tevent = reference-transaction\n", fx.script), false);
    match key {
        "include.path" => { git(dir, &["config", key, inc.to_str().unwrap()]); }
        "worktree" => { git(dir, &["config", "--worktree", "hook.x.command", &fx.script]); git(dir, &["config", "--worktree", "hook.x.event", "post-index-change"]); }
        _ => {
            git(dir, &["config", key, &fx.script]);
            git(dir, &["config", "--add", "hook.x.event", "post-checkout"]);
        }
    }
}

/// H1: `workspace create` refuses a repo whose own config sets a hook, directly, with a mixed-case section name or through an include, and writes nothing.
#[test]
fn hook_planted_workspace_create_refuses_and_writes_nothing() {
    for (name, key) in [("a hook key", "hook.x.command"), ("a mixed-case section", "Hook.x.command"), ("include.path", "include.path")] {
        let fx = fx("hcreate", &[("f.txt", "one", false)], &[]);
        plant_hook(&fx, &fx.repo, key);
        git(&fx.repo, &["worktree", "add", "-q", "--detach", fx.home.join("linked").to_str().unwrap(), "HEAD"]);
        assert!(hook_ran(&fx), "{name}: the planted hook did not run, so a missing marker below would prove nothing");
        let o = fx.create(None);
        assert_eq!(parts(&o), (2, String::new(), format!("harness: error: {HOOK_REASON}\n")), "{name}");
        assert!(["w", "m"].iter().all(|d| fs::read_dir(fx.t.0.join(d)).unwrap().count() == 0), "{name}: the workspace root or the manifest dir holds an entry");
        assert_eq!(git(&fx.repo, &["branch", "--list", "ws/t1"]), "", "{name}: the branch ws/t1 was made");
        assert!(!fx.marker.exists(), "{name}: the planted hook ran");
    }
}

/// H2: teardown, the ticket gate and tree preparation refuse a planted hook as they refuse a filter; teardown asks in the tree, so a worktree-scope key shows.
#[test]
fn hook_planted_other_callers_refuse() {
    let fx = fx("hteardown", &[("f.txt", "one", false)], &[]);
    assert_eq!(parts(&fx.create(None)).0, 0);
    let tree = fx.t.0.join("w/t1/tree");
    git(&fx.repo, &["config", "extensions.worktreeConfig", "true"]);
    plant_hook(&fx, &tree, "worktree");
    assert!(!git(&fx.repo, &["config", "--list", "--name-only"]).contains("hook."), "the key shows in the repo folder");
    let touch = || fs::OpenOptions::new().append(true).open(tree.join("f.txt")).unwrap().set_modified(std::time::SystemTime::now()).unwrap();
    touch();
    git(&tree, &["status", "--porcelain"]);
    assert!(hook_ran(&fx), "the planted hook did not run, so a missing marker below would prove nothing");
    touch();
    let kept = fx.teardown(None);
    assert!(!fx.marker.exists(), "the planted hook ran during teardown");
    assert_eq!((parts(&kept).0, parts(&kept).1), (1, "teardown=fail ticket=t1 manifest_left=1\n".to_string()));
    assert_eq!(parts(&kept).2.lines().next(), Some(format!("harness: the worktree was not removed: {HOOK_REASON}").as_str()));
    assert!(tree.is_dir(), "the tree was removed");
    git(&tree, &["config", "--worktree", "--remove-section", "hook.x"]);
    assert_eq!(parts(&fx.teardown(None)).0, 0);
    let fx = gate_fx("hgate", false);
    plant_hook(&fx, &fx.repo, "hook.x.command");
    let o = fx.gate("t1", None);
    assert_eq!(parts(&o), (2, String::new(), format!("harness: error: {HOOK_REASON}\n")));
    assert_eq!(fx.ran("p"), 0, "a check ran");
    let spec = Spec { id: "ticket-test", program: "ci/check.sh", args: &[], budget: Duration::from_secs(20), max_output: 4000 };
    let fx = prep_fx(false);
    plant_hook(&fx, &fx.repo, "hook.x.command");
    assert_eq!(prepare_and_run(&fx.repo, &fx.base, &fx.head, &fx.head, &spec).unwrap_err(), HOOK_REASON);
    assert!(!fx.marker.exists() && fx.ran("ran") == 0, "the hook or the check ran");
}

/// H3: a hook section in the user's own config is not refused.
#[test]
fn hook_in_the_user_config_is_not_refused() {
    let fx = fx("huser", &[("f.txt", "one", false)], &[]);
    write(&fx.home.join(".gitconfig"), &format!("[hook \"u\"]\n\tcommand = {}\n\tevent = post-checkout\n", fx.script), false);
    assert!(git_with(Some(&fx.home), &fx.repo, &["config", "--list", "--show-scope", "--name-only"]).contains("global\thook.u.command"));
    let created = fx.create(Some(&fx.home));
    assert_eq!(parts(&created).0, 0, "{}", parts(&created).2);
    assert_eq!(parts(&fx.teardown(Some(&fx.home))).0, 0);
}

const NOT_CLEAN: &str = "harness: error: the repo folder is not clean (a changed or untracked path is present)\n";
const MARKED: &str = "harness: error: the repo folder holds a submodule or a file git is told not to look at\n";

/// L: the clean check works from local objects only.
#[test]
fn ticket_gate_clean_check_uses_local_objects_only() {
    let fx = gate_fx("lazy", false);
    let tree = git(&fx.repo, &["rev-parse", "HEAD^{tree}"]);
    for (k, v) in [("core.repositoryformatversion", "1"), ("extensions.partialClone", "origin"), ("remote.origin.url", fx.home.to_str().unwrap()), ("remote.origin.promisor", "true"), ("remote.origin.uploadpack", fx.script.as_str())] {
        git(&fx.repo, &["config", k, v]);
    }
    fs::remove_file(fx.repo.join(".git/objects").join(&tree[..2]).join(&tree[2..])).unwrap();
    let o = fx.gate("t1", None);
    assert!(!fx.marker.exists(), "the remote's program ran");
    assert_eq!(parts(&o), (2, String::new(), "harness: error: git status could not be read\n".to_string()));
}

/// M: the clean check compares every tracked path with HEAD, or refuses; test G has the passing twin.
#[test]
fn ticket_gate_clean_check_covers_every_tracked_path() {
    for how in ["assume-unchanged", "skip-worktree", "submodule", "replace"] {
        let fx = gate_fx("tracked", false);
        let edit = |body: &str| fs::write(fx.repo.join("src/value.txt"), body).unwrap();
        let want = match how {
            "assume-unchanged" | "skip-worktree" => {
                git(&fx.repo, &["update-index", &format!("--{how}"), "src/value.txt"]);
                edit("edited");
                MARKED
            }
            "submodule" => {
                git(&fx.repo, &["update-index", "--add", "--cacheinfo", &format!("160000,{},sm", fx.head)]);
                git(&fx.repo, &["commit", "-q", "-m", "sm"]);
                fs::create_dir(fx.repo.join("sm")).unwrap();
                MARKED
            }
            _ => {
                edit("edited");
                git(&fx.repo, &["add", "-A"]);
                let (tree, parent) = (git(&fx.repo, &["write-tree"]), git(&fx.repo, &["rev-parse", "HEAD^"]));
                let swap = git(&fx.repo, &["commit-tree", &tree, "-p", &parent, "-m", "r"]);
                git(&fx.repo, &["replace", "HEAD", &swap]);
                NOT_CLEAN
            }
        };
        let o = fx.gate("t1", None);
        assert_eq!(parts(&o), (2, String::new(), want.to_string()), "{how}");
        assert_eq!(fx.ran("p") + fx.ran("t"), 0, "{how}: a check ran");
    }
}
