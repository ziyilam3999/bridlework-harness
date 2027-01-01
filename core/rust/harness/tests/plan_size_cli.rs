//! Process-level tests for `harness plan size`. The real binary runs as a child against scratch git repos
//! built with local git only (no network). Each case run through `rule` compares the whole stdout. A refusal
//! case compares its stderr line (some by a needle), most also the exit code and an empty stdout; a few cases
//! compare one part of the output (a summary line, a log file, a line count). No test waits on a clock.
#![cfg(unix)]
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_harness");
const USAGE: &str = "usage: harness plan size <ticket-file> --repo-dir <absolute-dir> --from <full-sha> --to <full-sha> [--override <S|M|L> --by <jev|model|human> --reason <text> --log <absolute-file>]";
static SEQ: AtomicUsize = AtomicUsize::new(0);

struct Tmp(PathBuf);

impl Tmp {
    fn new() -> Tmp {
        let p = std::env::temp_dir().join(format!("psize-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::SeqCst)));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        Tmp(p.canonicalize().unwrap())
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn gitcmd(dir: &Path, args: &[&str]) -> Command {
    let contact = format!("user.email=t{}scratch", '@');
    let mut c = Command::new("git");
    c.arg("-C").arg(dir).args(["-c", "core.hooksPath=/dev/null", "-c", "user.name=t", "-c", contact.as_str(), "-c", "core.autocrlf=false", "-c", "commit.gpgsign=false"]).args(args);
    for k in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "GIT_OBJECT_DIRECTORY"] {
        c.env_remove(k);
    }
    c.stdin(Stdio::null());
    c
}

fn g(dir: &Path, args: &[&str]) -> String {
    let out = gitcmd(dir, args).output().unwrap();
    assert!(out.status.success(), "scratch git call failed: {:?} {:?}", args, String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A scratch git call that reads `input` from stdin.
fn g_stdin(dir: &Path, args: &[&str], input: &[u8]) {
    let mut c = gitcmd(dir, args);
    c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "scratch git call failed: {:?} {:?}", args, String::from_utf8_lossy(&out.stderr));
}

/// The sha of a new blob that holds `x`.
fn blob(dir: &Path) -> String {
    let mut c = gitcmd(dir, &["hash-object", "-w", "--stdin"]);
    c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().unwrap();
    child.stdin.take().unwrap().write_all(b"x").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "scratch git call failed: hash-object");
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn commit(dir: &Path) -> String {
    g(dir, &["commit", "-q", "-m", "m"]);
    g(dir, &["rev-parse", "HEAD"])
}

/// A commit with the tree of the one before it.
fn same_tree_commit(dir: &Path) -> String {
    g(dir, &["commit", "-q", "--allow-empty", "-m", "same tree"]);
    g(dir, &["rev-parse", "HEAD"])
}

/// Writes each file (making its folder), stages everything and commits; returns the new sha.
fn commit_all<B: AsRef<[u8]>>(dir: &Path, files: &[(&str, B)]) -> String {
    for (p, b) in files {
        let f = dir.join(p);
        fs::create_dir_all(f.parent().unwrap()).unwrap();
        fs::write(f, b).unwrap();
    }
    g(dir, &["add", "-A"]);
    commit(dir)
}

struct Repo {
    t: Tmp,
    dir: PathBuf,
}

fn repo() -> Repo {
    let t = Tmp::new();
    let dir = t.0.join("repo");
    fs::create_dir_all(&dir).unwrap();
    g(&dir, &["init", "-q"]);
    // Git's own background upkeep off, as for each scratch repo of this crate.
    for (k, v) in [("maintenance.auto", "false"), ("gc.auto", "0"), ("gc.autoDetach", "false")] {
        g(&dir, &["config", k, v]);
    }
    Repo { t, dir }
}

impl Repo {
    /// A second clone of the repo at another path (each clone gets its own folder).
    fn cloned(&self) -> PathBuf {
        let c = self.t.0.join(format!("clone-{}", SEQ.fetch_add(1, Ordering::SeqCst)));
        g(&self.dir, &["clone", "-q", self.dir.to_str().unwrap(), c.to_str().unwrap()]);
        c
    }
}

/// A base commit of two code files; the cases change something on top of it.
fn base(r: &Repo) -> String {
    commit_all(&r.dir, &[("src/a.rs", "fn a() {}\n"), ("keep.txt", "k\n")])
}

/// Six changed paths on top of a base that holds `src/a.rs` to `src/e.rs`: five modified, one added.
const SIX: [(&str, &str); 6] = [("src/a.rs", "a2\n"), ("src/b.rs", "b2\n"), ("src/c.rs", "c2\n"), ("src/d.rs", "d2\n"), ("src/e.rs", "e2\n"), ("src/f.rs", "f\n")];

/// A base commit for the six-path cases: `keep.txt` and `src/a.rs` to `src/e.rs`.
fn six_base(r: &Repo) -> String {
    commit_all(&r.dir, &[("keep.txt", "k\n"), ("src/a.rs", "a\n"), ("src/b.rs", "b\n"), ("src/c.rs", "c\n"), ("src/d.rs", "d\n"), ("src/e.rs", "e\n")])
}

fn ticket_text(size: &str) -> String {
    format!("{{\"id\":\"t-1\",\"repo_id\":\"scratch-1\",\"title\":\"A title\",\"group\":\"grp\",\"size\":\"{size}\",\"objective\":\"An objective\",\"acceptance_criteria\":[\"one\"],\"dependencies\":[],\"risk\":\"normal\",\"owner_role\":\"execution_verification\",\"evidence_links\":[]}}")
}

/// A valid ticket file of id `t-1` with the given `size`, written beside the repo.
fn ticket(r: &Repo, size: &str) -> PathBuf {
    let f = r.t.0.join(format!("t-1-{size}.json"));
    fs::write(&f, ticket_text(size)).unwrap();
    f
}

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

fn run_raw(args: &[String]) -> Out {
    let mut c = Command::new(BIN);
    c.args(["plan", "size"]).args(args).stdin(Stdio::null());
    let o = c.output().unwrap();
    Out { code: o.status.code().unwrap_or(-1), stdout: String::from_utf8_lossy(&o.stdout).into_owned(), stderr: String::from_utf8_lossy(&o.stderr).into_owned() }
}

/// The arguments of one run on the repo at `dir`.
fn args_in(dir: &Path, ticket: &Path, from: &str, to: &str, extra: &[&str]) -> Vec<String> {
    let mut a = s(&[ticket.to_str().unwrap(), "--repo-dir", dir.to_str().unwrap(), "--from", from, "--to", to]);
    a.extend(s(extra));
    a
}

fn run(r: &Repo, ticket: &Path, from: &str, to: &str, extra: &[&str]) -> Out {
    run_raw(&args_in(&r.dir, ticket, from, to, extra))
}

/// A run that must succeed: exit 0, stderr empty; returns stdout.
fn ok(o: Out) -> String {
    assert_eq!(o.code, 0, "stderr: {}", o.stderr);
    assert_eq!(o.stderr, "");
    o.stdout
}

/// Makes the work tree of the repo at `dir` one the verb must not read: a tracked file rewritten (dirty), a
/// file that is not staged (untracked) and a file that is staged only (a changed index).
fn dirty(dir: &Path) {
    let listed = g(dir, &["ls-files"]);
    let tracked = listed.lines().find(|p| dir.join(p).is_file()).expect("a tracked file").to_string();
    fs::write(dir.join(tracked), "dirty\n").unwrap();
    fs::write(dir.join("zz-untracked.txt"), "not staged\n").unwrap();
    fs::write(dir.join("zz-staged.txt"), "staged only\n").unwrap();
    g(dir, &["add", "zz-staged.txt"]);
}

/// One rule case, and with it the same-inputs checks: the verb runs on the pair in the repo, a second time,
/// in a second clone of the repo at another path, and in that clone with a dirty work tree, an untracked
/// file and a changed index. The four stdouts are byte-equal; the first is returned, to be compared whole.
fn rule(r: &Repo, t: &Path, from: &str, to: &str) -> String {
    let first = ok(run(r, t, from, to, &[]));
    assert_eq!(ok(run(r, t, from, to, &[])), first, "a second run gives byte-equal stdout");
    let clone = r.cloned();
    let there = || ok(run_raw(&args_in(&clone, t, from, to, &[])));
    assert_eq!(there(), first, "a second clone of the repo, at another path, gives byte-equal stdout");
    dirty(&clone);
    assert_eq!(there(), first, "a dirty work tree, an untracked file and a changed index give byte-equal stdout");
    first
}

/// A run whose stdout cannot be written: a socket shut down for writing, so the write of the
/// result fails. Not a pipe: a process that another test is starting can hold a copy of its reading end.
fn run_shut(args: &[String]) -> Out {
    let (write, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
    write.shutdown(std::net::Shutdown::Write).unwrap();
    assert_eq!(std::io::Write::write(&mut &write, b"x").unwrap_err().kind(), std::io::ErrorKind::BrokenPipe);
    let mut c = Command::new(BIN);
    c.args(["plan", "size"]).args(args).stdin(Stdio::null()).stdout(Stdio::from(std::os::fd::OwnedFd::from(write)));
    let o = c.output().unwrap();
    Out { code: o.status.code().unwrap_or(-1), stdout: String::from_utf8_lossy(&o.stdout).into_owned(), stderr: String::from_utf8_lossy(&o.stderr).into_owned() }
}

fn yn(b: bool) -> &'static str {
    if b {
        "yes"
    } else {
        "no"
    }
}

fn line(path: &str, status: &str, test: bool, module: bool) -> String {
    format!("path={path} status={status} test={} module={}\n", yn(test), yn(module))
}

/// The fields of the summary line. ` split=owed` follows from `computed`.
#[derive(Clone, Copy, Default)]
struct Sum {
    size: &'static str,
    computed: &'static str,
    declared: &'static str,
    files: usize,
    tests: usize,
    modules: usize,
    why: &'static str,
}

/// A summary for a ticket of size `declared` whose final size is the computed size: why is `computed`.
fn sum(computed: &'static str, declared: &'static str, files: usize) -> Sum {
    Sum { size: computed, computed, declared, files, why: "computed", ..Sum::default() }
}

/// The summary line, last on stdout.
fn summary(from: &str, to: &str, s: Sum) -> String {
    let split = if s.computed == "L" { " split=owed" } else { "" };
    format!("size={} computed={} declared={} ticket=t-1 from={from} to={to} files={} new_tests={} new_modules={} why={}{split}\n", s.size, s.computed, s.declared, s.files, s.tests, s.modules, s.why)
}

fn log_line(from: &str, to: &str, computed: &str, over: &str, by: &str, effect: &str, reason: &str) -> String {
    format!("size-override ticket=t-1 from={from} to={to} computed={computed} override={over} by={by} effect={effect} reason={reason}\n")
}

/// A full raising override on the one-file diff (computed S).
fn raising(log: &Path) -> [&str; 8] {
    ["--override", "M", "--by", "jev", "--reason", "r", "--log", log.to_str().unwrap()]
}

/// A full override of `size` by `by` with `reason`, logged to `l`.
fn full<'a>(size: &'a str, by: &'a str, reason: &'a str, l: &'a str) -> [&'a str; 8] {
    ["--override", size, "--by", by, "--reason", reason, "--log", l]
}

/// Each file under `dir` with its bytes, in name order, following no link (`.git` included).
fn tree_bytes(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
    let mut names: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name()).collect();
    names.sort();
    for n in names {
        let p = dir.join(&n);
        let rel = p.strip_prefix(root).unwrap().to_string_lossy().into_owned();
        match fs::symlink_metadata(&p).unwrap().file_type() {
            k if k.is_dir() => tree_bytes(root, &p, out),
            k if k.is_file() => out.push((rel, fs::read(&p).unwrap())),
            _ => out.push((rel, Vec::new())),
        }
    }
}

// Mutant: read the 5-file edge as over 4, count no new test file, count no new Rust module, read a docs
// path as a code file, take the declared size as final, accept an override that lowers, write the log line
// before the lower check, accept a blank reason, or drop `--ignore-submodules=none` from the tree compare,
// and a named test below turns red.

/// S: one changed path, a code file, no new test file and no new Rust module.
#[test]
fn size_one_changed_code_file_is_s() {
    let r = repo();
    let b = base(&r);
    let t = ticket(&r, "S");
    let h = commit_all(&r.dir, &[("src/a.rs", "fn b() {}\n")]);
    assert_eq!(rule(&r, &t, &b, &h), line("src/a.rs", "M", false, false) + &summary(&b, &h, sum("S", "S", 1)));
    // A mode-only change is one modified path.
    let mut perm = fs::metadata(r.dir.join("src/a.rs")).unwrap().permissions();
    perm.set_mode(0o755);
    fs::set_permissions(r.dir.join("src/a.rs"), perm).unwrap();
    let x = commit_all(&r.dir, &[] as &[(&str, &[u8])]);
    assert_eq!(rule(&r, &t, &h, &x), line("src/a.rs", "M", false, false) + &summary(&h, &x, sum("S", "S", 1)));
    // A deleted code file is one changed path.
    g(&r.dir, &["rm", "-q", "src/a.rs"]);
    let d = commit(&r.dir);
    assert_eq!(rule(&r, &t, &x, &d), line("src/a.rs", "D", false, false) + &summary(&x, &d, sum("S", "S", 1)));
    // A changed submodule entry is one changed path (git does not check that the commit exists). The
    // committed `.gitmodules` marks it `ignore = all`: without `--ignore-submodules=none` the tree compare
    // lists no path. The config setting does not hide the entry: `diff-tree` does not read it.
    g(&r.dir, &["config", "diff.ignoreSubmodules", "all"]);
    fs::write(r.dir.join(".gitmodules"), "[submodule \"sub\"]\n\tpath = vendor/sub\n\tignore = all\n").unwrap();
    g(&r.dir, &["add", ".gitmodules"]);
    let point = |sha: &str| {
        g(&r.dir, &["update-index", "--add", "--cacheinfo", &format!("160000,{sha},vendor/sub")]);
        commit(&r.dir)
    };
    let p = point(&b);
    let q = point(&h);
    assert_eq!(rule(&r, &t, &p, &q), line("vendor/sub", "M", false, false) + &summary(&p, &q, sum("S", "S", 1)));
}

/// M: a `.md` path and a path under `docs` are not code files, so one such path is M; a `.md` path is not a
/// test file.
#[test]
fn size_one_docs_path_is_m() {
    let r = repo();
    let b = base(&r);
    let t = ticket(&r, "S");
    let h = commit_all(&r.dir, &[("src/a.rs", "fn a() {}\n"), ("keep.txt", "k\n"), ("docs/x.md", "# x\n")]);
    // Each case is compared and a differing output is kept; the assert at the end names each kept case. An
    // assert inside `rule` or `ok` still stops the test at that case.
    let mut failed: Vec<String> = Vec::new();
    let mut check = |what: &str, got: String, want: String| {
        if got != want {
            failed.push(format!("{what}\n got: {got:?}\nwant: {want:?}"));
        }
    };
    check("docs/x.md added", rule(&r, &t, &b, &h), line("docs/x.md", "A", false, false) + &summary(&b, &h, sum("M", "S", 1)));
    let h2 = commit_all(&r.dir, &[("docs/x.md", "# x\n"), ("README.md", "one\n")]);
    check("README.md added", rule(&r, &t, &h, &h2), line("README.md", "A", false, false) + &summary(&h, &h2, sum("M", "S", 1)));
    let h3 = commit_all(&r.dir, &[("README.md", "two\n")]);
    check("README.md modified", rule(&r, &t, &h2, &h3), line("README.md", "M", false, false) + &summary(&h2, &h3, sum("M", "S", 1)));
    let h4 = commit_all(&r.dir, &[("docs/tests/x.md", "# t\n")]);
    check("a test folder under docs holds no test file", rule(&r, &t, &h3, &h4), line("docs/tests/x.md", "A", false, false) + &summary(&h3, &h4, sum("M", "S", 1)));
    // A test file under docs is counted as a new test file; it is not a code file.
    let h5 = commit_all(&r.dir, &[("docs/tests/x.rs", "fn t() {}\n")]);
    check("docs/tests/x.rs added", rule(&r, &t, &h4, &h5), line("docs/tests/x.rs", "A", true, false) + &summary(&h4, &h5, Sum { tests: 1, ..sum("M", "S", 1) }));
    // A file under docs that is not `.md` and not a test file: one changed path, and M only because of its
    // folder (the same file under src would be S).
    let h6 = commit_all(&r.dir, &[("docs/diagram.svg", "<svg/>\n")]);
    check("docs/diagram.svg added", rule(&r, &t, &h5, &h6), line("docs/diagram.svg", "A", false, false) + &summary(&h5, &h6, sum("M", "S", 1)));
    assert!(failed.is_empty(), "{} case(s) failed:\n{}", failed.len(), failed.join("\n"));
}

/// M: one added path is M when it is a new test file or a new Rust module; each pattern is seen, and a
/// name one step off a pattern is a plain code file (S).
#[test]
fn size_one_added_test_or_module_is_m() {
    // (path, is a test file, is a new module, what it shows)
    let cases = [
        ("src/tests.rs", false, true, "a Rust module, whatever its name"),
        ("tests/a_cli.rs", true, false, "a tests folder"),
        ("src/__tests__/a.js", true, false, "a __tests__ folder"),
        ("src/c.test.ts", true, false, ".test."),
        ("src/c.spec.tsx", true, false, ".spec."),
        ("src/c_test.py", true, false, "_test."),
        ("src/c-test.go", true, false, "-test."),
        ("bw/x-smoke.sh", true, false, "a .sh name holding smoke"),
        ("core/src/b.rs", false, true, "a new Rust module"),
        ("bw/x-smoke.txt", false, false, "smoke in a name that is not .sh"),
        ("src/c.test.ts.snap", false, false, "a second dot after the ending"),
        ("core/srcb/b.rs", false, false, "a folder that only starts with src"),
    ];
    // Each case is compared and a differing output is kept; the assert at the end names each kept case. An
    // assert inside `rule` or `ok` still stops the test at that case.
    let mut failed: Vec<String> = Vec::new();
    for (path, test, module, what) in cases {
        let r = repo();
        let b = base(&r);
        let t = ticket(&r, "S");
        let h = commit_all(&r.dir, &[(path, "x\n")]);
        let computed = if test || module { "M" } else { "S" };
        let want = Sum { tests: usize::from(test), modules: usize::from(module), ..sum(computed, "S", 1) };
        let want = line(path, "A", test, module) + &summary(&b, &h, want);
        let got = rule(&r, &t, &b, &h);
        if got != want {
            failed.push(format!("{path}: {what}\n got: {got:?}\nwant: {want:?}"));
        }
    }
    assert!(failed.is_empty(), "{} case(s) failed:\n{}", failed.len(), failed.join("\n"));
    // A `.md` path in a tests folder is not a test file, and is not a code file either: M.
    let r = repo();
    let b = base(&r);
    let t = ticket(&r, "S");
    let h = commit_all(&r.dir, &[("tests/a_cli.md", "# t\n")]);
    assert_eq!(rule(&r, &t, &b, &h), line("tests/a_cli.md", "A", false, false) + &summary(&b, &h, sum("M", "S", 1)));
}

/// M: two to five changed paths, also when both are code files with no new test file.
#[test]
fn size_two_to_five_paths_are_m() {
    let r = repo();
    let b = commit_all(&r.dir, &[("src/a.rs", "fn a() {}\n"), ("tests/a.rs", "fn t() {}\n"), ("keep.txt", "k\n")]);
    let t = ticket(&r, "S");
    let h = commit_all(&r.dir, &[("src/a.rs", "fn b() {}\n"), ("tests/a.rs", "fn u() {}\n")]);
    assert_eq!(rule(&r, &t, &b, &h), line("src/a.rs", "M", false, false) + &line("tests/a.rs", "M", false, false) + &summary(&b, &h, sum("M", "S", 2)), "a modified test file is not a new test");
    let h2 = commit_all(&r.dir, &[("src/a.rs", "fn c() {}\n"), ("src/b.rs", "b\n"), ("src/c.rs", "c\n"), ("src/d.rs", "d\n"), ("docs/x.md", "# x\n"), ("tests/a.rs", "fn t() {}\n")]);
    let want = [line("docs/x.md", "A", false, false), line("src/a.rs", "M", false, false), line("src/b.rs", "A", false, true), line("src/c.rs", "A", false, true), line("src/d.rs", "A", false, true)].concat();
    assert_eq!(rule(&r, &t, &b, &h2), want + &summary(&b, &h2, Sum { modules: 3, ..sum("M", "S", 5) }), "5 paths is still M");
    // A rename is the old path and the new path: 2 files.
    let n = repo();
    let nb = base(&n);
    g(&n.dir, &["mv", "src/a.rs", "src/z.rs"]);
    let nh = commit(&n.dir);
    assert_eq!(rule(&n, &t, &nb, &nh), line("src/a.rs", "D", false, false) + &line("src/z.rs", "A", false, true) + &summary(&nb, &nh, Sum { modules: 1, ..sum("M", "S", 2) }));
}

/// L: over five changed paths, also when five of the six are deletions; the summary ends ` split=owed`.
#[test]
fn size_over_five_paths_is_l_with_split_owed() {
    let r = repo();
    let b = six_base(&r);
    let t = ticket(&r, "S");
    let h = commit_all(&r.dir, &SIX);
    let want = [line("src/a.rs", "M", false, false), line("src/b.rs", "M", false, false), line("src/c.rs", "M", false, false), line("src/d.rs", "M", false, false), line("src/e.rs", "M", false, false), line("src/f.rs", "A", false, true)].concat();
    assert_eq!(rule(&r, &t, &b, &h), want + &summary(&b, &h, Sum { modules: 1, ..sum("L", "S", 6) }));
    fs::write(r.dir.join("keep.txt"), "k2\n").unwrap();
    g(&r.dir, &["add", "keep.txt"]);
    g(&r.dir, &["rm", "-q", "src/a.rs", "src/b.rs", "src/c.rs", "src/d.rs", "src/e.rs"]);
    let d = commit(&r.dir);
    let want = [line("keep.txt", "M", false, false), line("src/a.rs", "D", false, false), line("src/b.rs", "D", false, false), line("src/c.rs", "D", false, false), line("src/d.rs", "D", false, false), line("src/e.rs", "D", false, false)].concat();
    assert_eq!(rule(&r, &t, &h, &d), want + &summary(&h, &d, sum("L", "S", 6)), "deletions count as changed paths");
}

/// The same inputs give the same bytes: two runs, the same pair in a second clone, a dirty work tree, an
/// untracked file and a changed index change nothing (each case run through `rule` gets those runs). Here the
/// three work tree states come one at a time in the repo, each shown by `git status` before the run on it, and
/// the repo and the ticket file hold the same bytes before and after the last run.
#[test]
fn size_same_inputs_give_the_same_bytes_and_nothing_is_written() {
    let r = repo();
    let b = base(&r);
    let h = commit_all(&r.dir, &[("src/a.rs", "fn b() {}\n"), ("tests/a_cli.rs", "t\n")]);
    let t = ticket(&r, "S");
    let want = line("src/a.rs", "M", false, false) + &line("tests/a_cli.rs", "A", true, false) + &summary(&b, &h, Sum { tests: 1, ..sum("M", "S", 2) });
    assert_eq!(rule(&r, &t, &b, &h), want);
    // One state at a time in the repo, each shown by `git status` before the run on it.
    let status = || String::from_utf8(gitcmd(&r.dir, &["-c", "status.showUntrackedFiles=normal", "status", "--porcelain"]).output().unwrap().stdout).unwrap();
    assert_eq!(status(), "", "the repo starts clean");
    fs::write(r.dir.join("src/a.rs"), "dirty\n").unwrap();
    assert!(status().contains(" M src/a.rs\n"), "a dirty tracked file");
    assert_eq!(ok(run(&r, &t, &b, &h, &[])), want, "a dirty work tree gives byte-equal stdout");
    fs::write(r.dir.join("zz-untracked.txt"), "not staged\n").unwrap();
    let shown = status();
    assert!(shown.contains("?? zz-untracked.txt\n"), "an untracked file, not staged: {shown:?}");
    assert_eq!(ok(run(&r, &t, &b, &h, &[])), want, "an untracked file gives byte-equal stdout");
    fs::write(r.dir.join("zz-staged.txt"), "staged only\n").unwrap();
    g(&r.dir, &["add", "zz-staged.txt"]);
    let shown = status();
    assert!(shown.contains("A  zz-staged.txt\n"), "a staged new file: {shown:?}");
    // The repo (`.git` included) and the ticket file hold the same bytes before and after the last run.
    // `git status` may rewrite the index itself, so it runs before the first snapshot and after the second.
    let snapshot = |p: &Path| {
        let mut out = Vec::new();
        tree_bytes(p, p, &mut out);
        out
    };
    let (before_repo, before_ticket) = (snapshot(&r.dir), fs::read(&t).unwrap());
    assert_eq!(ok(run(&r, &t, &b, &h, &[])), want, "a changed index gives byte-equal stdout");
    assert_eq!((status(), snapshot(&r.dir), fs::read(&t).unwrap()), (shown, before_repo, before_ticket), "the repo and the ticket file are not written");
}

/// The ticket's `size` raises the computed size and does not lower it.
#[test]
fn size_ticket_size_raises_and_does_not_lower() {
    let r = repo();
    let b = base(&r);
    let h = commit_all(&r.dir, &[("src/a.rs", "fn b() {}\n")]);
    let one = line("src/a.rs", "M", false, false);
    let raised = Sum { size: "M", why: "declared", ..sum("S", "M", 1) };
    assert_eq!(rule(&r, &ticket(&r, "M"), &b, &h), one.clone() + &summary(&b, &h, raised), "a ticket of size M on a one-file diff");
    assert_eq!(rule(&r, &ticket(&r, "L"), &b, &h), one.clone() + &summary(&b, &h, Sum { size: "L", declared: "L", ..raised }), "a ticket of size L on a one-file diff");
    assert_eq!(rule(&r, &ticket(&r, "S"), &b, &h), one + &summary(&b, &h, sum("S", "S", 1)), "equal sizes name computed");
    // A computed L stays L for a ticket of size S; it prints split=owed.
    let x = commit_all(&r.dir, &SIX);
    let want = "size=L computed=L declared=S ticket=t-1 files=6 new_tests=0 new_modules=5 why=computed split=owed";
    assert_eq!(ok(run(&r, &ticket(&r, "S"), &b, &x, &[])).lines().next_back().unwrap().replace(&format!(" from={b} to={x}"), ""), want, "a ticket of size S on a six-path diff");
    // A declared L on a six-path diff of modified paths only: computed and declared tie, so why=computed.
    let y = commit_all(&r.dir, &[("src/a.rs", "a3\n"), ("src/b.rs", "b3\n"), ("src/c.rs", "c3\n"), ("src/d.rs", "d3\n"), ("src/e.rs", "e3\n"), ("src/f.rs", "f3\n")]);
    let want = "size=L computed=L declared=L ticket=t-1 files=6 new_tests=0 new_modules=0 why=computed split=owed";
    assert_eq!(ok(run(&r, &ticket(&r, "L"), &x, &y, &[])).lines().next_back().unwrap().replace(&format!(" from={x} to={y}"), ""), want, "a tie of computed and declared");
}

/// An override that raises is accepted and one line is appended to the log. An override that lowers is
/// refused: exit 1, one stderr line, no stdout, the log as it was.
#[test]
fn size_override_that_raises_is_logged_and_one_that_lowers_is_refused() {
    let r = repo();
    let b = base(&r);
    let h = commit_all(&r.dir, &[("src/a.rs", "fn b() {}\n")]);
    let t = ticket(&r, "S");
    let one = line("src/a.rs", "M", false, false);
    let log = r.t.0.join("override.log");
    assert_eq!(ok(run(&r, &t, &b, &h, &raising(&log))), one.clone() + &summary(&b, &h, Sum { size: "M", why: "override", ..sum("S", "S", 1) }));
    assert_eq!(fs::read_to_string(&log).unwrap(), log_line(&b, &h, "S", "M", "jev", "raised", "r"), "the log file is created");
    // An override equal to the computed size is accepted and logged as `same`; the summary why names
    // computed first (the tie rule).
    let same = r.t.0.join("same.log");
    let keep = ["--override", "S", "--by", "human", "--reason", "keep it", "--log", same.to_str().unwrap()];
    assert_eq!(ok(run(&r, &t, &b, &h, &keep)), one.clone() + &summary(&b, &h, sum("S", "S", 1)));
    assert_eq!(fs::read_to_string(&same).unwrap(), log_line(&b, &h, "S", "S", "human", "same", "keep it"));
    // A second accepted call appends a second line; other lines stay.
    let again = ["--override", "L", "--by", "model", "--reason", "again", "--log", log.to_str().unwrap()];
    assert_eq!(ok(run(&r, &t, &b, &h, &again)), one.clone() + &summary(&b, &h, Sum { size: "L", why: "override", ..sum("S", "S", 1) }));
    let kept = log_line(&b, &h, "S", "M", "jev", "raised", "r") + &log_line(&b, &h, "S", "L", "model", "raised", "again");
    assert_eq!(fs::read_to_string(&log).unwrap(), kept, "other lines stay");
    // A log that does not end with a newline gets one first, so the new line is a whole line.
    let open = r.t.0.join("open.log");
    fs::write(&open, "old").unwrap();
    assert_eq!(ok(run(&r, &t, &b, &h, &raising(&open))), one.clone() + &summary(&b, &h, Sum { size: "M", why: "override", ..sum("S", "S", 1) }));
    assert_eq!(fs::read_to_string(&open).unwrap(), format!("old\n{}", log_line(&b, &h, "S", "M", "jev", "raised", "r")));
    // The log line is written before stdout. With a stdout that cannot be written the verb exits 2 with
    // `stdout cannot be written`, and the line of the accepted override stays in the log. The same run
    // with no override exits 2 the same way.
    let shut = r.t.0.join("shut.log");
    let o = run_shut(&args_in(&r.dir, &t, &b, &h, &raising(&shut)));
    assert_eq!((o.code, o.stdout.as_str()), (2, ""), "stderr: {}", o.stderr);
    assert_eq!(o.stderr, "harness: error: stdout cannot be written\n");
    assert_eq!(fs::read_to_string(&shut).unwrap(), log_line(&b, &h, "S", "M", "jev", "raised", "r"), "the log line stays");
    let o = run_shut(&args_in(&r.dir, &t, &b, &h, &[]));
    assert_eq!((o.code, o.stdout.as_str(), o.stderr.as_str()), (2, "", "harness: error: stdout cannot be written\n"), "no override");

    // A computed L is not lowered: by each author, with a log that exists and with one that is missing.
    let r6 = repo();
    let b6 = six_base(&r6);
    let t6 = ticket(&r6, "S");
    let x = commit_all(&r6.dir, &SIX);
    let never = r6.t.0.join("never.log");
    for (by, l) in [("human", &log), ("jev", &log), ("model", &never)] {
        let read = |p: &Path| fs::read(p).ok().map(|b| String::from_utf8_lossy(&b).into_owned());
        let before = read(l);
        let o = run(&r6, &t6, &b6, &x, &["--override", "M", "--by", by, "--reason", "r", "--log", l.to_str().unwrap()]);
        assert_eq!((o.code, o.stdout.as_str()), (1, ""), "{by}: stderr: {}", o.stderr);
        assert_eq!(o.stderr, "harness: size refused: override-lowers computed=L override=M\n", "{by}");
        assert_eq!(read(l), before, "{by}: the log is byte-equal to before");
    }
    assert!(!never.exists(), "a refused override creates no log file");
    for size in ["S", "M"] {
        let o = run(&r6, &t6, &b6, &x, &["--override", size, "--by", "human", "--reason", "r", "--log", log.to_str().unwrap()]);
        assert_eq!(o.stderr, format!("harness: size refused: override-lowers computed=L override={size}\n"), "{size}");
    }
    assert_eq!(fs::read_to_string(&log).unwrap(), kept, "no refused call wrote a line");

    // A --log that is a symlink or a folder is refused: exit 2, nothing on stdout, nothing written.
    let real = r.t.0.join("real.log");
    fs::write(&real, "old\n").unwrap();
    let folder = r.t.0.join("a-folder");
    fs::create_dir_all(&folder).unwrap();
    std::os::unix::fs::symlink(&real, r.t.0.join("link.log")).unwrap();
    std::os::unix::fs::symlink(&folder, r.t.0.join("dir.log")).unwrap();
    for (name, l) in [("a symlink to a file", r.t.0.join("link.log")), ("a symlink to a folder", r.t.0.join("dir.log")), ("a folder", folder.clone())] {
        let o = run(&r, &t, &b, &h, &raising(&l));
        assert_eq!((o.code, o.stdout.as_str()), (2, ""), "{name}: stderr: {}", o.stderr);
        assert_eq!(o.stderr, "harness: error: --log is not a plain file\n", "{name}");
    }
    assert_eq!(fs::read_to_string(&real).unwrap(), "old\n", "the file behind the link is not written");
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 0, "the folder is not written into");
}

/// Ties: the final size is the largest, `why` names the first equal of computed, declared, override, and
/// the log `effect` compares the override with the computed size only.
#[test]
fn size_ties_name_declared_before_override() {
    let r = repo();
    let b = base(&r);
    let h = commit_all(&r.dir, &[("src/a.rs", "fn b() {}\n")]);
    let one = line("src/a.rs", "M", false, false);
    let with = |size: &str, over: &str, by: &str| {
        let log = r.t.0.join(format!("tie-{size}-{over}-{by}.log"));
        let o = run(&r, &ticket(&r, size), &b, &h, &["--override", over, "--by", by, "--reason", "r", "--log", log.to_str().unwrap()]);
        (ok(o), fs::read_to_string(&log).unwrap())
    };
    // An override equal to the declared size: why=declared, and the log says raised (against computed).
    assert_eq!(with("M", "M", "jev"), (one.clone() + &summary(&b, &h, Sum { size: "M", why: "declared", ..sum("S", "M", 1) }), log_line(&b, &h, "S", "M", "jev", "raised", "r")));
    // Not below the computed size, so accepted and logged as raised; the declared L is still the final size.
    assert_eq!(with("L", "M", "model"), (one.clone() + &summary(&b, &h, Sum { size: "L", why: "declared", ..sum("S", "L", 1) }), log_line(&b, &h, "S", "M", "model", "raised", "r")));
    // An override above the declared size: why=override.
    assert_eq!(with("M", "L", "human"), (one + &summary(&b, &h, Sum { size: "L", why: "override", ..sum("S", "M", 1) }), log_line(&b, &h, "S", "L", "human", "raised", "r")));
}

/// An override without a reason is refused: the usage line, exit 2, no stdout, the log untouched. The four
/// override flags go together and each has one shape.
#[test]
fn size_override_without_a_reason_is_refused() {
    let r = repo();
    let b = base(&r);
    let h = commit_all(&r.dir, &[("src/a.rs", "fn b() {}\n")]);
    let t = ticket(&r, "S");
    let log = r.t.0.join("never.log");
    let l = log.to_str().unwrap();
    let long = "r".repeat(201);
    let cases: Vec<(&str, Vec<&str>)> = vec![
        ("--override with no --reason", vec!["--override", "M", "--by", "jev", "--log", l]),
        ("--override with no --by", vec!["--override", "M", "--reason", "r", "--log", l]),
        ("--override with no --log", vec!["--override", "M", "--by", "jev", "--reason", "r"]),
        ("--reason with no --override", vec!["--reason", "r"]),
        ("--by with no --override", vec!["--by", "jev"]),
        ("--log with no --override", vec!["--log", l]),
        ("--by Jev", full("M", "Jev", "r", l).to_vec()),
        ("--by other", full("M", "other", "r", l).to_vec()),
        ("--override m", full("m", "jev", "r", l).to_vec()),
        ("--override XL", full("XL", "jev", "r", l).to_vec()),
        ("--override empty", full("", "jev", "r", l).to_vec()),
        ("--reason empty", full("M", "jev", "", l).to_vec()),
        ("--reason of three blanks", full("M", "jev", "   ", l).to_vec()),
        ("--reason with a newline", full("M", "jev", "a\nb", l).to_vec()),
        ("--reason with byte 0x01", full("M", "jev", "a\u{1}b", l).to_vec()),
        ("--reason of 201 bytes", full("M", "jev", &long, l).to_vec()),
    ];
    for (name, extra) in cases {
        let o = run(&r, &t, &b, &h, &extra);
        assert_eq!((o.code, o.stdout.as_str()), (2, ""), "{name}: stderr: {}", o.stderr);
        assert_eq!(o.stderr, format!("{USAGE}\n"), "{name}");
        assert!(!log.exists(), "{name}: writes no log");
    }
    // Twins: a 200 byte reason is the limit, and a reason keeps its blanks.
    let cap = r.t.0.join("cap.log");
    assert_eq!(run(&r, &t, &b, &h, &full("M", "jev", &"r".repeat(200), cap.to_str().unwrap())).code, 0);
    assert_eq!(fs::read_to_string(&cap).unwrap(), log_line(&b, &h, "S", "M", "jev", "raised", &"r".repeat(200)));
    let pad = r.t.0.join("pad.log");
    assert_eq!(run(&r, &t, &b, &h, &full("M", "jev", " r ", pad.to_str().unwrap())).code, 0);
    assert_eq!(fs::read_to_string(&pad).unwrap(), log_line(&b, &h, "S", "M", "jev", "raised", " r "));
    assert!(!log.exists(), "no refused run wrote the log named with the refused calls");
}

/// Flag and input refusals: exit 2, one stderr line (the usage line for a flag shape), no stdout, nothing
/// written.
#[test]
fn size_refuses_bad_flags_and_inputs() {
    let r = repo();
    let b = base(&r);
    let h = commit_all(&r.dir, &[("src/a.rs", "fn b() {}\n"), ("docs/x.md", "# x\n")]);
    let t = ticket(&r, "S");
    let log = r.t.0.join("never.log");
    let plain = r.t.0.join("plain");
    fs::create_dir_all(&plain).unwrap();
    let (t_s, dir) = (t.to_str().unwrap().to_string(), r.dir.to_str().unwrap().to_string());

    // Usage errors: the usage line on stderr.
    let check_usage = |name: &str, o: Out| {
        assert_eq!((o.code, o.stdout.as_str()), (2, ""), "{name}: stderr: {}", o.stderr);
        assert_eq!(o.stderr, format!("{USAGE}\n"), "{name}");
        assert!(!log.exists(), "{name}: writes no log");
    };
    check_usage("no ticket file", run_raw(&s(&["--repo-dir", &dir, "--from", &b, "--to", &h])));
    check_usage("two ticket files", run_raw(&s(&[&t_s, &t_s, "--repo-dir", &dir, "--from", &b, "--to", &h])));
    check_usage("unknown flag", run(&r, &t, &b, &h, &["--base", &b]));
    check_usage("equals form", run(&r, &t, &b, &h, &["--from=x"]));
    check_usage("a flag given twice", run(&r, &t, &b, &h, &["--from", &h]));
    check_usage("a flag with no value", run(&r, &t, &b, &h, &["--to"]));
    check_usage("relative --repo-dir", run_raw(&s(&[&t_s, "--repo-dir", "rel/repo", "--from", &b, "--to", &h])));
    check_usage("--repo-dir with a dot-dot part", run_raw(&s(&[&t_s, "--repo-dir", &format!("{dir}/../plain"), "--from", &b, "--to", &h])));
    check_usage("relative --log", run(&r, &t, &b, &h, &["--override", "M", "--by", "jev", "--reason", "r", "--log", "never.log"]));
    let (lost, upper, short, long) = ("1".repeat(40), "A".repeat(40), "a".repeat(39), format!("{b}1"));
    for (name, sha) in [("--from of 39 hex", &short), ("--from of upper-case hex", &upper), ("--from of 41 hex", &long)] {
        check_usage(name, run(&r, &t, sha, &h, &[]));
        check_usage(&name.replace("--from", "--to"), run(&r, &t, &b, sha, &[]));
    }

    // Content errors: `harness: error: <what>`, each with a full raising override, so "writes no log" is checked.
    let no_size = r.t.0.join("no-size.json");
    fs::write(&no_size, ticket_text("S").replace("\"size\":\"S\",", "")).unwrap();
    let xl = r.t.0.join("xl.json");
    fs::write(&xl, ticket_text("XL")).unwrap();
    let not_json = r.t.0.join("not-json.json");
    fs::write(&not_json, "{not json").unwrap();
    std::os::unix::fs::symlink(&plain, r.t.0.join("link.json")).unwrap();
    // A git repo whose config does not parse. It passes before the config is broken.
    let bad = repo();
    let (bb, bh) = (base(&bad), commit_all(&bad.dir, &[("src/a.rs", "fn b() {}\n")]));
    assert_eq!(ok(run(&bad, &t, &bb, &bh, &[])).lines().count(), 2, "the repo passes before its config is broken");
    let mut cfg = fs::OpenOptions::new().append(true).open(bad.dir.join(".git/config")).unwrap();
    cfg.write_all(b"\n[broken").unwrap();
    let tree = g(&r.dir, &["rev-parse", &format!("{h}^{{tree}}")]);
    let p = |x: &Path| x.to_str().unwrap().to_string();
    // (name, index of the argument in the full call, its new value, a needle of the stderr line)
    let cases: Vec<(&str, usize, String, &str)> = vec![
        ("ticket file missing", 0, p(&r.t.0.join("nope.json")), "the ticket file is missing"),
        ("ticket not json", 0, p(&not_json), "the ticket file is refused"),
        ("ticket without the size key", 0, p(&no_size), "`size`"),
        ("ticket size XL", 0, p(&xl), "`size`"),
        ("ticket is a symlink to a folder", 0, p(&r.t.0.join("link.json")), "not a plain file"),
        ("repo dir missing", 2, p(&r.t.0.join("no-such-dir")), "missing or not a folder"),
        ("repo dir is not a git repo", 2, p(&plain), "git could not read the repo dir"),
        ("repo config does not parse", 2, p(&bad.dir), "git could not read the repo dir"),
        ("repo dir inside the work tree", 2, p(&r.dir.join("src")), "not the top of the repo"),
        ("--from is a tree sha", 4, tree.clone(), "--from is not a commit of the repo"),
        ("--to is a tree sha", 6, tree, "--to is not a commit of the repo"),
        ("--from is an unknown sha", 4, lost.clone(), "--from is not a commit of the repo"),
        ("--to is an unknown sha", 6, lost, "--to is not a commit of the repo"),
        ("--from equal to --to", 6, b.to_string(), "--from equals --to"),
    ];
    for (name, at, v, needle) in cases {
        let mut a = args_in(&r.dir, &t, &b, &h, &[]);
        a.extend(s(&raising(&log)));
        a[at] = v;
        let o = run_raw(&a);
        assert_eq!((o.code, o.stdout.as_str()), (2, ""), "{name}: stderr: {}", o.stderr);
        assert_eq!(o.stderr.lines().count(), 1, "{name}: one stderr line, got: {}", o.stderr);
        assert!(o.stderr.starts_with("harness: error: ") && o.stderr.contains(needle), "{name}: {}", o.stderr);
        assert!(!log.exists(), "{name}: writes no log");
    }
    // The two refusals of the repo dir print the same stderr line, each checked on its own repo and commit pair.
    for (name, d, from, to) in [("not a git repo", &plain, &b, &h), ("config does not parse", &bad.dir, &bb, &bh)] {
        let o = run_raw(&args_in(d, &t, from, to, &[]));
        assert_eq!((o.code, o.stdout.as_str(), o.stderr.as_str()), (2, "", "harness: error: git could not read the repo dir\n"), "{name}");
    }
    // Twin: a symlink to a valid ticket file is read as its target and passes.
    let good = r.t.0.join("good-link.json");
    std::os::unix::fs::symlink(&t, &good).unwrap();
    let cap = r.t.0.join("good.log");
    assert_eq!(ok(run(&r, &good, &b, &h, &raising(&cap))).lines().count(), 3, "a symlink to a valid ticket file passes");

    // Two commits with equal trees change no path.
    let same = same_tree_commit(&r.dir);
    let never2 = r.t.0.join("never2.log");
    let mut a = args_in(&r.dir, &t, &h, &same, &[]);
    a.extend(s(&raising(&never2)));
    let o = run_raw(&a);
    assert_eq!((o.code, o.stdout.as_str()), (2, ""));
    assert_eq!(o.stderr, "harness: error: the diff changes no path\n");
    assert!(!never2.exists());

    // A changed path that is not UTF-8, and one that holds a control character (a newline), each planted
    // through git's own index (a file system may refuse such a name), on either side of the diff.
    for path_bytes in [&b"\xff.txt"[..], b"\n.txt"] {
        let x = repo();
        let xb = base(&x);
        let mut entry = format!("100644 {}\t", blob(&x.dir)).into_bytes();
        entry.extend_from_slice(path_bytes);
        entry.push(0);
        g_stdin(&x.dir, &["update-index", "-z", "--index-info"], &entry);
        let xh = commit(&x.dir);
        for (from, to) in [(&xb, &xh), (&xh, &xb)] {
            let o = run(&x, &t, from, to, &raising(&log));
            assert_eq!((o.code, o.stdout.as_str()), (2, ""), "{path_bytes:?}");
            assert_eq!(o.stderr, "harness: error: a changed path is not utf-8 or holds a control character\n", "{path_bytes:?}");
        }
    }
    assert!(!log.exists(), "no refused run wrote a log");

    // A rename setting of the repo config and a replace ref change nothing: renames stay off and the
    // replace ref is not followed.
    let n = repo();
    let nb = base(&n);
    g(&n.dir, &["config", "diff.renames", "true"]);
    g(&n.dir, &["mv", "src/a.rs", "src/z.rs"]);
    let renamed = commit(&n.dir);
    let other = commit_all(&n.dir, &[("src/z.rs", "fn a() {}\n"), ("docs/y.md", "# y\n")]);
    g(&n.dir, &["replace", &renamed, &other]);
    let want = line("src/a.rs", "D", false, false) + &line("src/z.rs", "A", false, true) + &summary(&nb, &renamed, Sum { modules: 1, ..sum("M", "S", 2) });
    assert_eq!(ok(run(&n, &t, &nb, &renamed, &[])), want, "a rename counts as 2 files");
}

/// `harness plan size` with bad flags prints its own usage line; `docs/plan-size.md` holds the contract
/// and `docs/plan-index.md` points at it.
#[test]
fn size_usage_line_and_docs() {
    for a in [vec![], s(&["--help"]), s(&["t.json"])] {
        let o = run_raw(&a);
        assert_eq!((o.code, o.stdout.as_str()), (2, ""), "stderr: {}", o.stderr);
        assert_eq!(o.stderr, format!("{USAGE}\n"));
    }
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docs");
    let doc = fs::read_to_string(docs.join("plan-size.md")).expect("the doc is committed");
    assert!(doc.lines().any(|l| l == USAGE), "the doc holds the usage line byte-equal");
    assert_eq!(doc.lines().filter(|l| l.starts_with("usage: harness plan size")).count(), 1, "one usage line in the doc");
    for needle in [
        "path=<path> status=<A|M|D|T> test=<yes|no> module=<yes|no>",
        "size=<S|M|L> computed=<S|M|L> declared=<S|M|L> ticket=<id> from=<sha> to=<sha> files=<n> new_tests=<n> new_modules=<n> why=<computed|declared|override>",
        "size-override ticket=<id> from=<sha> to=<sha> computed=<c> override=<o> by=<who> effect=<raised|same> reason=<text>",
        "harness: size refused: override-lowers computed=L override=M",
        "harness: error: stdout cannot be written",
        "git could not read the repo dir",
        "split=owed",
        "p1b-ticket-split.md",
        "Not covered",
    ] {
        assert!(doc.contains(needle), "the doc names {needle}");
    }
    let index = fs::read_to_string(docs.join("plan-index.md")).expect("the doc is committed");
    assert!(index.contains("plan-size.md") && index.contains("harness plan size"), "the plan index doc points at the page");
}
