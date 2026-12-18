//! Process-level tests for `harness scratch clean` (docs/scratch.md is the contract). Every arm makes its own temp
//! roots, canonicalised (so `/var` and `/private/var` are one folder on macOS). A clone comes from a local bare repo
//! through its remote-tracking ref, and its remote is then set to an https URL, so `local-remote` does not fire
//! except in the arms that set a local remote; no network is used. `--ts-ms` is an hour ahead of the wall clock in
//! every arm but the busy ones, so a clone git has just written is not `busy`. No environment value other than the
//! temp folder (`std::env::temp_dir()`) is read at run time: the config sources are set on the child only.
#![cfg(unix)]
use harness::scratch::{clean_with_step_before_each_delete, parse_clean, Limits, LIMITS};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const BIN: &str = env!("CARGO_BIN_EXE_harness");
/// The cargo cache tag line (the first line cargo writes into `target/CACHEDIR.TAG`).
const TAG: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55\n";
static SEQ: AtomicUsize = AtomicUsize::new(0);

struct Tmp(PathBuf);

impl Tmp {
    fn new() -> Tmp {
        let raw = std::env::temp_dir().join(format!("hsc-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::SeqCst)));
        let _ = fs::remove_dir_all(&raw);
        fs::create_dir_all(&raw).unwrap();
        Tmp(raw.canonicalize().unwrap())
    }
}

impl Tmp {
    /// The root's unique folder name: every path of the test's scratch folders holds it.
    fn name(&self) -> &str {
        self.0.file_name().unwrap().to_str().unwrap()
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A mode-restoring guard for an arm that plants a mode 000 or 555 folder: the temp root must be removable.
struct Mode(PathBuf, u32);

impl Drop for Mode {
    fn drop(&mut self) {
        let _ = chmod_tree(&self.0, self.1);
    }
}

fn chmod_tree(root: &Path, add: u32) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(root)?;
    if meta.file_type().is_symlink() {
        return Ok(());
    }
    fs::set_permissions(root, fs::Permissions::from_mode(meta.permissions().mode() | add))?;
    if meta.is_dir() {
        for e in fs::read_dir(root)?.flatten() {
            chmod_tree(&root.join(e.file_name()), add)?;
        }
    }
    Ok(())
}

/// A folder removed when the guard drops (a bare repo the arm puts under the build's own temp folder).
struct Gone(PathBuf);

impl Drop for Gone {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The spelled temp roots, each opening a path (`<temp root>/`): what a printed path into the temp folder holds,
/// raw or canonical. Only this spelling is a needle: the bare temp root is one of the program's own fixed words on
/// a runner whose temp folder is `/tmp` (`job tmp is not <jobs root>/<id>/tmp` names no path), so it must not
/// fire there. None when the temp folder is the filesystem root.
fn temp_opens() -> Vec<String> {
    let raw = std::env::temp_dir();
    let canon = raw.canonicalize().ok();
    [Some(raw), canon]
        .into_iter()
        .flatten()
        .filter_map(|p| p.to_str().map(|t| format!("{}/", t.trim_end_matches('/'))))
        .filter(|t| t != "/")
        .collect()
}

/// Does either stream hold a path of the scratch folders under the root named `name`? Every path of them, raw or
/// canonical, holds the root's unique folder name; a path into the temp folder that is not the arm's own holds a
/// spelled temp root opening a path. Checked both ways in sc-privacy.
fn leaks_scratch(o: &Output, name: &str, temp_opens: &[String]) -> bool {
    leaks(o, name) || temp_opens.iter().any(|t| leaks(o, t))
}

fn s(p: &Path) -> String {
    p.to_str().unwrap().to_string()
}

fn g(dir: &Path, args: &[&str]) -> String {
    let out = gitcmd(dir, args).output().unwrap();
    assert!(out.status.success(), "scratch git call failed: {:?}: {}", args, String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// The test's own git calls: no inherited git location variables, no hooks, no signature, a synthetic identity.
fn gitcmd(dir: &Path, args: &[&str]) -> Command {
    let contact = format!("t{}example.invalid", '@');
    let mut c = Command::new("git");
    c.arg("-C").arg(dir).args(["-c", "core.hooksPath=/dev/null", "-c", "user.name=t", "-c", &format!("user.email={contact}"), "-c", "commit.gpgsign=false", "-c", "init.defaultBranch=main"]);
    c.args(args);
    for k in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "GIT_OBJECT_DIRECTORY"] {
        c.env_remove(k);
    }
    c.stdin(Stdio::null());
    c
}

fn commit(dir: &Path, msg: &str) {
    g(dir, &["add", "-A"]);
    g(dir, &["commit", "-q", "--allow-empty", "-m", msg]);
}

/// A fresh scratch repo with git's background upkeep off in its own config (the guard of `fixture_git_upkeep.rs`).
fn git_init(dir: &Path) {
    g(dir, &["init", "-q", "-b", "main"]);
    for (k, v) in [("maintenance.auto", "false"), ("gc.auto", "0"), ("gc.autoDetach", "false")] {
        g(dir, &["config", k, v]);
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

/// Set the mtime of one file to `ms` after the epoch.
fn touch(p: &Path, ms: u64) {
    let f = fs::OpenOptions::new().write(true).open(p).unwrap();
    f.set_modified(UNIX_EPOCH + Duration::from_millis(ms)).unwrap();
}

fn code(o: &Output) -> i32 {
    o.status.code().unwrap_or(-1)
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).to_string()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).to_string()
}

fn lines(o: &Output) -> Vec<String> {
    out(o).lines().map(|l| l.to_string()).collect()
}

/// The exact stdout of a refused run: exit 2, nothing on stdout, one stderr line `scratch: <phrase>`.
fn refused(o: &Output, phrase: &str) {
    assert_eq!(code(o), 2, "stdout {:?} stderr {:?}", out(o), err(o));
    assert!(out(o).is_empty(), "a refusal prints nothing on stdout: {:?}", out(o));
    assert_eq!(err(o), format!("scratch: {phrase}\n"), "the refusal is one stderr line");
}

/// The one item line of `rel` ends with `word`, and its `bytes=` is a number.
fn item_in(ls: &[String], rel: &str, word: &str) {
    let pre = format!("item scratch clone {rel} bytes=");
    let hits: Vec<&String> = ls.iter().filter(|l| l.starts_with(&pre)).collect();
    assert_eq!(hits.len(), 1, "exactly one item line for {rel}: {ls:?}");
    let rest = hits[0].strip_prefix(&pre).unwrap();
    let (n, tail) = rest.split_once(' ').expect("bytes=<n> <word>");
    assert!(!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()), "bytes is a number: {rest}");
    assert_eq!(tail, word);
}

fn item(o: &Output, rel: &str, word: &str) {
    item_in(&lines(o), rel, word);
}

fn no_item(o: &Output, rel: &str) {
    let pre = format!("item scratch clone {rel} ");
    assert!(!lines(o).iter().any(|l| l.starts_with(&pre)), "no item line for {rel}: {:?}", lines(o));
}

/// The last line is the total line.
fn total(o: &Output, mode: &str, delete: usize, kept: usize, failed: usize) {
    total_in(&lines(o), mode, delete, kept, failed);
}

fn total_in(ls: &[String], mode: &str, delete: usize, kept: usize, failed: usize) {
    let last = ls.last().expect("a total line");
    let want = digits_out(&format!("total mode={mode} delete={delete} kept={kept} failed={failed} bytes=0 free_bytes=0"));
    assert_eq!(digits_out(last), want, "stdout: {ls:?}");
    assert!(last.contains("bytes=") && last.contains(" free_bytes="));
}

/// Every run of digits replaced by `<n>`.
fn digits_out(l: &str) -> String {
    let mut s = String::new();
    let mut in_digits = false;
    for c in l.chars() {
        if c.is_ascii_digit() {
            if !in_digits {
                s.push_str("<n>");
            }
            in_digits = true;
        } else {
            in_digits = false;
            s.push(c);
        }
    }
    s
}

/// True when `needle` appears on stdout or stderr.
fn leaks(o: &Output, needle: &str) -> bool {
    out(o).contains(needle) || err(o).contains(needle)
}

/// No path of the test's scratch folders (under the root `t`) appears on either stream. The helper is checked both
/// ways in sc-privacy.
fn private(o: &Output, t: &Tmp) {
    assert!(!leaks_scratch(o, t.name(), &temp_opens()), "a scratch path was printed: stdout {:?} stderr {:?}", out(o), err(o));
}

/// Every entry under `root`, in a fixed order: path, kind, size, mtime, the target of a link.
fn snap(root: &Path) -> Vec<String> {
    let mut rows = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).unwrap() {
            let e = e.unwrap();
            let p = d.join(e.file_name());
            let m = fs::symlink_metadata(&p).unwrap();
            let link = if m.file_type().is_symlink() { format!(" -> {:?}", fs::read_link(&p).unwrap()) } else { String::new() };
            let mt = m.modified().unwrap().duration_since(UNIX_EPOCH).unwrap().as_nanos();
            rows.push(format!("{} {} {} {}{}", p.strip_prefix(root).unwrap().to_string_lossy(), if m.is_dir() { "d" } else { "f" }, m.len(), mt, link));
            if m.is_dir() {
                stack.push(p);
            }
        }
    }
    rows.sort();
    rows
}

/// Does this process ignore file modes (the effective uid is 0)? Found by a probe, not by a library call.
fn root_runner() -> bool {
    let t = Tmp::new();
    let p = t.0.join("probe");
    fs::write(&p, b"x").unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o000)).unwrap();
    fs::read(&p).is_ok()
}

fn lane_rec(ticket: &str) -> String {
    format!("lane-record v1\nticket={ticket}\nrepo_id=r\nscope=a/\n")
}

fn bare_clone(src: &Path, dest: &Path) {
    let parent = dest.parent().unwrap();
    fs::create_dir_all(parent).unwrap();
    g(parent, &["clone", "-q", "--bare", &s(src), &s(dest)]);
}

/// A clone of the bare repo at `dest` (anywhere), its remote still the bare repo. Nothing is pushed: commits the
/// caller adds stay unpushed unless it pushes them.
fn clone_dir(bare: &Path, dest: &Path) -> PathBuf {
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    g(dest.parent().unwrap(), &["clone", "-q", "--no-hardlinks", &s(bare), dest.file_name().unwrap().to_str().unwrap()]);
    dest.to_path_buf()
}

/// A clean, pushed clone at `dest` (anywhere): the clone comes from the bare repo through its remote-tracking ref,
/// and its remote is then set to an https URL, so the arm does not depend on where the bare repo lies.
fn clone_pushed(bare: &Path, dest: &Path) -> PathBuf {
    let d = clone_dir(bare, dest);
    set_remote(&d, URL);
    d
}

/// Where a clone's remote points when the arm does not test the remote: no scheme-free path, no network.
const URL: &str = "https://example.invalid/r.git";

/// Point the remote `origin` of the clone at `url`.
fn set_remote(clone: &Path, url: &str) {
    g(clone, &["remote", "set-url", "origin", url]);
}

/// One scratch layout: the jobs root (`jobs`, one job `job-1`, its `tmp`), the lanes dir, the two configs, the seed
/// repo and its bare twin (outside the jobs root), the record file (outside the roots).
struct Fix {
    t: Tmp,
    jobs: PathBuf,
    job_tmp: PathBuf,
    lanes: PathBuf,
    config: PathBuf,
    lanes_config: PathBuf,
    bare: PathBuf,
    rec: PathBuf,
}

const CLEAN_CONFIG: &str = "repos:\n\nbudgets:\n  s_wall_seconds: 1\n  s_tokens: 1\n  m_wall_seconds: 1\n  m_tokens: 1\n  l_wall_seconds: 1\n  l_tokens: 1\n\nshadow:\n  p1a_cap: 5\n  p4a_cap: 10\n  d2a_cap: 20\n  p7_cap: 10\n  p1a_token_budget: 1\n  p4a_token_budget: 1\n  d2a_token_budget: 1\n  p7_token_budget: 1\n\nlanes:\n  count: 4\n\nfriction:\n  inbox: /synthetic-inbox.jsonl\n\nfactory:\n  design_tier: T3\n";

/// The command of one run of the binary on `job_tmp`, with `config` as its `--config`; `ts_ms` is the run's
/// `--ts-ms`. `GIT_DIR`, `GIT_WORK_TREE` and `HARNESS_CONFIG` do not reach the child.
fn run_cmd(config: &Path, lanes: &Path, lanes_config: &Path, job_tmp: &Path, ts_ms: u64, extra: &[&str]) -> Command {
    let mut v: Vec<String> = vec!["scratch".into(), "clean".into(), "--config".into(), s(config), "--lanes-dir".into(), s(lanes), "--lanes-config".into(), s(lanes_config), "--job-tmp".into(), s(job_tmp), "--ts-ms".into(), ts_ms.to_string()];
    v.extend(extra.iter().map(|x| x.to_string()));
    let mut c = Command::new(BIN);
    c.args(&v).stdin(Stdio::null());
    for k in ["HARNESS_CONFIG", "GIT_DIR", "GIT_WORK_TREE"] {
        c.env_remove(k);
    }
    c
}

/// The fixture's config text: the engine config, then the `cleanup` section holding `jobs_root` and
/// `busy_minutes: 15`, then `extra` lines (inside that section).
fn cleanup_text(jobs: &Path, extra: &[String]) -> String {
    let mut text = format!("{CLEAN_CONFIG}\ncleanup:\n  jobs_root: {}\n  busy_minutes: 15\n", s(jobs));
    for e in extra {
        text.push_str(e);
        text.push('\n');
    }
    text
}

/// The fixture with the `cleanup` section, then `extra` lines.
fn fixture(extra: &[String]) -> Fix {
    let t = Tmp::new();
    let jobs = t.0.join("jobs");
    let job_tmp = jobs.join("job-1/tmp");
    let lanes = t.0.join("lanes");
    let out_dir = t.0.join("out");
    for d in [&job_tmp, &lanes, &out_dir] {
        fs::create_dir_all(d).unwrap();
    }
    let seed = t.0.join("seed");
    fs::create_dir_all(&seed).unwrap();
    git_init(&seed);
    commit(&seed, "seed");
    let bare = t.0.join("bare.git");
    g(&t.0, &["clone", "-q", "--bare", &s(&seed), &s(&bare)]);
    let text = cleanup_text(&jobs, extra);
    let config = t.0.join("harness.yaml");
    fs::write(&config, text).unwrap();
    let lanes_config = t.0.join("lanes.yaml");
    fs::write(&lanes_config, CLEAN_CONFIG).unwrap();
    Fix { t, jobs, job_tmp, lanes, config, lanes_config, bare, rec: out_dir.join("record.log") }
}

fn fix() -> Fix {
    fixture(&[])
}

impl Fix {
    /// A clone of the bare repo at `rel` below the job tmp. `prep` may commit in it; every branch is then pushed, so
    /// the bare repo holds it and the clone is pushed. The remote is then set to an https URL, so the arm does not
    /// depend on where the bare repo lies; the remote-tracking refs of the clone stay.
    fn mk(&self, rel: &str, prep: impl FnOnce(&Path)) -> PathBuf {
        let dir = clone_dir(&self.bare, &self.job_tmp.join(rel));
        prep(&dir);
        g(&dir, &["push", "-q", "origin", "--all"]);
        set_remote(&dir, URL);
        dir
    }

    fn clean(&self, rel: &str) -> PathBuf {
        self.mk(rel, |_| {})
    }

    /// The command of one run on `job_tmp`; `ts_ms` is the run's `--ts-ms`.
    fn cmd_at(&self, job_tmp: &Path, ts_ms: u64, extra: &[&str]) -> Command {
        run_cmd(&self.config, &self.lanes, &self.lanes_config, job_tmp, ts_ms, extra)
    }

    fn cmd(&self, ts_ms: u64, extra: &[&str]) -> Command {
        self.cmd_at(&self.job_tmp, ts_ms, extra)
    }

    /// `--apply --record <the fixture record>` for a run whose command the arm builds itself.
    fn applying(&self) -> Vec<String> {
        vec!["--apply".into(), "--record".into(), s(&self.rec)]
    }

    /// A dry run an hour ahead of the wall clock.
    fn dry(&self, extra: &[&str]) -> Output {
        self.cmd(now_ms() + 3_600_000, extra).output().unwrap()
    }

    /// An apply run an hour ahead of the wall clock, its record at `rec`.
    fn apply(&self, extra: &[&str]) -> Output {
        let rec = s(&self.rec);
        let mut e: Vec<&str> = extra.to_vec();
        e.extend(["--apply", "--record", &rec]);
        self.cmd(now_ms() + 3_600_000, &e).output().unwrap()
    }

    /// The same run in-process (the library call the CLI makes), with a step between the verdict and the re-check.
    fn inproc(&self, apply: bool, limits: Limits, step: &dyn Fn(&Path)) -> harness::scratch::Run {
        let mut v: Vec<String> = vec!["--config".into(), s(&self.config), "--lanes-dir".into(), s(&self.lanes), "--lanes-config".into(), s(&self.lanes_config), "--job-tmp".into(), s(&self.job_tmp), "--ts-ms".into(), (now_ms() + 3_600_000).to_string()];
        if apply {
            v.extend(["--apply".into(), "--record".into(), s(&self.rec)]);
        }
        let a = parse_clean(&v).unwrap();
        clean_with_step_before_each_delete(&a, limits, step)
    }
}

// ---- the verdicts (criterion 4)

#[test]
fn sc_clean_a_clean_pushed_clone_is_listed_in_a_dry_run_and_deleted_under_apply() {
    let f = fix();
    let a = f.clean("a");
    let o = f.dry(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "would-delete");
    total(&o, "dry-run", 1, 0, 0);
    assert_eq!(lines(&o).len(), 2, "one item line and the total line");
    assert!(a.is_dir(), "a dry run deletes nothing");
    assert!(!f.rec.exists(), "a dry run writes no record");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "deleted");
    total(&o, "apply", 1, 0, 0);
    assert!(!a.exists(), "the clone is gone under --apply");
    // sc-record: the record holds the printed lines, byte for byte
    assert_eq!(fs::read_to_string(&f.rec).unwrap(), out(&o));
    // a second run finds nothing to do
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(lines(&o).len(), 1);
    total(&o, "apply", 0, 0, 0);
}

#[test]
fn sc_unpushed_one_local_commit_keeps_the_clone_and_the_commit() {
    let f = fix();
    let a = clone_pushed(&f.bare, &f.job_tmp.join("a"));
    fs::write(a.join("f.txt"), b"local work\n").unwrap();
    commit(&a, "local");
    let head = g(&a, &["rev-parse", "HEAD"]);
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "keep unpushed");
    total(&o, "apply", 0, 1, 0);
    assert_eq!(g(&a, &["rev-parse", "HEAD"]), head, "the local commit is still the head");
    assert_eq!(fs::read_to_string(a.join("f.txt")).unwrap(), "local work\n");
}

#[test]
fn sc_tag_a_commit_only_on_a_local_tag_is_unpushed() {
    let f = fix();
    // the tagged commit is on no branch: only the tag reaches it
    let a = f.mk("a", |d| {
        g(d, &["checkout", "-q", "--detach"]);
        commit(d, "tagged");
        g(d, &["tag", "v9"]);
        g(d, &["checkout", "-q", "main"]);
    });
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "keep unpushed");
    assert!(a.is_dir());
    assert_eq!(g(&a, &["rev-parse", "v9"]).len(), 40, "the tag is still there");
}

#[test]
fn sc_stash_a_stash_keeps_the_clone_by_a_ref_lookup_before_and_after_pack_refs() {
    let f = fix();
    let a = f.mk("a", |d| {
        fs::write(d.join("f.txt"), b"v1\n").unwrap();
        commit(d, "f");
        fs::write(d.join("f.txt"), b"wip\n").unwrap();
        g(d, &["stash", "-q"]);
    });
    // the stash ref packed into packed-refs: no `.git/refs/stash` file exists
    let b = f.mk("b", |d| {
        fs::write(d.join("f.txt"), b"v1\n").unwrap();
        commit(d, "f");
        fs::write(d.join("f.txt"), b"wip\n").unwrap();
        g(d, &["stash", "-q"]);
        g(d, &["pack-refs", "--all"]);
    });
    // the second clone holds no loose stash ref: a file stat of `.git/refs/stash` finds no stash there
    assert!(!b.join(".git/refs/stash").exists(), "the packed clone has no loose stash ref");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "keep stash");
    item(&o, "b", "keep stash");
    total(&o, "apply", 0, 2, 0);
    assert!(a.is_dir() && b.is_dir());
}

#[test]
fn sc_no_remote_a_clone_with_no_remote_is_kept_whatever_its_refs_say() {
    let f = fix();
    // a local commit and no remote to push it to
    let a = clone_dir(&f.bare, &f.job_tmp.join("a"));
    g(&a, &["remote", "remove", "origin"]);
    commit(&a, "local");
    // no remote, and a leftover remote-tracking ref that reaches its only commit: a plain `--remotes` check would
    // let this clone go (the control below). The no-remote keep names the reason; with it removed, `a` and `b`
    // print `keep unpushed` (the program's own `rev-list --all --not` with no remote names no tracking ref).
    let b = clone_dir(&f.bare, &f.job_tmp.join("b"));
    g(&b, &["remote", "remove", "origin"]);
    g(&b, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    assert_eq!(g(&b, &["rev-list", "HEAD", "--branches", "--tags", "--not", "--remotes"]), "", "the control: a plain `--remotes` check finds nothing unpushed");
    let c = f.clean("c");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "keep no-remote");
    item(&o, "b", "keep no-remote");
    item(&o, "c", "deleted");
    total(&o, "apply", 1, 2, 0);
    assert!(a.is_dir() && b.is_dir() && !c.exists(), "a clone with no remote stays, whatever its refs say");
    assert_eq!(g(&a, &["log", "-1", "--format=%s"]), "local", "the local commit is still there");
}

#[test]
fn sc_dirty_a_changed_tracked_file_and_an_untracked_file_each_keep_the_clone() {
    let f = fix();
    let a = f.mk("a", |d| {
        fs::write(d.join("f.txt"), b"v1\n").unwrap();
        commit(d, "f");
        fs::write(d.join("f.txt"), b"v2\n").unwrap();
    });
    let b = f.clean("b");
    fs::write(b.join("new.txt"), b"n\n").unwrap();
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "keep dirty");
    item(&o, "b", "keep dirty");
    total(&o, "apply", 0, 2, 0);
    assert_eq!(fs::read_to_string(a.join("f.txt")).unwrap(), "v2\n");
    assert!(b.join("new.txt").is_file());
}

#[test]
fn sc_ignored_only_ignored_files_outside_build_output_keep_the_clone() {
    let f = fix();
    let rule = |d: &Path, r: &str| {
        fs::write(d.join(".gitignore"), format!("{r}\n")).unwrap();
        commit(d, "ignore rule");
    };
    let i1 = f.mk("i1", |d| {
        rule(d, "secret.env");
        fs::write(d.join("secret.env"), b"kept-by-hand\n").unwrap();
    });
    let i2 = f.mk("i2", |d| {
        rule(d, "/target");
        fs::create_dir_all(d.join("target/debug")).unwrap();
        fs::write(d.join("target/CACHEDIR.TAG"), TAG).unwrap();
        fs::write(d.join("target/debug/x.o"), b"o\n").unwrap();
    });
    let i3 = f.mk("i3", |d| {
        rule(d, "/target");
        fs::create_dir_all(d.join("target")).unwrap();
        fs::write(d.join("target/x.o"), b"o\n").unwrap();
    });
    let i4 = f.mk("i4", |d| {
        rule(d, "/node_modules");
        fs::create_dir_all(d.join("node_modules/pkg")).unwrap();
        fs::write(d.join("node_modules/pkg/index.js"), b"j\n").unwrap();
    });
    // a folder named node_modules at any depth is build output too (WAITING-385 A names node_modules, with no
    // depth; an installed-package folder is one wherever a package installs it)
    let i5 = f.mk("i5", |d| {
        rule(d, "node_modules");
        fs::create_dir_all(d.join("src/node_modules/pkg")).unwrap();
        fs::write(d.join("src/node_modules/pkg/index.js"), b"j\n").unwrap();
    });
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "i1", "keep ignored-files");
    item(&o, "i2", "deleted");
    item(&o, "i3", "keep ignored-files");
    item(&o, "i4", "deleted");
    item(&o, "i5", "deleted");
    total(&o, "apply", 3, 2, 0);
    assert!(i1.is_dir() && i3.is_dir(), "an ignored file outside build output keeps its clone; an untagged target is not build output");
    assert!(!i2.exists() && !i4.exists() && !i5.exists(), "a cargo-tagged target and a node_modules folder, at the top or below it, are build output");
}

#[test]
fn sc_nested_another_git_entry_anywhere_below_the_top_keeps_the_clone() {
    let f = fix();
    let a = f.clean("a");
    let n = a.join("vendor/x");
    fs::create_dir_all(&n).unwrap();
    git_init(&n);
    fs::write(n.join("f"), b"n\n").unwrap();
    commit(&n, "n");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "keep nested-repo");
    assert!(n.join(".git").is_dir());
}

#[test]
fn sc_nested_a_repo_spelled_dot_git_in_capitals_or_a_bare_repo_inside_build_output_keeps_the_clone() {
    let f = fix();
    let rule = |d: &Path, r: &str| {
        fs::write(d.join(".gitignore"), format!("{r}\n")).unwrap();
        commit(d, "ignore rule");
    };
    // a: a nested repo whose git folder is spelled `.GIT` (a case-insensitive file system finds it), kept in an
    // ignored folder, so `git status` shows only the ignored folder
    let a = f.mk("a", |d| rule(d, "node_modules"));
    let n = a.join("node_modules/inner");
    fs::create_dir_all(&n).unwrap();
    git_init(&n);
    fs::write(n.join("f"), b"n\n").unwrap();
    commit(&n, "unpushed work of the nested repo");
    fs::rename(n.join(".git"), n.join(".GIT")).unwrap();
    // b: only a gitfile spelled `.GIT` (a nested checkout whose git folder lies elsewhere): a name check alone sees it
    let b = f.mk("b", |d| rule(d, "node_modules"));
    fs::create_dir_all(b.join("node_modules/linked")).unwrap();
    fs::write(b.join("node_modules/linked/.GIT"), b"gitdir: ../../../elsewhere\n").unwrap();
    // c: a bare repo with no `.git` entry in ignored build output
    let c = f.mk("c", |d| rule(d, "node_modules"));
    bare_clone(&f.bare, &c.join("node_modules/pkg/bare.git"));
    // control: the same ignored folder holding no repo is build output, and the clone goes
    let ok = f.mk("ok", |d| rule(d, "node_modules"));
    fs::create_dir_all(ok.join("node_modules/pkg")).unwrap();
    fs::write(ok.join("node_modules/pkg/index.js"), b"j\n").unwrap();
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "keep nested-repo");
    item(&o, "b", "keep nested-repo");
    item(&o, "c", "keep nested-repo");
    item(&o, "ok", "deleted");
    total(&o, "apply", 1, 3, 0);
    assert!(n.join(".GIT").exists() && b.join("node_modules/linked/.GIT").is_file() && c.join("node_modules/pkg/bare.git").is_dir());
    assert!(!ok.exists());
}

#[test]
fn sc_worktree_a_linked_worktree_and_its_main_clone_are_both_kept_and_every_other_clone_is_kept_unreadable() {
    let f = fix();
    let m = f.clean("m");
    let wt = f.job_tmp.join("wt");
    g(&m, &["worktree", "add", "-q", "-b", "side", &s(&wt)]);
    assert!(wt.join(".git").is_file(), "the worktree holds a `.git` file");
    // a clone that borrows from nothing: it is kept `unreadable` while a linked worktree is a candidate, since the
    // read of an alternates file below the worktree's `.git` file fails like an unreadable file (known limits)
    let ok = f.clean("ok");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "m", "keep has-worktrees");
    item(&o, "wt", "keep linked-worktree");
    item(&o, "ok", "keep unreadable");
    total(&o, "apply", 0, 3, 0);
    assert!(m.is_dir() && wt.is_dir() && ok.is_dir());
}

#[test]
fn sc_worktree_depth3_a_linked_worktree_below_depth_2_is_not_listed_and_keeps_nothing_unreadable() {
    // at depth 1 or 2 a linked worktree is a candidate whose alternates read fails, which keeps the other clones
    // `unreadable` (the arm above). At depth 3 it is not a candidate, and the scan enters folders only (its `.git`
    // is a file), so no read fails for it: the clone beside it is judged as usual
    let f = fix();
    let m = f.clean("m");
    let wt = f.job_tmp.join("q/r/wt");
    g(&m, &["worktree", "add", "-q", "-b", "side", &s(&wt)]);
    assert!(wt.join(".git").is_file(), "the worktree holds a `.git` file");
    let ok = f.clean("ok");
    let o = f.dry(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "m", "keep has-worktrees");
    item(&o, "ok", "would-delete");
    total(&o, "dry-run", 1, 1, 0);
    assert_eq!(lines(&o).len(), 3, "no item line for the worktree or the folders above it: {:?}", lines(&o));
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "m", "keep has-worktrees");
    item(&o, "ok", "deleted");
    total(&o, "apply", 1, 1, 0);
    assert!(m.is_dir() && wt.join(".git").is_file(), "the main clone and the worktree below depth 2 stay");
    assert!(!ok.exists(), "the clone beside the worktree is judged as usual");
}

#[test]
fn sc_submodule_a_clone_with_a_submodule_is_kept() {
    let f = fix();
    let allow = ["protocol.file.allow", "always"].join("=");
    let a = f.mk("a", |d| {
        g(d, &["-c", &allow, "submodule", "add", "-q", &s(&f.bare), "sub"]);
        commit(d, "sub");
    });
    assert!(a.join(".git/modules").is_dir());
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "keep has-submodules");
    assert!(a.is_dir());
}

#[test]
fn sc_alternates_a_shared_clone_and_its_source_are_both_kept() {
    let f = fix();
    let src = f.clean("src");
    let dep = f.job_tmp.join("dep");
    g(&f.job_tmp, &["clone", "-q", "--shared", &s(&src), "dep"]);
    assert!(fs::read_to_string(dep.join(".git/objects/info/alternates")).unwrap().contains(".git/objects"), "the dependent clone names the source's object store");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "src", "keep alternates-source");
    item(&o, "dep", "keep alternates-source");
    total(&o, "apply", 0, 2, 0);
    assert!(src.is_dir() && dep.is_dir());
}

#[test]
fn sc_alt_unreadable_an_alternates_entry_that_cannot_be_read_keeps_every_clone() {
    let f = fix();
    let a = f.clean("a");
    let b = f.clean("b");
    // an entry that is not a regular file: it exists and cannot be read, on any runner
    let alt = b.join(".git/objects/info/alternates");
    fs::create_dir_all(&alt).unwrap();
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "keep unreadable");
    item(&o, "b", "keep unreadable");
    total(&o, "apply", 0, 2, 0);
    assert!(a.is_dir() && b.is_dir(), "every clone stays: any of them could be the source the entry names");
    // the same under --only: the limit does not reach the alternates read
    let o = f.cmd(now_ms() + 3_600_000, &["--only", "a"]).args(f.applying()).output().unwrap();
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "keep unreadable");
    no_item(&o, "b");
    assert!(a.is_dir() && b.is_dir(), "a run naming one clone deletes nothing while an alternates entry cannot be read");
    if root_runner() {
        eprintln!("skipped: the effective uid is 0 and file modes are ignored");
        return;
    }
    // a regular file no user can read
    fs::remove_dir(&alt).unwrap();
    fs::write(&alt, "/no-such-store/objects\n").unwrap();
    fs::set_permissions(&alt, fs::Permissions::from_mode(0o000)).unwrap();
    let _m = Mode(b.clone(), 0o600);
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "keep unreadable");
    item(&o, "b", "keep unreadable");
    total(&o, "apply", 0, 2, 0);
    assert!(a.is_dir() && b.is_dir(), "every clone stays");
}

/// Remove whatever is at `p` (a folder, a file or a link), then make `p` a symbolic link to `target`.
fn relink(p: &Path, target: &Path) {
    match fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(p).unwrap(),
        Ok(_) => fs::remove_file(p).unwrap(),
        Err(_) => {}
    }
    std::os::unix::fs::symlink(target, p).unwrap();
}

/// One commit in `w` on a detached head: the commit is reachable from no branch of the store `w` shares.
fn commit_detached(w: &Path) {
    g(w, &["checkout", "-q", "--detach"]);
    fs::write(w.join("work.txt"), b"unsaved\n").unwrap();
    commit(w, "made through a shared store");
}

/// The run keeps both repos of a pair whose second one shares the first one's store, and both stay on disk.
fn pair_kept(f: &Fix, o: &Path, w: &Path) {
    let r = f.apply(&[]);
    assert_eq!(code(&r), 0, "{}", err(&r));
    item(&r, "o", "keep alternates-source");
    item(&r, "w", "keep alternates-source");
    total(&r, "apply", 0, 2, 0);
    assert!(o.join(".git").is_dir() && w.join(".git").is_dir(), "both repos stay on disk");
}

#[test]
fn sc_store_link_a_link_at_objects_refs_or_packed_refs_keeps_the_repo_it_names() {
    // each name alone: git reads that part of the repo from the other repo's folder
    for name in ["objects", "refs", "packed-refs"] {
        let f = fix();
        let o = f.clean("o");
        g(&o, &["pack-refs", "--all"]);
        let w = f.clean("w");
        relink(&w.join(".git").join(name), &o.join(".git").join(name));
        if name == "objects" {
            commit_detached(&w);
        }
        pair_kept(&f, &o, &w);
        if name == "objects" {
            g(&w, &["cat-file", "-t", "HEAD"]);
        }
    }
}

#[test]
fn sc_store_link_a_git_new_workdir_layout_keeps_the_repo_it_names() {
    let f = fix();
    let o = f.clean("o");
    let w = f.clean("w");
    for name in ["objects", "refs", "config"] {
        relink(&w.join(".git").join(name), &o.join(".git").join(name));
    }
    commit_detached(&w);
    pair_kept(&f, &o, &w);
    reads_objects(&w);
}

#[test]
fn sc_store_commondir_a_commondir_file_keeps_the_repo_it_names() {
    let f = fix();
    let o = f.clean("o");
    let w = f.clean("w");
    for name in ["objects", "refs", "config", "packed-refs"] {
        let p = w.join(".git").join(name);
        match fs::symlink_metadata(&p) {
            Ok(m) if m.is_dir() => fs::remove_dir_all(&p).unwrap(),
            Ok(_) => fs::remove_file(&p).unwrap(),
            Err(_) => {}
        }
    }
    fs::write(w.join(".git/commondir"), format!("{}\n", s(&o.join(".git")))).unwrap();
    commit_detached(&w);
    pair_kept(&f, &o, &w);
    reads_objects(&w);
    // a relative line is taken from the repo folder
    fs::write(w.join(".git/commondir"), "../../o/.git\n").unwrap();
    pair_kept(&f, &o, &w);
}

#[test]
fn sc_store_commondir_one_that_cannot_be_read_keeps_every_clone() {
    let f = fix();
    let a = f.clean("a");
    let b = f.clean("b");
    // a folder at `commondir`: it exists and is no file
    fs::create_dir_all(b.join(".git/commondir")).unwrap();
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "keep unreadable");
    item(&o, "b", "keep unreadable");
    total(&o, "apply", 0, 2, 0);
    assert!(a.is_dir() && b.is_dir());
}

#[test]
fn sc_store_link_a_link_below_the_top_of_the_repo_folder_keeps_the_repo_it_names() {
    // a link at any depth of the repo folder names a store: the pack folder, one fan-out folder, a ref file, and
    // the `.git` entry itself
    for what in ["pack", "fan-out", "ref", "git-entry"] {
        println!("case {what}");
        let f = fix();
        let o = f.clean("o");
        let w = if what == "git-entry" {
            let w = f.job_tmp.join("w");
            fs::create_dir_all(&w).unwrap();
            relink(&w.join(".git"), &o.join(".git"));
            w
        } else {
            f.clean("w")
        };
        match what {
            "pack" => {
                relink(&w.join(".git/objects/pack"), &o.join(".git/objects/pack"));
                commit_detached(&w);
                g(&w, &["repack", "-q", "-d"]);
            }
            "fan-out" => {
                let blob = f.t.0.join("blob.txt");
                fs::write(&blob, b"loose\n").unwrap();
                let fan = g(&o, &["hash-object", "-w", &s(&blob)])[..2].to_string();
                relink(&w.join(".git/objects").join(&fan), &o.join(".git/objects").join(&fan));
            }
            "ref" => relink(&w.join(".git/refs/heads/main"), &o.join(".git/refs/heads/main")),
            _ => {}
        }
        let r = f.apply(&[]);
        assert_eq!(code(&r), 0, "{what}: {}", err(&r));
        item(&r, "o", "keep alternates-source");
        item(&r, "w", if what == "git-entry" { "keep linked-worktree" } else { "keep alternates-source" });
        total(&r, "apply", 0, 2, 0);
        assert!(o.join(".git").is_dir() && w.join(".git").exists(), "{what}: both stay on disk");
        if what == "pack" {
            g(&w, &["cat-file", "-t", "HEAD"]);
        }
    }
}

#[test]
fn sc_store_link_a_link_that_leads_inside_its_own_repo_folder_keeps_nothing_extra() {
    let f = fix();
    let w = f.clean("w");
    relink(&w.join(".git/hooks-link"), Path::new("hooks"));
    relink(&w.join(".git/objects/pack-link"), Path::new("pack"));
    relink(&w.join(".git/info-abs"), &w.join(".git/info"));
    // a dangling link that stays inside (as the `HEAD` link of an unborn branch does) names nothing either
    relink(&w.join(".git/unborn"), Path::new("refs/heads/none"));
    let ok = f.clean("ok");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "w", "deleted");
    item(&o, "ok", "deleted");
    total(&o, "apply", 2, 0, 0);
    assert!(!w.exists() && !ok.exists());
}

#[test]
fn sc_store_link_a_link_that_cannot_be_resolved_keeps_every_clone() {
    // a dangling link that leads outside the repo folder, one that leaves it by a `..`, and a link that loops: the
    // store each names is unknown
    for (name, target) in [("dangling", "/no-such-target-of-the-arm"), ("dangling-dots", "../../no-such-target"), ("loop", "loop")] {
        println!("case {name}");
        let f = fix();
        let a = f.clean("a");
        let b = f.clean("b");
        relink(&a.join(".git").join(if name == "loop" { "loop" } else { "gone" }), Path::new(target));
        let o = f.apply(&[]);
        assert_eq!(code(&o), 0, "{name}: {}", err(&o));
        item(&o, "a", "keep unreadable");
        item(&o, "b", "keep unreadable");
        total(&o, "apply", 0, 2, 0);
        assert!(a.is_dir() && b.is_dir(), "{name}: every clone stays");
    }
}

#[test]
fn sc_store_link_the_walk_bound_keeps_every_clone() {
    // in-process: no knob reaches the binary. A dry run, so neither a delete nor the thread guard is reached.
    let f = fix();
    let a = f.clean("a");
    let b = f.clean("b");
    let r = f.inproc(false, Limits { job_tmp_visited: 10_000, inner_visited: 10_000, link_visited: 10_000 }, &|_| {});
    assert_eq!(r.code, 0, "{:?}", r.stderr.as_deref());
    item_in(&r.lines, "a", "would-delete");
    item_in(&r.lines, "b", "would-delete");
    // the walk of a repo folder visits more than ten entries: past the bound no link is known, so every clone stays
    let r = f.inproc(false, Limits { job_tmp_visited: 10_000, inner_visited: 10_000, link_visited: 10 }, &|_| {});
    assert_eq!(r.code, 0, "{:?}", r.stderr.as_deref());
    assert!(r.stderr.is_none(), "{:?}", r.stderr);
    item_in(&r.lines, "a", "keep unreadable");
    item_in(&r.lines, "b", "keep unreadable");
    total_in(&r.lines, "dry-run", 0, 2, 0);
    assert!(a.is_dir() && b.is_dir());
}

#[test]
fn sc_store_scan_a_repo_below_depth_2_that_shares_a_store_keeps_the_repo_it_names() {
    // the scan reads a repo that is not a candidate too: a link below the top, a `commondir` file, and a bare folder
    // known by `HEAD` and `commondir` only
    for what in ["link", "commondir", "bare-commondir"] {
        println!("case {what}");
        let f = fix();
        let o = f.clean("o");
        match what {
            "link" => {
                let d = clone_pushed(&f.bare, &f.job_tmp.join("q/r/d"));
                relink(&d.join(".git/objects/pack"), &o.join(".git/objects/pack"));
            }
            "commondir" => {
                let d = clone_pushed(&f.bare, &f.job_tmp.join("q/r/d"));
                fs::write(d.join(".git/commondir"), format!("{}\n", s(&o.join(".git")))).unwrap();
            }
            _ => {
                let d = f.job_tmp.join("u/v/d.git");
                fs::create_dir_all(&d).unwrap();
                fs::write(d.join("HEAD"), b"ref: refs/heads/main\n").unwrap();
                fs::write(d.join("commondir"), format!("{}\n", s(&o.join(".git")))).unwrap();
            }
        }
        let ok = f.clean("ok");
        let r = f.apply(&[]);
        assert_eq!(code(&r), 0, "{what}: {}", err(&r));
        item(&r, "o", "keep alternates-source");
        item(&r, "ok", "deleted");
        total(&r, "apply", 1, 1, 0);
        assert!(o.join(".git").is_dir() && !ok.exists(), "{what}: the repo the other names stays, the clone nothing names goes");
    }
}

/// A `--shared` (or `--shared --bare`) clone of `src` made at `dest`, parents created.
fn borrow(src: &Path, dest: &Path, bare: bool) {
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    let mut a = vec!["clone", "-q", "--shared"];
    if bare {
        a.push("--bare");
    }
    let (sp, dp) = (s(src), s(dest));
    a.extend([sp.as_str(), dp.as_str()]);
    g(dest.parent().unwrap(), &a);
}

/// The borrower still reads its objects (they live in the source's object store).
fn reads_objects(repo: &Path) {
    assert_eq!(g(repo, &["cat-file", "-t", "HEAD"]), "commit", "the borrower still reads the commit it borrows");
}

/// Does the borrower read the commit it borrows through its alternates file as that file stands? The control of the
/// arms on how a line is read: the real git's own answer.
fn git_reads(repo: &Path) -> bool {
    gitcmd(repo, &["cat-file", "-t", "HEAD"]).output().unwrap().status.success()
}

/// The alternates file of the borrower `dep` (a work tree clone), holding `text`.
fn alternates_of(dep: &Path, text: impl AsRef<[u8]>) {
    fs::write(dep.join(".git/objects/info/alternates"), text).unwrap();
}

#[test]
fn sc_borrowers_a_repo_below_depth_2_keeps_the_clone_whose_objects_it_borrows() {
    let f = fix();
    // a `--shared` clone at depth 3: not a candidate, and it borrows the objects of the depth-1 clone `src`
    let src = f.clean("src");
    let deep = f.job_tmp.join("q/r/borrow");
    borrow(&src, &deep, false);
    // a bare borrower at depth 4
    let src2 = f.clean("src2");
    let bare = f.job_tmp.join("u/v/w/bare.git");
    borrow(&src2, &bare, true);
    // a borrower nested inside a kept clone `k` (kept `nested-repo`): its source must stay too
    let src3 = f.clean("src3");
    let k = f.clean("k");
    let nested = k.join("vendor/nb");
    borrow(&src3, &nested, false);
    // chained: `mid` lies outside the roots and borrows from `src4`; the borrower in the job tmp names only `mid`
    let src4 = f.clean("src4");
    let mid = f.t.0.join("outside/mid");
    borrow(&src4, &mid, false);
    let chain = f.job_tmp.join("c/d/chain");
    borrow(&mid, &chain, false);
    let ok = f.clean("ok");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    for rel in ["src", "src2", "src3", "src4"] {
        item(&o, rel, "keep alternates-source");
    }
    item(&o, "k", "keep nested-repo");
    item(&o, "ok", "deleted");
    total(&o, "apply", 1, 5, 0);
    assert!(!ok.exists(), "a clone nothing borrows from goes");
    for repo in [&src, &src2, &src3, &src4, &k] {
        assert!(repo.join(".git").is_dir(), "every clone a borrower names is still on disk");
    }
    for repo in [&deep, &bare, &nested, &chain] {
        reads_objects(repo);
    }
}

#[test]
fn sc_borrowers_a_borrower_kept_inside_a_bare_repo_or_a_git_folder_keeps_its_source() {
    let f = fix();
    // a bare repo at depth 3 (not a candidate) holding a bare borrower of `src1`
    let src1 = f.clean("src1");
    let store = f.job_tmp.join("x/y/store.git");
    bare_clone(&f.bare, &store);
    let inner = store.join("inner.git");
    borrow(&src1, &inner, true);
    // a clone `host` whose own `.git` folder holds a bare borrower of `src2` (not the `modules` folder): the clone
    // holds a repo of its own, so it is kept `nested-repo`, and the source the borrower names stays too
    let src2 = f.clean("src2");
    let host = f.clean("host");
    let inner2 = host.join(".git/inner2.git");
    borrow(&src2, &inner2, true);
    let ok = f.clean("ok");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "src1", "keep alternates-source");
    item(&o, "src2", "keep alternates-source");
    item(&o, "host", "keep nested-repo");
    item(&o, "ok", "deleted");
    total(&o, "apply", 1, 3, 0);
    assert!(src1.join(".git").is_dir() && src2.join(".git").is_dir(), "the sources the borrowers name are still on disk");
    assert!(host.join(".git").is_dir() && !ok.exists(), "the clone holding a repo stays; a clone nothing borrows from goes");
    reads_objects(&inner);
    reads_objects(&inner2);
}

#[test]
fn sc_borrowers_a_bare_borrower_with_a_linked_head_or_a_linked_objects_keeps_its_source() {
    // git accepts a bare repo whose `HEAD` is a link to a ref, or whose `objects` is a link to the folder
    let f = fix();
    let src1 = f.clean("src1");
    let sym_head = f.job_tmp.join("u/v/sym-head.git");
    borrow(&src1, &sym_head, true);
    fs::remove_file(sym_head.join("HEAD")).unwrap();
    std::os::unix::fs::symlink("refs/heads/main", sym_head.join("HEAD")).unwrap();
    reads_objects(&sym_head);
    let src2 = f.clean("src2");
    let sym_obj = f.job_tmp.join("u/v/sym-objects.git");
    borrow(&src2, &sym_obj, true);
    fs::rename(sym_obj.join("objects"), sym_obj.join("objects-real")).unwrap();
    std::os::unix::fs::symlink("objects-real", sym_obj.join("objects")).unwrap();
    reads_objects(&sym_obj);
    let ok = f.clean("ok");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "src1", "keep alternates-source");
    item(&o, "src2", "keep alternates-source");
    item(&o, "ok", "deleted");
    total(&o, "apply", 1, 2, 0);
    assert!(src1.join(".git").is_dir() && src2.join(".git").is_dir(), "the sources the borrowers name are still on disk");
    assert!(!ok.exists());
    reads_objects(&sym_head);
    reads_objects(&sym_obj);
}

#[test]
fn sc_borrowers_a_relative_alternates_line_is_taken_from_the_real_folder_of_a_linked_objects() {
    // git takes a relative alternates line from the REAL folder of the object store, not from the path as spelled:
    // a borrower whose `objects` is a link to a folder at another depth names its source by a line that resolves only
    // from where the folder lies. From the link's spelling the same line names a folder that is not there, so the
    // source would not be named, and it would be deleted.
    let f = fix();
    // a bare borrower at depth 3: its store really lies at `u/real`
    let src = f.clean("src");
    let b = f.job_tmp.join("u/v/b.git");
    borrow(&src, &b, true);
    let real = f.job_tmp.join("u/real");
    fs::rename(b.join("objects"), &real).unwrap();
    std::os::unix::fs::symlink("../../real", b.join("objects")).unwrap();
    fs::write(real.join("info/alternates"), "../../src/.git/objects\n").unwrap();
    // a work tree borrower at depth 3: its store really lies at `p/real`
    let src2 = f.clean("src2");
    let w = f.job_tmp.join("p/q/w");
    borrow(&src2, &w, false);
    let real2 = f.job_tmp.join("p/real");
    fs::rename(w.join(".git/objects"), &real2).unwrap();
    std::os::unix::fs::symlink("../../../real", w.join(".git/objects")).unwrap();
    fs::write(real2.join("info/alternates"), "../../src2/.git/objects\n").unwrap();
    // the control: from each link's spelling its line names a folder that is not there
    assert!(!f.job_tmp.join("u/v/src").exists() && !f.job_tmp.join("p/q/w/src2").exists(), "the spelling of each link is not the base of its line");
    reads_objects(&b);
    reads_objects(&w);
    let ok = f.clean("ok");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "src", "keep alternates-source");
    item(&o, "src2", "keep alternates-source");
    item(&o, "ok", "deleted");
    total(&o, "apply", 1, 2, 0);
    assert!(src.join(".git").is_dir() && src2.join(".git").is_dir(), "the sources the borrowers name are still on disk");
    assert!(!ok.exists(), "a clone nothing borrows from goes");
    reads_objects(&b);
    reads_objects(&w);
}

#[test]
fn sc_borrowers_an_alternates_line_spelled_through_another_path_of_the_same_folder_keeps_its_source() {
    // the macOS firmlink: `/System/Volumes/Data/<path>` is the folder `<path>`, and realpath keeps the prefix
    let data = Path::new("/System/Volumes/Data");
    let f = fix();
    let src = f.clean("src");
    let spelled = PathBuf::from(format!("{}{}", data.display(), s(&src.join(".git/objects"))));
    if !data.is_dir() || !spelled.is_dir() || !spelled.canonicalize().is_ok_and(|c| c.starts_with(data)) {
        eprintln!("skipped: no /System/Volumes/Data spelling of a folder that realpath keeps (not macOS)");
        return;
    }
    let dep = f.job_tmp.join("q/r/dep");
    borrow(&src, &dep, false);
    fs::write(dep.join(".git/objects/info/alternates"), format!("{}\n", s(&spelled))).unwrap();
    reads_objects(&dep);
    // a store that is GONE, spelled the same way: the line does not start with the candidate's own path, so only the
    // identity of the folders that exist on it keeps that clone
    let x = f.clean("x");
    let gone = f.job_tmp.join("q/r/gone");
    borrow(&x, &gone, false);
    let spelled_gone = format!("{}{}", data.display(), s(&x.join("sub/.git/objects")));
    fs::write(gone.join(".git/objects/info/alternates"), format!("{spelled_gone}\n")).unwrap();
    assert!(!x.join("sub").exists() && !Path::new(&spelled_gone).starts_with(&x), "the control: the store of that line is gone and the line is not spelled through the clone's own path");
    let ok = f.clean("ok");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "src", "keep alternates-source");
    item(&o, "x", "keep alternates-source");
    item(&o, "ok", "deleted");
    total(&o, "apply", 1, 2, 0);
    assert!(src.join(".git").is_dir() && x.join(".git").is_dir() && !ok.exists(), "the source spelled through the firmlink and the clone above a gone store spelled that way stay");
    reads_objects(&dep);
}

#[test]
fn sc_borrowers_a_submodule_repo_that_borrows_keeps_its_source() {
    // the submodule's own repo lives in `host/.git/modules/sub` and names `src` in its alternates
    let f = fix();
    let src = f.clean("src");
    let allow = ["protocol.file.allow", "always"].join("=");
    let host = f.mk("host", |d| {
        g(d, &["-c", &allow, "submodule", "add", "-q", "--reference", &s(&src), &s(&f.bare), "sub"]);
        commit(d, "sub");
    });
    let alt = fs::read_to_string(host.join(".git/modules/sub/objects/info/alternates")).unwrap();
    assert!(alt.contains("src/.git/objects"), "the submodule repo names the object store of src");
    let ok = f.clean("ok");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "host", "keep has-submodules");
    item(&o, "src", "keep alternates-source");
    item(&o, "ok", "deleted");
    total(&o, "apply", 1, 2, 0);
    assert!(host.is_dir() && src.join(".git").is_dir() && !ok.exists());
}

#[test]
fn sc_store_cap_more_than_1000_stores_keeps_every_clone() {
    let f = fix();
    let dep = f.clean("dep");
    let ok = f.clean("ok");
    let alt = dep.join(".git/objects/info/alternates");
    let stores = |n: usize| (0..n).map(|i| format!("/no-such-store/{i}/objects\n")).collect::<String>();
    // 1001 distinct stores: the scan gives up, so every clone stays (`dep` names them itself)
    fs::write(&alt, stores(1001)).unwrap();
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "dep", "keep unreadable");
    item(&o, "ok", "keep unreadable");
    total(&o, "apply", 0, 2, 0);
    assert!(dep.is_dir() && ok.is_dir());
    // twin: 1000 stores are within the cap, so the scan is complete and `ok` goes
    fs::write(&alt, stores(1000)).unwrap();
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "dep", "keep alternates-source");
    item(&o, "ok", "deleted");
    assert!(dep.is_dir() && !ok.exists());
}

#[test]
fn sc_scan_unreadable_a_folder_the_scan_cannot_read_keeps_every_clone() {
    if root_runner() {
        eprintln!("skipped: the effective uid is 0 and file modes are ignored");
        return;
    }
    let f = fix();
    let a = f.clean("a");
    let b = f.clean("b");
    // a plain folder at depth 2 that is not a repo: the candidate walk skips it, the repo scan cannot read it
    let locked = f.job_tmp.join("u/locked");
    fs::create_dir_all(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let _m = Mode(locked.clone(), 0o700);
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "keep unreadable");
    item(&o, "b", "keep unreadable");
    total(&o, "apply", 0, 2, 0);
    assert!(a.is_dir() && b.is_dir(), "a folder that cannot be read may hold a borrower: every clone stays");
}

#[test]
fn sc_alt_gone_a_gone_store_keeps_the_clone_on_its_path_and_a_path_that_cannot_be_resolved_keeps_every_clone() {
    // a store that is gone names no folder: nothing is borrowed from it. The line is matched as spelled and the
    // folders above the store that exist are matched by identity, so the candidate on the spelled path stays, and a
    // candidate whose own file names a store stays too; the run goes on.
    let f = fix();
    let x = f.clean("x");
    let dep = f.job_tmp.join("q/r/dep");
    borrow(&x, &dep, false);
    fs::write(dep.join(".git/objects/info/alternates"), format!("{}/sub/.git/objects\n", s(&x))).unwrap();
    let holder = f.clean("holder");
    fs::write(holder.join(".git/objects/info/alternates"), "/no-such-store/objects\n").unwrap();
    let ok = f.clean("ok");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "holder", "keep alternates-source");
    item(&o, "ok", "deleted");
    item(&o, "x", "keep alternates-source");
    total(&o, "apply", 1, 2, 0);
    assert!(x.join(".git").is_dir() && holder.is_dir() && !ok.exists(), "a gone store keeps the clone on its spelled path and the clone whose file names it; a clone it does not touch goes");
    // a link that points at itself on the way to a store: the path cannot be resolved, so the store is unknown and
    // every clone stays
    let f = fix();
    let a = f.clean("a");
    let b = f.clean("b");
    std::os::unix::fs::symlink("loop", f.job_tmp.join("loop")).unwrap();
    let ldep = f.job_tmp.join("q/r/ldep");
    borrow(&a, &ldep, false);
    fs::write(ldep.join(".git/objects/info/alternates"), format!("{}/loop/../a/.git/objects\n", s(&f.job_tmp))).unwrap();
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "keep unreadable");
    item(&o, "b", "keep unreadable");
    total(&o, "apply", 0, 2, 0);
    assert!(a.is_dir() && b.is_dir(), "a path that cannot be resolved may name any clone: every clone stays");
    if root_runner() {
        eprintln!("skipped the unexamined part: the effective uid is 0 and file modes are ignored");
        return;
    }
    // a store path that cannot be examined (a folder of mode 000 on the way): the store may be there, so every clone
    // stays
    let f = fix();
    let a = f.clean("a");
    let b = f.clean("b");
    let locked = f.t.0.join("locked");
    fs::create_dir_all(locked.join("store/objects")).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let _m = Mode(locked.clone(), 0o700);
    fs::write(a.join(".git/objects/info/alternates"), format!("{}/store/objects\n", s(&locked))).unwrap();
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "keep unreadable");
    item(&o, "b", "keep unreadable");
    total(&o, "apply", 0, 2, 0);
    assert!(a.is_dir() && b.is_dir(), "a store that may be there but cannot be examined keeps every clone");
}

// ---- how an alternates line is read (word check round 8): as git reads it, and resolved through the file system
// (a link first, then a `..` after it)

#[test]
fn sc_alt_quoted_a_line_in_quotes_is_unquoted_and_names_its_store() {
    // git un-quotes a line that starts with `"` by its C-quote rules. Read as a plain line, it was a relative path
    // that starts with a quote character: it named a folder that is not there, its source was not named, and the
    // source went.
    let f = fix();
    let src1 = f.clean("src1");
    let dep1 = f.job_tmp.join("q/r/dep1");
    borrow(&src1, &dep1, false);
    alternates_of(&dep1, format!("\"{}\"\n", s(&src1.join(".git/objects"))));
    reads_objects(&dep1);
    // a relative line, in quotes
    let src2 = f.clean("src2");
    let dep2 = f.job_tmp.join("q/r/dep2");
    borrow(&src2, &dep2, false);
    alternates_of(&dep2, "\"../../../../../src2/.git/objects\"\n");
    reads_objects(&dep2);
    // one byte of the path written as three octal digits
    let src3 = f.clean("src3");
    let dep3 = f.job_tmp.join("q/r/dep3");
    borrow(&src3, &dep3, false);
    let store = s(&src3.join(".git/objects"));
    alternates_of(&dep3, format!("\"{}\\163\"\n", store.strip_suffix('s').unwrap()));
    reads_objects(&dep3);
    let ok = f.clean("ok");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "src1", "keep alternates-source");
    item(&o, "src2", "keep alternates-source");
    item(&o, "src3", "keep alternates-source");
    item(&o, "ok", "deleted");
    total(&o, "apply", 1, 3, 0);
    assert!(src1.join(".git").is_dir() && src2.join(".git").is_dir() && src3.join(".git").is_dir(), "each source a quoted line names stays");
    assert!(!ok.exists(), "a clone nothing borrows from goes");
    for dep in [&dep1, &dep2, &dep3] {
        reads_objects(dep);
    }
}

#[test]
fn sc_alt_quoted_a_quoted_line_that_cannot_be_unquoted_keeps_every_clone() {
    // git gives a quoted line with an escape outside its rules, or with no closing quote, up: it then takes the raw
    // line as a relative path that is not there. With text after the closing quote it reads the quoted string by no
    // rule this verb copies. None of the three is resolved with certainty, so every clone stays.
    let f = fix();
    let s1 = f.clean("s1");
    let bad1 = f.job_tmp.join("q/r/bad1");
    borrow(&s1, &bad1, false);
    alternates_of(&bad1, format!("\"{}\\x\"\n", s(&s1.join(".git/objects"))));
    let s2 = f.clean("s2");
    let bad2 = f.job_tmp.join("q/r/bad2");
    borrow(&s2, &bad2, false);
    alternates_of(&bad2, format!("\"{}\n", s(&s2.join(".git/objects"))));
    let s3 = f.clean("s3");
    let bad3 = f.job_tmp.join("q/r/bad3");
    borrow(&s3, &bad3, false);
    alternates_of(&bad3, format!("\"{}\" x\n", s(&s3.join(".git/objects"))));
    // the controls, from the real git: the first two borrowers read nothing through their line, the third reads its store
    assert!(!git_reads(&bad1) && !git_reads(&bad2), "git reads no store through a quoted line outside its rules");
    assert!(git_reads(&bad3), "git reads the quoted string of a line with text after its closing quote");
    let a = f.clean("a");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    for rel in ["a", "s1", "s2", "s3"] {
        item(&o, rel, "keep unreadable");
    }
    total(&o, "apply", 0, 4, 0);
    assert!(a.is_dir() && s1.is_dir() && s2.is_dir() && s3.is_dir(), "a quoted line the verb cannot read keeps every clone");
    // twin: with the three lines gone, the same clones go
    for bad in [&bad1, &bad2, &bad3] {
        fs::remove_file(bad.join(".git/objects/info/alternates")).unwrap();
    }
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    for rel in ["a", "s1", "s2", "s3"] {
        item(&o, rel, "deleted");
    }
    total(&o, "apply", 4, 0, 0);
    assert!(!a.exists() && !s1.exists() && !s2.exists() && !s3.exists());
}

#[test]
fn sc_alt_dots_an_absolute_line_with_a_link_then_dotdot_names_the_store_git_resolves() {
    // git resolves a path through the file system: the link first, then the `..` after it, which lands beside the
    // link's target. The same line folded on paper names the folder beside the link instead: the decoy.
    let f = fix();
    let src = f.clean("d1/src3");
    fs::create_dir_all(f.job_tmp.join("d1/sub")).unwrap();
    std::os::unix::fs::symlink("d1/sub", f.job_tmp.join("lnk")).unwrap();
    let decoy = f.clean("src3");
    let dep = f.job_tmp.join("q/r/dep");
    borrow(&src, &dep, false);
    alternates_of(&dep, format!("{}/lnk/../src3/.git/objects\n", s(&f.job_tmp)));
    // the controls: git reads the store through the link, and the spelled path resolves to the store inside `d1`
    reads_objects(&dep);
    let spelled = f.job_tmp.join("lnk/../src3/.git/objects").canonicalize().unwrap();
    assert_eq!(spelled, src.join(".git/objects").canonicalize().unwrap(), "the control: the link is resolved before the `..`");
    assert_ne!(spelled, decoy.join(".git/objects").canonicalize().unwrap(), "the control: the decoy is another store");
    let ok = f.clean("ok");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "d1/src3", "keep alternates-source");
    item(&o, "src3", "deleted");
    item(&o, "ok", "deleted");
    total(&o, "apply", 2, 1, 0);
    assert!(src.join(".git").is_dir(), "the source git reads is still on disk");
    assert!(!decoy.exists() && !ok.exists(), "the folder the folded text names borrows nothing: it goes like a clone nothing names");
    reads_objects(&dep);
}

#[test]
fn sc_alt_dots_a_relative_line_with_a_link_then_dotdot_names_the_store_git_resolves() {
    // the same line, relative to the real folder of the borrower's object store
    let f = fix();
    let src = f.clean("d2/src4");
    fs::create_dir_all(f.job_tmp.join("d2/sub")).unwrap();
    std::os::unix::fs::symlink("d2/sub", f.job_tmp.join("lnk2")).unwrap();
    let decoy = f.clean("src4");
    let dep = f.job_tmp.join("q/r/dep");
    borrow(&src, &dep, false);
    alternates_of(&dep, "../../../../../lnk2/../src4/.git/objects\n");
    reads_objects(&dep);
    let ok = f.clean("ok");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "d2/src4", "keep alternates-source");
    item(&o, "src4", "deleted");
    item(&o, "ok", "deleted");
    total(&o, "apply", 2, 1, 0);
    assert!(src.join(".git").is_dir() && !decoy.exists() && !ok.exists());
    reads_objects(&dep);
}

#[test]
fn sc_alt_nonutf8_a_line_holding_a_byte_that_is_not_utf8_names_its_store() {
    // a line is bytes: a name with a byte that is not UTF-8 comes through as it is. The default macOS file system
    // refuses such a name, so the arm runs where a file system takes it; the decoder is pinned by the unit tests of
    // `scratch.rs` either way.
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    let f = fix();
    let name = OsString::from_vec(b"s\xffp".to_vec());
    let src = f.job_tmp.join(&name);
    let made = gitcmd(&f.job_tmp, &["clone", "-q", "--no-hardlinks", &s(&f.bare)]).arg(&name).output().unwrap();
    if !made.status.success() {
        eprintln!("skipped: the file system refuses a folder name with a byte that is not UTF-8");
        return;
    }
    set_remote(&src, URL);
    let dep = f.job_tmp.join("q/r/dep");
    fs::create_dir_all(dep.parent().unwrap()).unwrap();
    let made = gitcmd(&f.job_tmp, &["clone", "-q", "--shared"]).arg(&src).arg("q/r/dep").output().unwrap();
    assert!(made.status.success(), "the borrower is cloned: {}", String::from_utf8_lossy(&made.stderr));
    let alt = fs::read(dep.join(".git/objects/info/alternates")).unwrap();
    assert!(alt.windows(3).any(|w| w == [b's', 0xff, b'p']), "the control: the line holds the byte of the name as it is");
    reads_objects(&dep);
    let ok = f.clean("ok");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "hex:73ff70", "keep alternates-source");
    item(&o, "ok", "deleted");
    total(&o, "apply", 1, 1, 0);
    assert!(src.join(".git").is_dir() && !ok.exists());
    reads_objects(&dep);
}

#[test]
fn sc_alt_lines_a_comment_line_is_skipped_and_a_padded_line_or_a_carriage_return_names_nothing_git_reads() {
    // as git reads the file: an empty line and a line that starts with `#` name nothing; a space or a carriage
    // return is a byte of the path
    let f = fix();
    let src = f.clean("src");
    let a = f.job_tmp.join("q/r/a");
    borrow(&src, &a, false);
    alternates_of(&a, format!("# the store\n\n{}\n", s(&src.join(".git/objects"))));
    reads_objects(&a);
    // a line with a space before the path: git takes it as a relative path that is not there
    let s2 = f.clean("s2");
    let b = f.job_tmp.join("q/r/b");
    borrow(&s2, &b, false);
    alternates_of(&b, format!(" {}\n", s(&s2.join(".git/objects"))));
    assert!(!git_reads(&b), "the control: git reads no store through a line with a leading space");
    // a line that ends with a carriage return: the path of a store that is not there
    let s3 = f.clean("s3");
    let c = f.job_tmp.join("q/r/c");
    borrow(&s3, &c, false);
    alternates_of(&c, format!("{}\r\n", s(&s3.join(".git/objects"))));
    assert!(!git_reads(&c), "the control: git reads no store through a line that ends with a carriage return");
    let ok = f.clean("ok");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "ok", "deleted");
    item(&o, "s2", "deleted");
    item(&o, "s3", "keep alternates-source");
    item(&o, "src", "keep alternates-source");
    total(&o, "apply", 2, 2, 0);
    assert!(src.join(".git").is_dir(), "the source named past a comment line and an empty line stays");
    assert!(!s2.exists() && !ok.exists(), "git reads nothing from the clone named by the padded line, so it goes like a clone nothing names");
    assert!(s3.join(".git").is_dir(), "the folders above the store of a line that ends with a carriage return exist: the clone on that path stays");
    reads_objects(&a);
}

#[test]
fn sc_scan_cap_a_repo_scan_that_reaches_its_cap_keeps_every_clone() {
    // in-process: no knob reaches the binary. A dry run, so neither a delete nor the thread guard is reached.
    let f = fix();
    let b = f.clean("b");
    let a = f.mk("a", |d| {
        for i in 0..12 {
            fs::create_dir_all(d.join(format!("d{i:02}"))).unwrap();
            fs::write(d.join(format!("d{i:02}/f.txt")), b"x\n").unwrap();
        }
        commit(d, "folders");
    });
    // the control: with room to look, both clones go
    let r = f.inproc(false, Limits { job_tmp_visited: 10_000, inner_visited: 10_000, link_visited: 10_000 }, &|_| {});
    assert_eq!(r.code, 0, "{:?}", r.stderr.as_deref());
    item_in(&r.lines, "a", "would-delete");
    item_in(&r.lines, "b", "would-delete");
    // the job tmp walk visits two entries, the scan reads more than ten folders (both clones with their `.git`
    // folders and the twelve folders of `a`): over a cap of ten it is incomplete
    let r = f.inproc(false, Limits { job_tmp_visited: 10, inner_visited: 10_000, link_visited: 10_000 }, &|_| {});
    assert_eq!(r.code, 0, "an incomplete scan keeps the clones and the run goes on: {:?}", r.stderr.as_deref());
    assert!(r.stderr.is_none(), "{:?}", r.stderr);
    item_in(&r.lines, "a", "keep unreadable");
    item_in(&r.lines, "b", "keep unreadable");
    total_in(&r.lines, "dry-run", 0, 2, 0);
    assert!(a.is_dir() && b.is_dir());
}

#[test]
fn sc_filter_a_filter_key_in_the_repo_config_keeps_the_clone() {
    let f = fix();
    let a = f.clean("a");
    g(&a, &["config", "filter.x.clean", "true"]);
    g(&a, &["config", "filter.x.smudge", "cat"]);
    let b = f.clean("b");
    // a filter reached through an include is read as git reads the config
    let c = f.clean("c");
    let inc = f.t.0.join("included.conf");
    fs::write(&inc, "[filter \"y\"]\n\tclean = true\n").unwrap();
    g(&c, &["config", "include.path", &s(&inc)]);
    let d = f.clean("d");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "keep has-filter");
    item(&o, "c", "keep has-filter");
    item(&o, "b", "deleted");
    item(&o, "d", "deleted");
    total(&o, "apply", 2, 2, 0);
    assert!(a.is_dir() && c.is_dir() && !b.exists() && !d.exists());
}

#[test]
fn sc_gitenv_the_caller_git_environment_cannot_point_the_checks_at_another_repo() {
    let f = fix();
    let a = clone_pushed(&f.bare, &f.job_tmp.join("a"));
    commit(&a, "local");
    let other = clone_pushed(&f.bare, &f.t.0.join("other"));
    let mut c = f.cmd(now_ms() + 3_600_000, &[]);
    c.args(f.applying()).env("GIT_DIR", s(&other.join(".git"))).env("GIT_WORK_TREE", s(&other));
    let o = c.output().unwrap();
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "keep unpushed");
    assert!(a.is_dir());
    assert!(other.is_dir(), "the other repo is never a candidate");
}

#[test]
fn sc_fsmonitor_the_fsmonitor_and_the_hooks_never_run() {
    let f = fix();
    let marker = f.t.0.join("marker");
    let script = f.t.0.join("watch.sh");
    fs::write(&script, format!("#!/bin/sh\nprintf ran > {}\necho 1\n", s(&marker))).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let hooks = f.t.0.join("hooks");
    fs::create_dir_all(&hooks).unwrap();
    fs::write(hooks.join("post-index-change"), format!("#!/bin/sh\nprintf ran > {}\n", s(&marker))).unwrap();
    fs::set_permissions(hooks.join("post-index-change"), fs::Permissions::from_mode(0o755)).unwrap();
    let a = f.clean("a");
    g(&a, &["config", "core.fsmonitor", &s(&script)]);
    g(&a, &["config", "core.hooksPath", &s(&hooks)]);
    // the planted cause works: a plain git status starts the fsmonitor and writes the marker
    g(&a, &["status", "--porcelain"]);
    assert!(marker.exists(), "the planted fsmonitor runs under a plain git status");
    fs::remove_file(&marker).unwrap();
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "deleted");
    assert!(!marker.exists(), "the fsmonitor did not run under the verb");
}

#[test]
fn sc_tag_is_only_a_local_tag_when_no_branch_reaches_it_control() {
    // control of sc-tag: the same clone with the tag on the pushed head is clean and pushed
    let f = fix();
    let a = f.mk("a", |d| {
        g(d, &["tag", "v9"]);
    });
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "deleted");
    assert!(!a.exists());
}

// ---- work the status and the branch list do not show (review round 3, B3)

#[test]
fn sc_hidden_edits_a_changed_file_under_an_index_flag_keeps_the_clone() {
    let f = fix();
    // the seed commit holds no file: both clones commit one, then the flag hides the edit from `git status`
    let hide = |flag: &'static str| {
        move |d: &Path| {
            fs::write(d.join("f.txt"), b"v1\n").unwrap();
            commit(d, "f");
            g(d, &["update-index", flag, "f.txt"]);
            fs::write(d.join("f.txt"), b"PRECIOUS\n").unwrap();
        }
    };
    let au = f.mk("au", hide("--assume-unchanged"));
    let sw = f.mk("sw", hide("--skip-worktree"));
    assert_eq!(g(&au, &["status", "--porcelain"]), "", "the control: status shows nothing for the assume-unchanged edit");
    assert_eq!(g(&sw, &["status", "--porcelain"]), "", "the control: status shows nothing for the skip-worktree edit");
    let ok = f.clean("ok");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "au", "keep hidden-edits");
    item(&o, "sw", "keep hidden-edits");
    item(&o, "ok", "deleted");
    total(&o, "apply", 1, 2, 0);
    assert_eq!(fs::read_to_string(au.join("f.txt")).unwrap(), "PRECIOUS\n");
    assert_eq!(fs::read_to_string(sw.join("f.txt")).unwrap(), "PRECIOUS\n");
    assert!(!ok.exists());
}

#[test]
fn sc_moved_worktree_a_core_worktree_that_points_elsewhere_keeps_the_clone() {
    let f = fix();
    let cw = f.clean("cw");
    let elsewhere = f.t.0.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    g(&cw, &["config", "core.worktree", &s(&elsewhere)]);
    fs::write(cw.join("untracked.txt"), b"PRECIOUS\n").unwrap();
    let ok = f.clean("ok");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "cw", "keep moved-worktree");
    item(&o, "ok", "deleted");
    total(&o, "apply", 1, 1, 0);
    assert_eq!(fs::read_to_string(cw.join("untracked.txt")).unwrap(), "PRECIOUS\n", "the file in the clone folder is still there");
    assert!(!ok.exists());
}

#[test]
fn sc_moved_worktree_core_worktree_naming_the_clone_itself_is_kept_by_the_config_check_alone() {
    // `core.worktree` set, and git's top level is still the clone folder: only the config check keeps this clone
    let f = fix();
    let cw = f.clean("cw");
    g(&cw, &["config", "core.worktree", &s(&cw)]);
    let top = g(&cw, &["rev-parse", "--show-toplevel"]);
    assert_eq!(Path::new(&top).canonicalize().unwrap(), cw.canonicalize().unwrap(), "the control: git's top level is the clone folder");
    let ok = f.clean("ok");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "cw", "keep moved-worktree");
    item(&o, "ok", "deleted");
    total(&o, "apply", 1, 1, 0);
    assert!(cw.join(".git").is_dir() && !ok.exists());
}

#[test]
fn sc_moved_worktree_a_top_level_that_is_not_the_clone_folder_is_kept_moved_worktree_by_the_top_level_check() {
    // no `core.worktree` anywhere: the clone's `.git` folder is empty, so git skips it and finds the repo that the
    // job tmp itself is. Git's top level is the job tmp: the top level check is the first check that keeps this
    // clone. Without it the dirty check would keep it too (git lists the clone's files as untracked in the job tmp
    // repo), so the arm goes red through the reason text `moved-worktree`, not through the clone being deleted.
    let f = fix();
    git_init(&f.job_tmp);
    let a = f.job_tmp.join("a");
    fs::create_dir_all(a.join(".git")).unwrap();
    fs::write(a.join("precious.txt"), b"PRECIOUS\n").unwrap();
    let top = g(&a, &["rev-parse", "--show-toplevel"]);
    assert_eq!(Path::new(&top).canonicalize().unwrap(), f.job_tmp.canonicalize().unwrap(), "the control: git's top level is the job tmp");
    assert_eq!(gitcmd(&a, &["config", "--get", "core.worktree"]).output().unwrap().status.code(), Some(1), "the control: core.worktree is not set");
    let ok = f.clean("ok");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "keep moved-worktree");
    item(&o, "ok", "deleted");
    total(&o, "apply", 1, 1, 0);
    assert_eq!(fs::read_to_string(a.join("precious.txt")).unwrap(), "PRECIOUS\n");
    assert!(!ok.exists());
}

#[test]
fn sc_remote_glob_a_remote_name_with_a_pattern_character_keeps_the_clone() {
    let f = fix();
    // a commit only a leftover tracking ref of a remote that is not configured reaches (unpushed by the plain check),
    // and a configured remote named `*`: read as a glob, `--remotes=*` would cover that leftover ref
    let gl = f.clean("gl");
    commit(&gl, "local only");
    g(&gl, &["update-ref", "refs/remotes/gone/main", "HEAD"]);
    g(&gl, &["config", "remote.*.url", URL]);
    assert!(g(&gl, &["remote"]).lines().any(|l| l == "*"), "the control: git lists the remote named `*`");
    assert_eq!(g(&gl, &["rev-list", "--all", "--not", "--remotes=origin", "--remotes=*"]), "", "the control: as a glob, the name hides the unpushed commit");
    let ok = f.clean("ok");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "gl", "keep git-failed");
    item(&o, "ok", "deleted");
    total(&o, "apply", 1, 1, 0);
    assert_eq!(g(&gl, &["log", "-1", "--format=%s"]), "local only");
    assert!(!ok.exists());
}

#[test]
fn sc_refs_a_commit_only_on_another_ref_or_a_stale_tracking_ref_or_a_detached_head_is_unpushed() {
    let f = fix();
    // a commit reachable only from a custom ref
    let cr = f.mk("cr", |d| {
        commit(d, "saved");
        g(d, &["update-ref", "refs/bw/save", "HEAD"]);
        g(d, &["reset", "-q", "--hard", "HEAD~1"]);
    });
    assert_eq!(g(&cr, &["rev-list", "HEAD", "--branches", "--tags", "--not", "--remotes"]), "", "the control: no branch, tag or tracking ref is ahead");
    // a note kept only in the clone
    let nt = f.clean("nt");
    g(&nt, &["notes", "add", "-m", "PRECIOUS-NOTE", "HEAD"]);
    // a commit "pushed" only through a leftover tracking ref of a remote that is no longer configured
    let st = f.clean("st");
    commit(&st, "local only");
    g(&st, &["update-ref", "refs/remotes/gone/main", "HEAD"]);
    assert_eq!(g(&st, &["rev-list", "HEAD", "--branches", "--tags", "--not", "--remotes"]), "", "the control: every tracking ref counts to the plain check");
    // a commit only on a detached HEAD
    let dh = f.clean("dh");
    g(&dh, &["checkout", "-q", "--detach"]);
    commit(&dh, "detached work");
    let ok = f.clean("ok");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    for rel in ["cr", "nt", "st", "dh"] {
        item(&o, rel, "keep unpushed");
    }
    item(&o, "ok", "deleted");
    total(&o, "apply", 1, 4, 0);
    assert_eq!(g(&cr, &["rev-parse", "--verify", "refs/bw/save"]).len(), 40, "the custom ref is still there");
    assert!(nt.is_dir() && st.is_dir() && dh.is_dir() && !ok.exists());
}

#[test]
fn sc_depth2_only_the_clean_clone_goes_and_its_sibling_and_the_loose_file_stay() {
    let f = fix();
    let c2 = f.clean("p/c2");
    let unp = clone_pushed(&f.bare, &f.job_tmp.join("p/unp"));
    commit(&unp, "local");
    fs::write(f.job_tmp.join("p/loose.txt"), b"keep me\n").unwrap();
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "p/c2", "deleted");
    item(&o, "p/unp", "keep unpushed");
    total(&o, "apply", 1, 1, 0);
    assert!(!c2.exists(), "the clean clone is gone");
    assert_eq!(g(&unp, &["log", "-1", "--format=%s"]), "local", "the sibling with a local commit is untouched");
    assert_eq!(fs::read_to_string(f.job_tmp.join("p/loose.txt")).unwrap(), "keep me\n", "the loose file beside it is untouched");
}

#[test]
fn sc_empty_url_a_remote_with_a_blank_url_is_judged_and_keeps_the_clone() {
    let f = fix();
    let a = f.clean("a");
    // git prints the remote's name for an empty URL, so the blank line comes from a URL that is only a space
    g(&a, &["config", "remote.origin.url", " "]);
    assert_eq!(gitcmd(&a, &["remote", "get-url", "--all", "origin"]).output().unwrap().stdout, b" \n", "the control: git prints a blank line");
    let ok = f.clean("ok");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    // an empty URL names the folder it is read from (a path inside the jobs root)
    item(&o, "a", "keep local-remote");
    item(&o, "ok", "deleted");
    assert!(a.is_dir() && !ok.exists());
}

// ---- live lanes, the run lock, threads (criteria 3 and 5)

#[test]
fn sc_live_a_live_ticket_name_in_the_path_or_below_keeps_the_clone() {
    let f = fix();
    fs::write(f.lanes.join("lane-1"), lane_rec("live-tk")).unwrap();
    let a = f.clean("live-tk");
    let x = f.mk("x", |d| {
        fs::create_dir_all(d.join("sub/live-tk.1")).unwrap();
    });
    let other = f.clean("other");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "live-tk", "keep live-lane");
    item(&o, "x", "keep live-lane");
    item(&o, "other", "deleted");
    total(&o, "apply", 1, 2, 0);
    assert!(a.is_dir() && x.join("sub/live-tk.1").is_dir(), "both clones named by the live ticket stay");
    assert!(!other.exists(), "a clone the ticket does not name goes");
}

#[test]
fn sc_live_case_a_live_ticket_name_in_another_ascii_case_keeps_the_clone() {
    // the default macOS file system is case-insensitive: a folder spelled `Live-TK` is the folder `live-tk`, so a
    // name is compared with a live ticket id without regard to ASCII case
    let f = fix();
    fs::write(f.lanes.join("lane-1"), lane_rec("live-tk")).unwrap();
    let a = f.clean("Live-TK");
    let b = f.mk("x", |d| {
        fs::create_dir_all(d.join("sub/LIVE-TK.1")).unwrap();
    });
    let other = f.clean("other");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "Live-TK", "keep live-lane");
    item(&o, "x", "keep live-lane");
    item(&o, "other", "deleted");
    total(&o, "apply", 1, 2, 0);
    assert!(a.is_dir() && b.join("sub/LIVE-TK.1").is_dir(), "both clones named by the ticket, in another case, stay");
    assert!(!other.exists(), "a clone the ticket does not name goes");
}

#[test]
fn sc_parked_a_parked_ticket_keeps_its_clone_live_lane() {
    let f = fix();
    fs::write(f.lanes.join("parked-tk"), lane_rec("tk")).unwrap();
    let a = f.clean("tk");
    let b = f.clean("tk.old");
    let c = f.clean("z");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "tk", "keep live-lane");
    item(&o, "tk.old", "keep live-lane");
    item(&o, "z", "deleted");
    assert!(a.is_dir() && b.is_dir() && !c.exists());
}

/// The seam arms run in-process and assert only what the in-process run can reach: exit 0 or 3, the keep line or the
/// stop line, and the clone on disk (libtest runs each test on a spawned thread, so the single-thread guard before a
/// delete refuses an in-process delete on macOS; every positive delete is proven by a binary arm).
#[test]
fn sc_claim_midrun_a_lane_claimed_between_the_verdict_and_the_delete_keeps_the_clone() {
    let f = fix();
    let a = f.clean("tk");
    let lanes = f.lanes.clone();
    let r = f.inproc(true, LIMITS, &|_| {
        fs::write(lanes.join("lane-1"), lane_rec("tk")).unwrap();
    });
    assert_eq!(r.code, 0, "the run is not stopped: {:?}", r.stderr.as_deref());
    assert!(r.stderr.is_none(), "{:?}", r.stderr);
    item_in(&r.lines, "tk", "keep live-lane");
    total_in(&r.lines, "apply", 0, 1, 0);
    assert!(a.is_dir());
}

#[test]
fn sc_changed_a_commit_made_between_the_verdict_and_the_delete_keeps_the_clone() {
    let f = fix();
    let a = f.clean("a");
    let r = f.inproc(true, LIMITS, &|path| {
        assert_eq!(path, &a);
        commit(path, "made by the seam");
    });
    assert_eq!(r.code, 0, "the run is not stopped: {:?}", r.stderr.as_deref());
    assert!(r.stderr.is_none(), "{:?}", r.stderr);
    item_in(&r.lines, "a", "keep changed");
    total_in(&r.lines, "apply", 0, 1, 0);
    assert!(a.is_dir(), "the clone is still on disk");
    assert_eq!(g(&a, &["log", "-1", "--format=%s"]), "made by the seam");
}

#[test]
fn sc_swapped_a_clone_folder_swapped_for_another_between_the_verdict_and_the_delete_is_kept_changed() {
    // the dev/ino chain is the one check between the delete and a same-named folder that is itself clean and
    // pushed: read again, the verdict alone would let it go
    let f = fix();
    let a = f.clean("a");
    let b = f.clean("b");
    let moved = f.t.0.join("moved");
    let r = f.inproc(true, LIMITS, &|at| {
        if at == a {
            fs::rename(&a, &moved).unwrap();
            fs::rename(&b, &a).unwrap();
        }
    });
    assert_eq!(r.code, 0, "the run is not stopped: {:?}", r.stderr.as_deref());
    assert!(r.stderr.is_none(), "{:?}", r.stderr);
    item_in(&r.lines, "a", "keep changed");
    total_in(&r.lines, "apply", 0, 2, 0);
    assert!(moved.join(".git").is_dir(), "the clone the walk judged is still on disk");
    assert!(a.join(".git").is_dir(), "the clone put in its place is still on disk");
    assert!(!b.exists());
}

#[test]
fn sc_lane_gone_a_lanes_dir_gone_at_the_re_read_stops_the_run_before_the_delete() {
    let f = fix();
    let a = f.clean("a");
    let lanes = f.lanes.clone();
    let r = f.inproc(true, LIMITS, &|_| {
        fs::remove_dir(&lanes).unwrap();
    });
    assert_eq!(r.code, 3, "a lanes dir that is gone is a lane read error");
    assert_eq!(r.stderr.as_deref(), Some("scratch: lanes unreadable"));
    assert!(r.lines.is_empty(), "no item line and no total line: {:?}", r.lines);
    assert!(a.is_dir(), "the clone is still on disk");
}

#[test]
fn sc_lanes_missing_a_missing_lanes_dir_is_a_refusal_never_no_live_lane() {
    let f = fix();
    let a = f.clean("a");
    fs::remove_dir(&f.lanes).unwrap();
    let o = f.apply(&[]);
    refused(&o, "lanes dir missing");
    assert!(a.is_dir());
    // a file, and a link to a folder, are not a lanes dir either
    fs::write(&f.lanes, b"not a dir\n").unwrap();
    refused(&f.apply(&[]), "lanes dir missing");
    fs::remove_file(&f.lanes).unwrap();
    let real = f.t.0.join("lanes-real");
    fs::create_dir_all(&real).unwrap();
    std::os::unix::fs::symlink(&real, &f.lanes).unwrap();
    refused(&f.apply(&[]), "lanes dir missing");
    assert!(a.is_dir(), "nothing was deleted by a refused run");
}

#[test]
fn sc_lane_bad_a_lane_record_that_does_not_read_stops_the_run_with_nothing_deleted() {
    let f = fix();
    let a = f.clean("a");
    // the record name is over the --lanes-config lanes.count of 4
    fs::write(f.lanes.join("lane-9"), lane_rec("tk")).unwrap();
    let o = f.apply(&[]);
    assert_eq!(code(&o), 3, "stdout {:?} stderr {:?}", out(&o), err(&o));
    assert!(out(&o).is_empty());
    assert_eq!(err(&o), "scratch: lanes unreadable\n");
    assert!(a.is_dir(), "nothing was deleted");
    // a record that does not parse is the same stop
    fs::remove_file(f.lanes.join("lane-9")).unwrap();
    fs::write(f.lanes.join("lane-2"), b"lane-record v1\nticket=\n").unwrap();
    let o = f.apply(&[]);
    assert_eq!(code(&o), 3);
    assert_eq!(err(&o), "scratch: lanes unreadable\n");
    assert!(a.is_dir());
}

#[test]
fn sc_busy_run_a_second_run_on_the_same_jobs_root_is_busy_and_deletes_nothing() {
    let f = fix();
    let a = f.clean("a");
    // the test itself holds the non-blocking exclusive flock on the canonical jobs root
    let held = fs::File::open(&f.jobs).unwrap();
    held.try_lock().unwrap();
    let o = f.apply(&[]);
    assert_eq!(code(&o), 3);
    assert!(out(&o).is_empty());
    assert_eq!(err(&o), "scratch: busy\n");
    assert!(a.is_dir());
    // unlock by call: a close alone leaves the lock while another test's child, between fork and exec, holds a copy
    held.unlock().unwrap();
    drop(held);
    // twin: with the lock released the same run deletes the clone
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "deleted");
    assert!(!a.exists());
}

#[test]
fn sc_thread_a_git_call_that_runs_past_the_timeout_keeps_its_clone_and_the_run_goes_on() {
    let f = fix();
    let slow = f.clean("slow");
    let fast = f.clean("fast");
    // the stand-in git: for the clone under `tmp/slow` it sleeps past the 60 s timeout and only then runs the real
    // git (so with the timeout removed the clone gets its full verdict); for every other clone it runs git at once
    let real = Command::new("/bin/sh").args(["-c", "command -v git"]).output().unwrap();
    let real = String::from_utf8_lossy(&real.stdout).trim().to_string();
    assert!(real.starts_with('/'), "the absolute path of git: {real:?}");
    let bin = f.t.0.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let script = format!("#!/bin/sh\ncase \" $* \" in\n  *tmp/slow*) sleep 75 ;;\nesac\nexec {real} \"$@\"\n");
    fs::write(bin.join("git"), script).unwrap();
    fs::set_permissions(bin.join("git"), fs::Permissions::from_mode(0o755)).unwrap();
    let mut c = f.cmd(now_ms() + 3_600_000, &[]);
    c.args(f.applying());
    // the child PATH is built literally (no environment value is read here)
    c.env("PATH", format!("{}:/usr/bin:/bin", s(&bin)));
    let o = c.output().unwrap();
    assert_eq!(code(&o), 0, "stdout {:?} stderr {:?}", out(&o), err(&o));
    item(&o, "slow", "keep git-failed");
    item(&o, "fast", "deleted");
    total(&o, "apply", 1, 1, 0);
    assert!(slow.is_dir(), "the slow clone is kept");
    assert!(!fast.exists(), "the run went on to the next clone and deleted it");
}

// ---- unreadable, failed, the caps

#[test]
fn sc_unreadable_a_read_that_fails_keeps_the_clone() {
    // a `.git/worktrees` that is a regular file: read_dir on it fails with a reason other than not-found, on any
    // runner. The repo scan does not enter a file, so only the has-worktrees check reads it: with a failed read taken
    // as an empty folder, `a` would be deleted.
    let f = fix();
    let a = f.clean("a");
    let b = f.clean("b");
    fs::write(a.join(".git/worktrees"), b"not a folder\n").unwrap();
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "keep unreadable");
    item(&o, "b", "deleted");
    total(&o, "apply", 1, 1, 0);
    assert!(a.is_dir() && !b.exists());
    if root_runner() {
        eprintln!("skipped the mode arm: the effective uid is 0 and file modes are ignored");
        return;
    }
    // a `.git/worktrees` folder of mode 000: the has-worktrees check cannot read it, and the repo scan enters every
    // folder, so it cannot either: it keeps the other clone too, with the same reason
    let f = fix();
    let a = f.clean("a");
    let b = f.clean("b");
    fs::create_dir_all(a.join(".git/worktrees")).unwrap();
    fs::set_permissions(a.join(".git/worktrees"), fs::Permissions::from_mode(0o000)).unwrap();
    let _m = Mode(a.clone(), 0o700);
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "keep unreadable");
    item(&o, "b", "keep unreadable");
    total(&o, "apply", 0, 2, 0);
    assert!(a.is_dir() && b.is_dir());
}

#[test]
fn sc_failed_a_delete_that_fails_is_listed_failed_the_run_exits_3_and_goes_on() {
    if root_runner() {
        eprintln!("skipped: the effective uid is 0 and file modes are ignored");
        return;
    }
    let f = fix();
    let a = f.mk("a", |d| {
        fs::create_dir_all(d.join("locked")).unwrap();
        fs::write(d.join("locked/f.txt"), b"x\n").unwrap();
        commit(d, "locked");
    });
    let b = f.clean("b");
    fs::set_permissions(a.join("locked"), fs::Permissions::from_mode(0o555)).unwrap();
    let _m = Mode(a.clone(), 0o700);
    let o = f.apply(&[]);
    assert_eq!(code(&o), 3, "a failed delete exits 3: stdout {:?} stderr {:?}", out(&o), err(&o));
    item(&o, "a", "failed");
    item(&o, "b", "deleted");
    total(&o, "apply", 1, 0, 1);
    assert!(a.join("locked/f.txt").is_file(), "the file that could not be unlinked is still there");
    assert!(!b.exists(), "the clone handled after the failure was deleted");
    // the record holds the same lines
    assert_eq!(fs::read_to_string(&f.rec).unwrap(), out(&o));
}

#[test]
fn sc_inner_cap_reaching_the_inner_walk_cap_keeps_only_that_candidate() {
    // in-process: no knob reaches the binary. A dry run, so neither a delete nor the thread guard is reached.
    let f = fix();
    let a = f.mk("a", |d| {
        for i in 0..11 {
            fs::write(d.join(format!("f{i:02}.txt")), b"x\n").unwrap();
        }
        commit(d, "files");
    });
    // one committed file below its top (the eleven files of `a` came with the clone and go again)
    let b = f.mk("b", |d| {
        for i in 0..11 {
            fs::remove_file(d.join(format!("f{i:02}.txt"))).unwrap();
        }
        fs::write(d.join("f.txt"), b"x\n").unwrap();
        commit(d, "file");
    });
    let r = f.inproc(false, Limits { job_tmp_visited: 10_000, inner_visited: 10, link_visited: 10_000 }, &|_| {});
    assert_eq!(r.code, 0, "the inner cap keeps one candidate and the run goes on: {:?}", r.stderr.as_deref());
    assert!(r.stderr.is_none(), "{:?}", r.stderr);
    let concrete = [
        "item scratch clone a bytes=0 keep unreadable",
        "item scratch clone b bytes=0 would-delete",
        "total mode=dry-run delete=1 kept=1 failed=0 bytes=0 free_bytes=0",
    ];
    let got: Vec<String> = r.lines.iter().map(|l| digits_out(l)).collect();
    let want: Vec<String> = concrete.iter().map(|l| digits_out(l)).collect();
    assert_eq!(got, want, "the full ordered output");
    assert!(a.is_dir() && b.is_dir(), "a dry run deletes nothing");
}

#[test]
fn sc_inner_cap_bin_the_real_inner_cap_keeps_the_huge_clone_and_the_next_is_deleted() {
    let f = fix();
    let a = f.clean("a");
    let dir = a.join("u");
    fs::create_dir_all(&dir).unwrap();
    // 100001 untracked files below the top: without the cap the clone would print `keep dirty`
    for i in 0..100_001u32 {
        fs::File::create(dir.join(format!("f{i:06}"))).unwrap();
    }
    let b = f.clean("b");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "the inner cap keeps one candidate and the run goes on: {}", err(&o));
    item(&o, "a", "keep unreadable");
    item(&o, "b", "deleted");
    total(&o, "apply", 1, 1, 0);
    assert!(a.is_dir() && !b.exists());
}

#[test]
fn sc_tmp_cap_over_the_job_tmp_walk_cap_stops_the_run_before_any_line() {
    // in-process with a small cap (no knob reaches the binary). A dry run: nothing is deleted either way.
    let f = fix();
    let a = f.clean("a");
    for i in 0..10 {
        fs::write(f.job_tmp.join(format!("loose-{i}")), b"x\n").unwrap();
    }
    let r = f.inproc(false, Limits { job_tmp_visited: 10, inner_visited: 10_000, link_visited: 10_000 }, &|_| {});
    assert_eq!(r.code, 3, "one entry over the cap stops the run: {:?}", r.lines);
    assert_eq!(r.stderr.as_deref(), Some("scratch: over the job tmp walk cap; nothing was deleted"));
    assert!(r.lines.is_empty(), "no item line and no total line: {:?}", r.lines);
    assert!(a.is_dir());
}

// ---- the job tmp shape, links, names, sizes

#[test]
fn sc_outside_eight_wrong_job_tmp_shapes_are_refused_and_nothing_is_deleted() {
    let f = fix();
    let c = f.clean("c");
    let sibling = clone_pushed(&f.bare, &f.jobs.join("job-1/other"));
    std::os::unix::fs::symlink(f.jobs.join("job-1"), f.jobs.join("linkjob")).unwrap();
    let shapes = [
        f.jobs.join("job-1/other"),
        f.jobs.join("job-1/tmp/c"),
        f.jobs.join("job-1/tmp/c/deeper"),
        f.jobs.join("job-1"),
        f.jobs.clone(),
        f.jobs.join("linkjob/tmp"),
        f.jobs.join("job-1/tmp/c/.."),
        PathBuf::from("job-1/tmp"),
    ];
    for shape in &shapes {
        let mut cmd = f.cmd_at(shape, now_ms() + 3_600_000, &[]);
        cmd.args(f.applying());
        let o = cmd.output().unwrap();
        refused(&o, "job tmp is not <jobs root>/<id>/tmp");
        private(&o, &f.t);
    }
    assert!(c.join(".git").is_dir() && sibling.join(".git").is_dir(), "every clone is still there");
}

#[test]
fn sc_symlink_no_link_is_followed_and_nothing_behind_one_is_listed_or_touched() {
    let f = fix();
    let outside = f.t.0.join("outside");
    let c = clone_dir(&f.bare, &outside.join("c"));
    std::os::unix::fs::symlink(&outside, f.job_tmp.join("lnk")).unwrap();
    let a = f.clean("a");
    let keep = f.t.0.join("outside-file.txt");
    fs::write(&keep, b"outside\n").unwrap();
    std::os::unix::fs::symlink(&keep, a.join("link.txt")).unwrap();
    let before = snap(&outside);
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    no_item(&o, "lnk");
    no_item(&o, "lnk/c");
    item(&o, "a", "keep dirty");
    total(&o, "apply", 0, 1, 0);
    assert_eq!(snap(&outside), before, "nothing behind the link was touched");
    assert_eq!(fs::read(&keep).unwrap(), b"outside\n", "the file behind the link inside the clone is byte-equal");
    assert!(c.is_dir());
}

#[test]
fn sc_names_a_name_that_is_not_printable_ascii_is_printed_in_hex() {
    let f = fix();
    f.clean("a b");
    f.clean("a\nb");
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "hex:612062", "deleted");
    item(&o, "hex:610a62", "deleted");
    assert_eq!(lines(&o).len(), 3, "one line each: {:?}", lines(&o));
    assert!(!out(&o).contains("a b"), "a name with a space is not printed as text");
}

#[test]
fn sc_hardlink_a_hard_link_outside_the_roots_survives_the_delete_of_its_clone() {
    let f = fix();
    let keep = f.t.0.join("outside.txt");
    fs::write(&keep, b"shared bytes\n").unwrap();
    let a = f.mk("a", |d| {
        fs::hard_link(&keep, d.join("f.txt")).unwrap();
        commit(d, "hard");
    });
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "deleted");
    assert!(!a.exists());
    assert_eq!(fs::read(&keep).unwrap(), b"shared bytes\n", "unlinking one name of a hard-linked file never changes the other");
}

#[test]
fn sc_dry_a_dry_run_leaves_the_job_tmp_unchanged_in_size_and_mtime_and_lists_in_byte_order() {
    let f = fix();
    // made in the order b, a, C: the item lines come in byte order (C stands in for the check's B, since b and B
    // are one folder on the default case-insensitive macOS file system)
    let b = f.clean("b");
    let a = f.clean("a");
    let big = f.clean("C");
    let plain = f.job_tmp.join("plain");
    fs::create_dir_all(plain.join("deep")).unwrap();
    fs::write(plain.join("deep/f.txt"), b"not a clone\n").unwrap();
    fs::write(f.job_tmp.join("loose.txt"), b"loose\n").unwrap();
    let before = snap(&f.jobs);
    let o = f.dry(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    let ls = lines(&o);
    assert_eq!(ls.len(), 4, "{ls:?}");
    assert!(ls[0].starts_with("item scratch clone C bytes=") && ls[0].ends_with(" would-delete"), "{ls:?}");
    assert!(ls[1].starts_with("item scratch clone a bytes=") && ls[1].ends_with(" would-delete"), "{ls:?}");
    assert!(ls[2].starts_with("item scratch clone b bytes=") && ls[2].ends_with(" would-delete"), "{ls:?}");
    total(&o, "dry-run", 3, 0, 0);
    // the run changes no entry under the jobs root (path, kind, size, mtime, link target)
    assert_eq!(snap(&f.jobs), before, "a snapshot of the jobs root (path, kind, size, mtime, link target) is the same before and after");
    assert!(a.is_dir() && b.is_dir() && big.is_dir() && plain.join("deep/f.txt").is_file());
    assert!(!f.rec.exists(), "a dry run writes no record");
}

// ---- busy, --only, local-path remotes

#[test]
fn sc_busy_a_clone_git_wrote_in_the_last_busy_minutes_is_kept() {
    let f = fix();
    let a = f.clean("a");
    let b = f.clean("b");
    let ts = now_ms();
    // b was last written an hour before `ts` (the three files the busy check reads); a one minute before it
    for rel in ["index", "HEAD", "logs/HEAD"] {
        touch(&b.join(".git").join(rel), ts - 3_600_000);
    }
    touch(&a.join(".git/index"), ts - 60_000);
    let o = f.cmd(ts, &[]).args(f.applying()).output().unwrap();
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "keep busy");
    item(&o, "b", "deleted");
    total(&o, "apply", 1, 1, 0);
    assert!(a.is_dir() && !b.exists());
}

#[test]
fn sc_only_busy_a_clone_named_by_only_is_not_judged_busy() {
    let f = fix();
    let x = f.clean("x");
    let y = f.clean("y");
    let ts = now_ms();
    touch(&x.join(".git/index"), ts - 60_000);
    touch(&y.join(".git/index"), ts - 60_000);
    let o = f.cmd(ts, &["--only", "x"]).args(f.applying()).output().unwrap();
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "x", "deleted");
    no_item(&o, "y");
    total(&o, "apply", 1, 0, 0);
    assert!(!x.exists() && y.is_dir(), "the clone --only did not name is not handled");
    // the same clone, changed as recently, in a run without --only: kept busy
    let o = f.cmd(ts, &[]).args(f.applying()).output().unwrap();
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "y", "keep busy");
    assert!(y.is_dir());
}

#[test]
fn sc_local_remote_only_a_local_path_remote_inside_the_roots_keeps_the_clone() {
    let f = fix();
    // a bare repo outside every temp root when the build's target folder is (the default): in a uniquely named
    // folder under the build's own temp folder (a bare repo beside the fixture would be a sibling temp folder, kept
    // on a runner whose temp folder is the same one). With a target folder under a temp root, `a` would be kept.
    let far_dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("hsc-remote-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::SeqCst)));
    let _gone = Gone(far_dir.clone());
    let far = far_dir.join("rem.git");
    bare_clone(&f.bare, &far);
    // the binary runs with TMPDIR set to a dedicated empty folder
    let tmpdir = f.t.0.join("td");
    fs::create_dir_all(&tmpdir).unwrap();
    let in_jobs = f.jobs.join("job-1/rem.git");
    let in_tmp = tmpdir.join("rem.git");
    bare_clone(&f.bare, &in_jobs);
    bare_clone(&f.bare, &in_tmp);
    bare_clone(&f.bare, &f.job_tmp.join("origin.git"));
    let a = f.clean("a");
    let b = f.clean("b");
    let c = f.clean("c");
    let d = f.clean("d");
    let e = f.clean("e");
    set_remote(&a, &s(&far));
    set_remote(&b, &s(&in_jobs));
    set_remote(&c, &s(&in_tmp));
    set_remote(&d, &s(&tmpdir.join("gone/rem.git")));
    set_remote(&e, "origin.git");
    let mut cmd = f.cmd(now_ms() + 3_600_000, &[]);
    cmd.args(f.applying()).env("TMPDIR", &tmpdir);
    let o = cmd.output().unwrap();
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "deleted");
    item(&o, "b", "keep local-remote");
    item(&o, "c", "keep local-remote");
    item(&o, "d", "keep local-remote");
    item(&o, "e", "keep local-remote");
    total(&o, "apply", 1, 4, 0);
    assert!(!a.exists(), "a local path that exists outside the roots (a primary clone) does not keep the clone");
    assert!(b.is_dir() && c.is_dir() && d.is_dir() && e.is_dir());
    assert!(f.job_tmp.join("origin.git").is_dir(), "the bare repo beside the clone is not a candidate and stays");
    drop(_gone);
}

#[test]
fn sc_pushurl_a_push_url_inside_the_roots_keeps_the_clone_like_a_fetch_url() {
    let f = fix();
    // a bare repo outside every root (and every temp root, when the build's target folder is outside them, the
    // default), in a uniquely named folder under the build's own temp folder
    let far_dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("hsc-remote-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::SeqCst)));
    let _gone = Gone(far_dir.clone());
    let in_jobs = f.jobs.join("job-1/rem.git");
    bare_clone(&f.bare, &in_jobs);
    bare_clone(&f.bare, &far_dir.join("rem.git"));
    // a: its fetch URL is https, its push URL a bare repo inside the jobs root; a commit is pushed there only.
    // The push updates the tracking ref, so the pushed check lets this clone go: the push URL is what keeps it.
    let a = f.clean("a");
    g(&a, &["config", "remote.origin.pushurl", &s(&in_jobs)]);
    commit(&a, "pushed to the scratch target");
    g(&a, &["push", "-q", "origin", "main"]);
    assert_eq!(g(&in_jobs, &["log", "-1", "--format=%s"]), "pushed to the scratch target", "the scratch target holds the commit");
    assert_eq!(g(&a, &["rev-list", "HEAD", "--branches", "--tags", "--not", "--remotes"]), "", "the control: the pushed check alone lets this clone go");
    // b: a push URL that exists outside the roots keeps nothing, like such a fetch URL
    let b = f.clean("b");
    g(&b, &["config", "remote.origin.pushurl", &s(&far_dir.join("rem.git"))]);
    // c: a push URL that is not there
    let c = f.clean("c");
    g(&c, &["config", "remote.origin.pushurl", &s(&f.jobs.join("job-1/gone/rem.git"))]);
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "keep local-remote");
    item(&o, "b", "deleted");
    item(&o, "c", "keep local-remote");
    total(&o, "apply", 1, 2, 0);
    assert!(a.is_dir() && c.is_dir() && !b.exists());
    drop(_gone);
}

#[test]
fn sc_roots_the_quarantine_dir_tmp_and_a_file_url_are_judged_like_the_other_roots() {
    let f = fix();
    // the quarantine dir set in the config: a remote inside it keeps the clone. The folder lies outside every temp
    // root when the build's target folder does (under the build's own temp folder, as in sc-local-remote, the
    // default), so the quarantine dir is the only root that can keep the clone: a temp root around it would keep the
    // clone with the quarantine root dropped (round 3, B2).
    let q = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("hsc-quarantine-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::SeqCst)));
    let _gone_q = Gone(q.clone());
    fs::create_dir_all(&q).unwrap();
    let in_q = q.join("rem.git");
    bare_clone(&f.bare, &in_q);
    let in_jobs = f.jobs.join("job-1/rem.git");
    bare_clone(&f.bare, &in_jobs);
    let a = f.clean("a");
    set_remote(&a, &s(&in_q));
    // a `file:` URL is a local path too
    let c = f.clean("c");
    set_remote(&c, &format!("file://{}", s(&in_jobs)));
    let b = f.clean("b");
    let cfg = f.t.0.join("with-q.yaml");
    fs::write(&cfg, cleanup_text(&f.jobs, &[format!("  quarantine_dir: {}", s(&q))])).unwrap();
    let o = run_cmd(&cfg, &f.lanes, &f.lanes_config, &f.job_tmp, now_ms() + 3_600_000, &[]).args(f.applying()).output().unwrap();
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "keep local-remote");
    item(&o, "b", "deleted");
    item(&o, "c", "keep local-remote");
    total(&o, "apply", 1, 2, 0);
    assert!(a.is_dir() && c.is_dir() && !b.exists(), "a remote inside the quarantine dir, or spelled as a file URL, keeps its clone");
    // a quarantine dir that is not there, or that is not a folder, refuses the run (never read as "not set")
    let d = f.clean("d");
    fs::write(f.t.0.join("afile"), b"x\n").unwrap();
    for (name, phrase) in [("no-q", "quarantine dir cannot be resolved"), ("afile", "quarantine dir is not a directory")] {
        let cfg = f.t.0.join(format!("with-{name}.yaml"));
        fs::write(&cfg, cleanup_text(&f.jobs, &[format!("  quarantine_dir: {}", s(&f.t.0.join(name)))])).unwrap();
        let o = run_cmd(&cfg, &f.lanes, &f.lanes_config, &f.job_tmp, now_ms() + 3_600_000, &[]).args(f.applying()).output().unwrap();
        refused(&o, phrase);
        assert!(d.is_dir(), "a refused run deletes nothing");
    }
    // the temp folder of the run inside the jobs root: refused (the git output files would be written in a root)
    let mut cmd = f.cmd(now_ms() + 3_600_000, &[]);
    cmd.args(f.applying()).env("TMPDIR", f.jobs.join("job-1"));
    refused(&cmd.output().unwrap(), "the temp folder lies inside the jobs root");
    assert!(d.is_dir());
    // a remote directly in `/tmp` (kept whenever that folder exists), with the run's own temp folder elsewhere
    if let Ok(tmp) = Path::new("/tmp").canonicalize() {
        let dir = tmp.join(format!("hsc-remote-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::SeqCst)));
        fs::create_dir_all(&dir).unwrap();
        let _gone = Gone(dir.clone());
        bare_clone(&f.bare, &dir.join("rem.git"));
        let e = f.clean("e");
        set_remote(&e, &s(&dir.join("rem.git")));
        let td = f.t.0.join("td");
        fs::create_dir_all(&td).unwrap();
        let mut cmd = f.cmd(now_ms() + 3_600_000, &[]);
        cmd.args(f.applying()).env("TMPDIR", &td);
        let o = cmd.output().unwrap();
        assert_eq!(code(&o), 0, "{}", err(&o));
        item(&o, "e", "keep local-remote");
        assert!(e.is_dir(), "a remote in /tmp keeps its clone");
        drop(_gone);
    }
}

#[test]
fn sc_only_live_a_live_ticket_name_is_kept_under_only_and_a_dotted_name_is_a_whole_name() {
    let f = fix();
    fs::write(f.lanes.join("lane-1"), lane_rec("tk")).unwrap();
    // a depth-1 name with dots (the wrapper's `<t>.<d>.<d>` clone names) is a name like any other for --only
    let dotted = f.clean("tk.1234.5678");
    let other = f.clean("other");
    let ts = now_ms() + 3_600_000;
    // --only skips the busy check only: a live ticket still keeps its clone
    let o = f.cmd(ts, &["--only", "tk.1234.5678"]).args(f.applying()).output().unwrap();
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "tk.1234.5678", "keep live-lane");
    no_item(&o, "other");
    total(&o, "apply", 0, 1, 0);
    assert!(dotted.is_dir() && other.is_dir());
    // the name is matched as a whole: neither `tk` nor `other` reaches `tk.1234.5678`
    let o = f.cmd(ts, &["--only", "tk"]).args(f.applying()).output().unwrap();
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(lines(&o).len(), 1, "no entry is named: {:?}", lines(&o));
    total(&o, "apply", 0, 0, 0);
    let o = f.cmd(ts, &["--only", "other"]).args(f.applying()).output().unwrap();
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "other", "deleted");
    no_item(&o, "tk.1234.5678");
    assert!(!other.exists() && dotted.is_dir(), "only the clone --only names is handled");
}

// ---- refusals, the record, privacy, usage

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

fn harness(args: &[String]) -> Output {
    Command::new(BIN).args(args).stdin(Stdio::null()).env_remove("HARNESS_CONFIG").output().unwrap()
}

#[test]
fn sc_refuse_the_option_config_root_lanes_and_record_refusals_are_exit_2_one_line_and_delete_nothing() {
    let f = fix();
    let a = f.clean("a");
    let ts = (now_ms() + 3_600_000).to_string();
    let (cfg, lanes, lcfg, tmp) = (s(&f.config), s(&f.lanes), s(&f.lanes_config), s(&f.job_tmp));
    let rec = s(&f.rec);
    let base = |cfg: &str, lanes: &str, lcfg: &str, tmp: &str| strs(&["scratch", "clean", "--config", cfg, "--lanes-dir", lanes, "--lanes-config", lcfg, "--job-tmp", tmp, "--ts-ms", &ts]);
    // (label, the whole command, the stderr line after `scratch: `)
    let mut cases: Vec<(&str, Vec<String>, String)> = Vec::new();
    let mut bad = |label: &'static str, cmd: Vec<String>, extra: &[&str], phrase: &str| {
        let mut cmd = cmd;
        cmd.extend(strs(extra));
        // every refusal is run under --apply, so a missing refusal would delete the clone
        cmd.extend(strs(&["--apply", "--record", &rec]));
        cases.push((label, cmd, format!("scratch: {phrase}\n")));
    };
    let b = base(&cfg, &lanes, &lcfg, &tmp);
    bad("unknown option", b.clone(), &["--wat"], "unknown option");
    bad("a flag given twice", b.clone(), &["--config", &cfg], "an option was given twice");
    bad("--apply twice", b.clone(), &["--apply"], "--apply was given twice");
    bad("--only with a slash", b.clone(), &["--only", "a/b"], "--only must name a depth-1 entry of the job tmp (a folder name: no slash, not `.` or `..`)");
    bad("--only dot", b.clone(), &["--only", "."], "--only must name a depth-1 entry of the job tmp (a folder name: no slash, not `.` or `..`)");
    bad("--only dot-dot", b.clone(), &["--only", ".."], "--only must name a depth-1 entry of the job tmp (a folder name: no slash, not `.` or `..`)");
    // the word is not echoed: a path given where an option belongs must not come back on stderr (round 3, B4)
    bad("a word where an option belongs", b.clone(), &["stray"], "unexpected argument");
    bad("a path where an option belongs", b.clone(), &["/srv/someone/private/path"], "unexpected argument");
    bad("a relative --lanes-dir", base(&cfg, "lanes", &lcfg, &tmp), &[], "--lanes-dir must be an absolute path with no `.` or `..` component");
    bad("--lanes-dir with dot-dot", base(&cfg, f.lanes.join("../lanes").to_str().unwrap(), &lcfg, &tmp), &[], "--lanes-dir must be an absolute path with no `.` or `..` component");
    bad("a missing --lanes-config file", base(&cfg, &lanes, f.t.0.join("nope.yaml").to_str().unwrap(), &tmp), &[], "lanes config unreadable");
    fs::write(f.t.0.join("junk.yaml"), "not: [a config\n").unwrap();
    bad("an invalid --lanes-config file", base(&cfg, &lanes, f.t.0.join("junk.yaml").to_str().unwrap(), &tmp), &[], "lanes config unreadable");
    bad("a missing --config file", base(f.t.0.join("nope.yaml").to_str().unwrap(), &lanes, &lcfg, &tmp), &[], "config unreadable (config: file missing or unreadable)");
    bad("a config with no cleanup section", base(&lcfg, &lanes, &lcfg, &tmp), &[], "cleanup.jobs_root is missing from the config");
    // jobs_root set, busy_minutes not
    let half = f.t.0.join("half.yaml");
    fs::write(&half, format!("{CLEAN_CONFIG}\ncleanup:\n  jobs_root: {}\n", s(&f.jobs))).unwrap();
    bad("no busy_minutes", base(&s(&half), &lanes, &lcfg, &tmp), &[], "cleanup.busy_minutes is missing from the config");
    // the jobs root: one config file per root (they are all read when the cases run)
    let mut root_seq = 0usize;
    let mut with_root = |root: &Path| {
        root_seq += 1;
        let p = f.t.0.join(format!("root{root_seq}.yaml"));
        fs::write(&p, format!("{CLEAN_CONFIG}\ncleanup:\n  jobs_root: {}\n  busy_minutes: 15\n", s(root))).unwrap();
        s(&p)
    };
    bad("a jobs root that is not there", base(&with_root(&f.t.0.join("nope")), &lanes, &lcfg, &tmp), &[], "jobs root cannot be resolved");
    fs::write(f.t.0.join("afile"), b"x\n").unwrap();
    bad("a jobs root that is a file", base(&with_root(&f.t.0.join("afile")), &lanes, &lcfg, &tmp), &[], "jobs root is not a directory");
    // a jobs root inside a git work tree, holding a clone under the right shape
    let wt = f.t.0.join("wt");
    fs::create_dir_all(&wt).unwrap();
    git_init(&wt);
    commit(&wt, "wt");
    let jobs2 = wt.join("jobs");
    let tmp2 = jobs2.join("job-1/tmp");
    let a2 = clone_pushed(&f.bare, &tmp2.join("a"));
    bad("a jobs root inside a git work tree", base(&with_root(&jobs2), &lanes, &lcfg, &s(&tmp2)), &[], "jobs root is inside a git work tree");
    // the lanes dir
    bad("a missing lanes dir", base(&cfg, f.t.0.join("no-lanes").to_str().unwrap(), &lcfg, &tmp), &[], "lanes dir missing");
    // a record path that is relative or holds `..`
    let dotdot = f.t.0.join("out/../r.log");
    for (label, record) in [("a relative --record", "rec.log"), ("--record with dot-dot", dotdot.to_str().unwrap())] {
        let mut cmd = b.clone();
        cmd.extend(strs(&["--record", record, "--apply"]));
        cases.push((label, cmd, "scratch: --record must be an absolute path with no `.` or `..` component\n".to_string()));
    }
    // the record, by hand: each of these lies inside a root or in a folder that is not there
    for (label, record) in [("a record inside the jobs root", f.jobs.join("r.log")), ("a record inside the lanes dir", f.lanes.join("r.log")), ("a record in a folder that is not there", f.t.0.join("no-folder/r.log"))] {
        let mut cmd = b.clone();
        cmd.extend(strs(&["--apply", "--record", &s(&record)]));
        cases.push((label, cmd, "scratch: record must lie outside the roots, in an existing folder\n".to_string()));
    }
    // --ts-ms given again with a value that is not a non-negative integer (the base already holds one)
    for (label, value) in [("a word for --ts-ms", "x"), ("a negative --ts-ms", "-1"), ("an empty --ts-ms", ""), ("a fraction for --ts-ms", "1.5")] {
        let mut c = b.clone();
        c.drain(10..12);
        c.extend(strs(&["--ts-ms", value, "--apply", "--record", &rec]));
        cases.push((label, c, "scratch: --ts-ms must be a non-negative integer\n".to_string()));
    }
    // digits only, but over u64: twenty nines
    {
        let mut c = b.clone();
        c.drain(10..12);
        c.extend(strs(&["--ts-ms", "99999999999999999999", "--apply", "--record", &rec]));
        cases.push(("a --ts-ms over u64", c, "scratch: --ts-ms is out of range\n".to_string()));
    }
    // --apply and --record go together, either one alone is refused
    cases.push(("--apply without --record", { let mut c = b.clone(); c.push("--apply".into()); c }, "scratch: --apply needs --record (the run appends its lines to that file)\n".to_string()));
    cases.push(("--record without --apply", { let mut c = b.clone(); c.extend(strs(&["--record", &rec])); c }, "scratch: --record goes with --apply only\n".to_string()));
    // a flag without its value, as the last word of the command line (anywhere else it would take the next flag)
    for (flag, phrase) in [("--only", "--only is missing its value"), ("--config", "an option is missing its value"), ("--record", "an option is missing its value"), ("--ts-ms", "an option is missing its value")] {
        let mut c = b.clone();
        c.extend(strs(&["--apply", "--record", &rec, flag]));
        cases.push((flag, c, format!("scratch: {phrase}\n")));
    }
    // a missing required flag
    for (label, drop) in [("--config", 2usize), ("--lanes-dir", 4), ("--lanes-config", 6), ("--job-tmp", 8)] {
        let mut c = b.clone();
        c.drain(drop..drop + 2);
        cases.push((label, c, format!("scratch: --{} is required\n", ["config", "lanes-dir", "lanes-config", "job-tmp"][(drop - 2) / 2])));
    }
    for (label, cmd, want) in &cases {
        let o = harness(cmd);
        assert_eq!(code(&o), 2, "{label}: stdout {:?} stderr {:?}", out(&o), err(&o));
        assert!(out(&o).is_empty(), "{label}: a refusal prints nothing on stdout");
        assert_eq!(err(&o), *want, "{label}: the refusal is one stderr line");
        private_label(&o, label, &f.t);
    }
    assert!(a.is_dir() && a2.is_dir(), "nothing was deleted by a refused run");
}

fn private_label(o: &Output, label: &str, t: &Tmp) {
    assert!(!leaks_scratch(o, t.name(), &temp_opens()), "{label}: a scratch path was printed");
}

#[test]
fn sc_root_slash_a_jobs_root_that_resolves_to_the_filesystem_root_is_refused() {
    let f = fix();
    let a = f.clean("a");
    // the config loader refuses a value that ends in `/`, so the filesystem root reaches the verb through a link
    // to it. With `/<id>/tmp` the accepted shape under that root (on macOS `/private/tmp` is one), a run that
    // took it would walk a real top-level folder of the disk: the refusal comes before the job tmp is looked at.
    let link = f.t.0.join("slash");
    std::os::unix::fs::symlink("/", &link).unwrap();
    let cfg = f.t.0.join("slash.yaml");
    fs::write(&cfg, format!("{CLEAN_CONFIG}\ncleanup:\n  jobs_root: {}\n  busy_minutes: 15\n", s(&link))).unwrap();
    for tmp in [f.job_tmp.clone(), PathBuf::from("/no-such-id/tmp")] {
        let o = run_cmd(&cfg, &f.lanes, &f.lanes_config, &tmp, now_ms() + 3_600_000, &[]).args(f.applying()).output().unwrap();
        refused(&o, "jobs root may not be the filesystem root");
        private(&o, &f.t);
    }
    assert!(a.is_dir() && !f.rec.exists(), "a refused run deletes nothing and writes no record");
}

#[test]
fn sc_record_bad_a_record_that_cannot_be_opened_refuses_the_run_before_any_delete() {
    let f = fix();
    let a = f.clean("a");
    // a fifo at the record path: exit 2 at once (no hang), the clone still on disk
    let fifo = f.t.0.join("out/fifo");
    assert!(Command::new("/usr/bin/mkfifo").arg(&fifo).status().unwrap().success(), "mkfifo made the fifo");
    let o = f.cmd(now_ms() + 3_600_000, &["--record", &s(&fifo)]).arg("--apply").output().unwrap();
    refused(&o, "record cannot be opened");
    assert!(a.is_dir());
    // a link to a regular file outside the roots: exit 2, the outside file byte-equal
    let keep = f.t.0.join("out/keep.log");
    fs::write(&keep, b"outside\n").unwrap();
    let link = f.t.0.join("out/link.log");
    std::os::unix::fs::symlink(&keep, &link).unwrap();
    let o = f.cmd(now_ms() + 3_600_000, &["--record", &s(&link)]).arg("--apply").output().unwrap();
    refused(&o, "record cannot be opened");
    assert!(a.is_dir());
    assert_eq!(fs::read(&keep).unwrap(), b"outside\n", "nothing was appended through the link");
    // a folder of mode 555: the file cannot be created there
    if root_runner() {
        eprintln!("skipped: the effective uid is 0 and file modes are ignored");
    } else {
        let ro = f.t.0.join("ro");
        fs::create_dir_all(&ro).unwrap();
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o555)).unwrap();
        let _m = Mode(ro.clone(), 0o700);
        let rec = ro.join("r.log");
        let o = f.cmd(now_ms() + 3_600_000, &["--record", &s(&rec)]).arg("--apply").output().unwrap();
        refused(&o, "record cannot be opened");
        assert!(a.is_dir(), "the run refused before any delete");
        assert!(!rec.exists(), "no record was made");
    }
    // twin: the same run with a record that opens deletes the clone
    let o = f.apply(&[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "deleted");
}

#[test]
fn sc_record_full_a_failed_append_stops_the_run_at_once() {
    if !Path::new("/dev/full").exists() {
        eprintln!("skipped: no /dev/full on macOS");
        return;
    }
    let f = fix();
    let a = f.clean("a");
    let b = f.clean("b");
    // the open succeeds and every write fails
    let o = f.cmd(now_ms() + 3_600_000, &["--record", "/dev/full"]).arg("--apply").output().unwrap();
    assert_eq!(code(&o), 3, "stdout {:?} stderr {:?}", out(&o), err(&o));
    assert_eq!(err(&o), "scratch: record append failed\n");
    item(&o, "a", "deleted");
    assert_eq!(lines(&o).len(), 1, "no total line: {:?}", lines(&o));
    assert!(!a.exists(), "the first clone was deleted before the append failed");
    assert!(b.is_dir(), "the clone after it was not handled");
}

#[test]
fn sc_record_a_null_record_is_accepted() {
    let f = fix();
    let a = f.clean("a");
    let o = f.cmd(now_ms() + 3_600_000, &["--record", "/dev/null"]).arg("--apply").output().unwrap();
    assert_eq!(code(&o), 0, "{}", err(&o));
    item(&o, "a", "deleted");
    assert!(!a.exists());
}

#[test]
fn sc_privacy_no_output_line_holds_a_temp_root() {
    let f = fix();
    let a = clone_pushed(&f.bare, &f.job_tmp.join("a"));
    commit(&a, "local");
    f.clean("b");
    f.clean("c d");
    fs::write(f.lanes.join("lane-1"), lane_rec("tk")).unwrap();
    f.clean("tk");
    for o in [f.dry(&[]), f.apply(&[])] {
        assert_eq!(code(&o), 0, "{}", err(&o));
        assert!(lines(&o).len() >= 4);
        private(&o, &f.t);
    }
    let mut cmd = f.cmd(now_ms() + 3_600_000, &[]);
    cmd.args(f.applying()).env("TMPDIR", f.jobs.join("job-1"));
    private(&cmd.output().unwrap(), &f.t);
    private(&f.cmd(now_ms() + 3_600_000, &[]).args(f.applying()).arg("--record").arg(s(&f.jobs.join("r.log"))).output().unwrap(), &f.t);
    // the helper, both ways. On this machine: a child that prints a path of the scratch folders is caught.
    let printing = Command::new("/bin/echo").arg(&f.job_tmp).output().unwrap();
    assert!(leaks_scratch(&printing, f.t.name(), &temp_opens()), "the helper sees a printed scratch path");
    // On a runner's values (a temp folder of `/tmp`, where the bare temp root is part of the program's fixed
    // words): a printed scratch path and a printed path into the temp folder are caught, and the fixed words are
    // not a leak (a helper that looked for the bare `/tmp` refused them: the CI failure of round 2).
    let says = |text: &str| Command::new("/bin/echo").arg(text).output().unwrap();
    let runner = ["/tmp/".to_string()];
    assert!(leaks_scratch(&says("/tmp/hsc-7-0/jobs/job-1/tmp"), "hsc-7-0", &runner), "a printed scratch path is a leak");
    assert!(leaks_scratch(&says("cannot read /tmp/.harness-scratch-7-0.out"), "hsc-7-0", &runner), "a printed path into the temp folder is a leak");
    assert!(!leaks_scratch(&says("scratch: job tmp is not <jobs root>/<id>/tmp"), "hsc-7-0", &runner), "the fixed words are no leak");
    assert!(a.is_dir());
}

#[test]
fn the_usage_line_names_scratch_clean() {
    for args in [vec![], vec!["scratch"], vec!["scratch", "nope"]] {
        let o = harness(&strs(&args));
        assert_eq!(code(&o), 2, "{args:?}");
        assert!(out(&o).is_empty());
        let e = err(&o);
        assert!(e.contains("scratch clean --config <file> --lanes-dir <abs> --lanes-config <file> --job-tmp <abs>"), "{args:?}: {e}");
        assert!(e.contains("--apply --record"), "{args:?}: {e}");
    }
}
