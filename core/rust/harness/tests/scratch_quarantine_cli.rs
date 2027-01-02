//! Process-level tests for `harness scratch clean --quarantine` (docs/scratch.md is the contract; part 1's arms are
//! `scratch_clean_cli.rs`). Each arm makes its own temp roots, canonicalised (so `/var` and `/private/var` are one
//! folder on macOS). An old entry is one whose name carries the date 2020-01-01 with `quarantine_age_days: 3`; a young
//! one carries the date of the run's own `--ts-ms`. The git shapes the keep walk reads (a `.git` file, a
//! `worktrees/<name>/gitdir` record) are plain files, so most arms write them by hand; one arm makes a linked work
//! tree with the real git as the control. No network is used. No environment value other than the temp folder
//! (`std::env::temp_dir()`) is read at run time: the config sources are set on the child only.
#![cfg(unix)]
use harness::scratch::{clean_with_all_limits, clean_with_step_before_each_delete, keep_walk, parse_clean, LIMITS, QUARANTINE_LIMITS, QuarantineLimits};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const BIN: &str = env!("CARGO_BIN_EXE_harness");
/// The cargo cache tag line (the first line cargo writes into `target/CACHEDIR.TAG`).
const TAG: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55\n";
/// An entry that is always old: its name date is 2020-01-01.
const OLD: &str = "old-orch-chats-20200101";
/// 2020-01-01T00:00:00Z, in milliseconds.
const DATE_MS: u64 = 1_577_836_800_000;
const DAY_MS: u64 = 86_400_000;
static SEQ: AtomicUsize = AtomicUsize::new(0);

struct Tmp(PathBuf);

impl Tmp {
    fn new() -> Tmp {
        let raw = std::env::temp_dir().join(format!("hsq-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::SeqCst)));
        let _ = fs::remove_dir_all(&raw);
        fs::create_dir_all(&raw).unwrap();
        Tmp(raw.canonicalize().unwrap())
    }

    /// The root's unique folder name: each path of the test's scratch folders holds it.
    fn name(&self) -> &str {
        self.0.file_name().unwrap().to_str().unwrap()
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A mode-restoring guard for an arm that plants a mode 000 folder: the temp root must be removable.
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

/// The spelled temp roots, each opening a path (`<temp root>/`): what a printed path into the temp folder holds,
/// raw or canonical. Only this spelling is a needle: the bare temp root is one of the program's own fixed words on
/// a runner whose temp folder is `/tmp`, so it must not fire there. None when the temp folder is the filesystem root.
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

fn leaks(o: &Output, needle: &str) -> bool {
    out(o).contains(needle) || err(o).contains(needle)
}

fn leaks_scratch(o: &Output, name: &str, temp_opens: &[String]) -> bool {
    leaks(o, name) || temp_opens.iter().any(|t| leaks(o, t))
}

/// No path of the test's scratch folders (under the root `t`) appears on either stream.
fn private(o: &Output, t: &Tmp) {
    assert!(!leaks_scratch(o, t.name(), &temp_opens()), "a scratch path was printed: stdout {:?} stderr {:?}", out(o), err(o));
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

/// The civil date of the moment `ms` after the epoch, as `YYYYMMDD` (the test's own count, `civil_from_days`).
fn ymd(ms: u64) -> String {
    let z = (ms / DAY_MS) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y0 = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y0 + 1 } else { y0 };
    format!("{y:04}{m:02}{d:02}")
}

/// `count` bytes no file system stores compactly: a xorshift stream, nothing that repeats in a block.
fn noisy(count: usize) -> Vec<u8> {
    let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut v = Vec::with_capacity(count);
    for _ in 0..count {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        v.push(x as u8);
    }
    v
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

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

/// The exact stdout of a refused run: exit 2, nothing on stdout, one stderr line `scratch: <phrase>`.
fn refused(o: &Output, phrase: &str) {
    assert_eq!(code(o), 2, "stdout {:?} stderr {:?}", out(o), err(o));
    assert!(out(o).is_empty(), "a refusal prints nothing on stdout: {:?}", out(o));
    assert_eq!(err(o), format!("scratch: {phrase}\n"), "the refusal is one stderr line");
}

/// Exactly one line of the shape `item quarantine <kind> <rel> bytes=<n> <word>`.
fn qitem_in(ls: &[String], kind: &str, rel: &str, word: &str) {
    let pre = format!("item quarantine {kind} {rel} bytes=");
    let hits: Vec<&String> = ls.iter().filter(|l| l.starts_with(&pre)).collect();
    assert_eq!(hits.len(), 1, "exactly one item line for {kind} {rel}: {ls:?}");
    let rest = hits[0].strip_prefix(&pre).unwrap();
    let (n, tail) = rest.split_once(' ').expect("bytes=<n> <word>");
    assert!(!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()), "bytes is a number: {rest}");
    assert_eq!(tail, word);
}

fn qitem(o: &Output, kind: &str, rel: &str, word: &str) {
    qitem_in(&lines(o), kind, rel, word);
}

/// The `bytes=` of one quarantine item line.
fn qbytes_in(ls: &[String], kind: &str, rel: &str) -> u64 {
    let pre = format!("item quarantine {kind} {rel} bytes=");
    let hit = ls.iter().find(|l| l.starts_with(&pre)).unwrap_or_else(|| panic!("no item line for {kind} {rel}: {ls:?}"));
    hit.strip_prefix(&pre).unwrap().split(' ').next().unwrap().parse().unwrap()
}

/// No quarantine item line of any kind names `rel`.
fn qno_item_in(ls: &[String], rel: &str) {
    for kind in ["entry", "target", "node_modules", "build-output"] {
        let pre = format!("item quarantine {kind} {rel} ");
        assert!(!ls.iter().any(|l| l.starts_with(&pre)), "no item line for {rel}: {ls:?}");
    }
}

fn qno_item(o: &Output, rel: &str) {
    qno_item_in(&lines(o), rel);
}

/// The last line is the total line.
fn total_in(ls: &[String], mode: &str, delete: usize, kept: usize, failed: usize) {
    let last = ls.last().expect("a total line");
    let want = digits_out(&format!("total mode={mode} delete={delete} kept={kept} failed={failed} bytes=0 free_bytes=0"));
    assert_eq!(digits_out(last), want, "stdout: {ls:?}");
    assert!(last.contains("bytes=") && last.contains(" free_bytes="));
}

fn total(o: &Output, mode: &str, delete: usize, kept: usize, failed: usize) {
    total_in(&lines(o), mode, delete, kept, failed);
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

/// Does `got` match `want`, each `<n>` of `want` being one run of digits of `got` and each other byte equal? (The
/// concrete counts of a line stay literal; a size or a free space is `<n>`.)
fn shaped(want: &str, got: &str) -> bool {
    let mut rest = got;
    let parts: Vec<&str> = want.split("<n>").collect();
    for (i, part) in parts.iter().enumerate() {
        let after = match rest.strip_prefix(part) {
            Some(a) => a,
            None => return false,
        };
        rest = after;
        if i + 1 < parts.len() {
            let run = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
            if run == 0 {
                return false;
            }
            rest = &rest[run..];
        }
    }
    rest.is_empty()
}

/// The lines are exactly `want`, in order, each matched by `shaped`.
fn shaped_lines(ls: &[String], want: &[impl AsRef<str>]) -> bool {
    ls.len() == want.len() && ls.iter().zip(want).all(|(g, w)| shaped(w.as_ref(), g))
}

/// Each entry under `root`, in a fixed order: path, kind, size, mtime, the target of a link.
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

/// Does the file system tell `probe` from `PROBE`? On the default macOS file system it does not, so a folder spelled
/// `.GIT` is the folder `.git` there.
fn case_sensitive() -> bool {
    let t = Tmp::new();
    let p = t.0.join("cs-probe");
    fs::create_dir_all(&p).unwrap();
    fs::write(p.join("probe"), b"a").unwrap();
    fs::write(p.join("PROBE"), b"b").is_ok() && fs::read(p.join("probe")).unwrap() == b"a"
}

fn lane_rec(ticket: &str) -> String {
    format!("lane-record v1\nticket={ticket}\nrepo_id=r\nscope=a/\n")
}

fn file(dir: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let p = dir.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(&p, bytes).unwrap();
    p
}

/// A top-level entry of the quarantine dir (a real directory holding one file).
fn entry(q: &Path, name: &str) -> PathBuf {
    let p = q.join(name);
    fs::create_dir_all(&p).unwrap();
    file(&p, "notes.txt", b"session notes\n");
    p
}

/// A `node_modules` folder holding one file, its parents created.
fn nm(dir: &Path, rel: &str) -> PathBuf {
    let p = dir.join(rel);
    fs::create_dir_all(p.join("pkg")).unwrap();
    fs::write(p.join("pkg/index.js"), b"j\n").unwrap();
    p
}

/// A cargo-tagged `target` folder holding the tag, its parents created.
fn tagged(dir: &Path, rel: &str) -> PathBuf {
    let p = dir.join(rel);
    fs::create_dir_all(&p).unwrap();
    fs::write(p.join("CACHEDIR.TAG"), TAG).unwrap();
    p
}

/// An existing folder outside the quarantine dir, in the fixture's own temp root, named nowhere else.
fn outside(f: &QFix, name: &str) -> PathBuf {
    let p = f.out.join(name);
    fs::create_dir_all(&p).unwrap();
    p
}

/// The same, directly in the fixture's temp root (for a relative line whose `..` steps are counted).
fn beside(f: &QFix, name: &str) -> PathBuf {
    let p = f.t.0.join(name);
    fs::create_dir_all(&p).unwrap();
    p
}

/// A `.git` FILE at `dir/.git` naming `target` in its `gitdir:` line.
fn gitfile(dir: &Path, target: &Path) {
    file(dir, ".git", format!("gitdir: {}\n", s(target)).as_bytes());
}

/// A work tree record: `dir/.git/worktrees/<name>/gitdir` naming `target`.
fn record(dir: &Path, name: &str, target: &Path) {
    file(dir, &format!(".git/worktrees/{name}/gitdir"), format!("{}\n", s(target)).as_bytes());
}

/// The engine config without the `cleanup` section: the fixture writes that section itself.
const CLEAN_CONFIG: &str ="repos:\n\nbudgets:\n  s_wall_seconds: 1\n  s_tokens: 1\n  m_wall_seconds: 1\n  m_tokens: 1\n  l_wall_seconds: 1\n  l_tokens: 1\n\nshadow:\n  p1a_cap: 5\n  p4a_cap: 10\n  d2a_cap: 20\n  p7_cap: 10\n  p1a_token_budget: 1\n  p4a_token_budget: 1\n  d2a_token_budget: 1\n  p7_token_budget: 1\n\nlanes:\n  count: 4\n\nfriction:\n  inbox: /synthetic-inbox.jsonl\n\nfactory:\n  design_tier: T3\n";

/// One quarantine layout: the jobs root (`jobs`, one job `job-1`, its `tmp`), the lanes dir, the two configs, the
/// quarantine dir (`q`), an `out` folder outside it (the record file, the targets of links), and the config's
/// `cleanup` section: `jobs_root`, `busy_minutes: 15`, `quarantine_dir` and `quarantine_age_days: 3`, then `extra`
/// lines inside that section.
struct QFix {
    t: Tmp,
    jobs: PathBuf,
    job_tmp: PathBuf,
    lanes: PathBuf,
    config: PathBuf,
    lanes_config: PathBuf,
    q: PathBuf,
    out: PathBuf,
    rec: PathBuf,
}

/// The `cleanup` section text: the four keys, then `extra` lines.
fn cleanup_text(f: &QFix, extra: &[String]) -> String {
    let mut text = format!("{CLEAN_CONFIG}\ncleanup:\n  jobs_root: {}\n  busy_minutes: 15\n  quarantine_dir: {}\n  quarantine_age_days: 3\n", s(&f.jobs), s(&f.q));
    for e in extra {
        text.push_str(e);
        text.push('\n');
    }
    text
}

/// A config of the fixture's `cleanup` section with the lines of `keys` only (a file per arm).
fn keyed(f: &QFix, name: &str, keys: &[String]) -> PathBuf {
    let p = f.t.0.join(format!("{name}.yaml"));
    fs::write(&p, format!("{CLEAN_CONFIG}\ncleanup:\n{}", keys.join(""))).unwrap();
    p
}

fn qfix(extra: &[String]) -> QFix {
    let t = Tmp::new();
    let jobs = t.0.join("jobs");
    let job_tmp = jobs.join("job-1/tmp");
    let lanes = t.0.join("lanes");
    let q = t.0.join("q");
    let out = t.0.join("out");
    for d in [&job_tmp, &lanes, &q, &out] {
        fs::create_dir_all(d).unwrap();
    }
    let config = t.0.join("harness.yaml");
    let lanes_config = t.0.join("lanes.yaml");
    fs::write(&lanes_config, CLEAN_CONFIG).unwrap();
    let rec = out.join("record.log");
    let f = QFix { t, jobs, job_tmp, lanes, config, lanes_config, q, out, rec };
    fs::write(&f.config, cleanup_text(&f, extra)).unwrap();
    f
}

impl QFix {
    /// A run of the binary with `config` as its `--config`, in the quarantine-only form; `ts_ms` is the run's
    /// `--ts-ms`. `GIT_DIR`, `GIT_WORK_TREE` and `HARNESS_CONFIG` do not reach the child.
    fn cmd_at(&self, config: &Path, ts_ms: u64, extra: &[&str]) -> Command {
        let ts = ts_ms.to_string();
        let mut c = Command::new(BIN);
        c.args(["scratch", "clean", "--config", &s(config), "--lanes-dir", &s(&self.lanes), "--lanes-config", &s(&self.lanes_config), "--quarantine", "--ts-ms", &ts]);
        c.args(extra);
        for k in ["HARNESS_CONFIG", "GIT_DIR", "GIT_WORK_TREE"] {
            c.env_remove(k);
        }
        c
    }

    /// A dry run an hour ahead of the wall clock.
    fn dry(&self) -> Output {
        self.cmd_at(&self.config, now_ms() + 3_600_000, &[]).output().unwrap()
    }

    /// An apply run an hour ahead of the wall clock, its record at `rec`.
    fn apply(&self) -> Output {
        self.cmd_at(&self.config, now_ms() + 3_600_000, &["--apply", "--record", &s(&self.rec)]).output().unwrap()
    }

    /// The command of a run with BOTH parts (`--job-tmp` and `--quarantine`).
    fn both(&self, ts_ms: u64) -> Command {
        let ts = ts_ms.to_string();
        let mut c = Command::new(BIN);
        c.args(["scratch", "clean", "--config", &s(&self.config), "--lanes-dir", &s(&self.lanes), "--lanes-config", &s(&self.lanes_config), "--job-tmp", &s(&self.job_tmp), "--quarantine", "--ts-ms", &ts]);
        for k in ["HARNESS_CONFIG", "GIT_DIR", "GIT_WORK_TREE"] {
            c.env_remove(k);
        }
        c
    }

    /// The same run in-process (the library call the CLI makes), quarantine-only, with the quarantine caps `ql`.
    /// A fixture is used for ONE in-process run, and a twin run gets its own fixture with the same layout: the run
    /// lock of a run is released when its handle closes, and a child that a sibling test thread forks while the
    /// lock is held inherits that handle until its exec, so a next run on the same fixture can read `busy`.
    fn inproc(&self, apply: bool, ql: QuarantineLimits, step: &dyn Fn(&Path)) -> harness::scratch::Run {
        let mut v = strs(&["--config", &s(&self.config), "--lanes-dir", &s(&self.lanes), "--lanes-config", &s(&self.lanes_config), "--quarantine", "--ts-ms", &(now_ms() + 3_600_000).to_string()]);
        if apply {
            v.extend(strs(&["--apply", "--record", &s(&self.rec)]));
        }
        let a = parse_clean(&v).unwrap();
        clean_with_all_limits(&a, LIMITS, ql, step)
    }

    /// A seed commit and a bare twin of it, for the arms that need a pushed clone in the job tmp.
    fn seed(&self) -> PathBuf {
        let seed = self.t.0.join("seed");
        fs::create_dir_all(&seed).unwrap();
        git_init(&seed);
        commit(&seed, "seed");
        let bare = self.t.0.join("bare.git");
        g(&self.t.0, &["clone", "-q", "--bare", &s(&seed), &s(&bare)]);
        bare
    }
}

fn harness(args: &[String]) -> Output {
    Command::new(BIN).args(args).stdin(Stdio::null()).env_remove("HARNESS_CONFIG").output().unwrap()
}

// ---- skipped names, age, shapes

#[test]
fn sq_skip_the_shelf_dot_and_at_entries_are_never_entered_listed_or_touched() {
    let f = qfix(&[]);
    let shelf = file(&f.q, "@shelf/x/node_modules/pkg/index.js", b"j\n");
    let stage = file(&f.q, ".bw-stage.ab12/node_modules/pkg/index.js", b"j\n");
    let other = tagged(&f.q, "@other/target");
    file(&other, "debug/x.o", b"o\n");
    // a shape entry under the shelf is not a top-level entry: it stays too
    let shelved = file(&f.q, "@shelf/old-orch-chats-20200101/notes.txt", b"kept by the shelf\n");
    // the control: the same folders at the top level go
    let plain = nm(&f.q, "node_modules");
    let before = [snap(&f.q.join("@shelf")), snap(&f.q.join(".bw-stage.ab12")), snap(&f.q.join("@other"))];
    let o = f.apply();
    assert_eq!(code(&o), 0, "{}", err(&o));
    qitem(&o, "node_modules", "node_modules", "deleted");
    assert_eq!(lines(&o).len(), 2, "no line for a skipped name: {:?}", lines(&o));
    total(&o, "apply", 1, 0, 0);
    assert!(!plain.exists(), "the control is deleted");
    assert_eq!([snap(&f.q.join("@shelf")), snap(&f.q.join(".bw-stage.ab12")), snap(&f.q.join("@other"))], before, "nothing under a skipped name changed");
    assert!(shelf.is_file() && stage.is_file() && other.join("debug/x.o").is_file() && shelved.is_file());
}

#[test]
fn sq_age_an_entry_is_old_at_n_days_and_young_one_second_before() {
    let f = qfix(&[]);
    let exact = entry(&f.q, OLD);
    let mut ts = DATE_MS + 3 * DAY_MS; // exactly N = 3 days after the date in the name
    let o = f.cmd_at(&f.config, ts, &["--apply", "--record", &s(&f.rec)]).output().unwrap();
    assert_eq!(code(&o), 0, "{}", err(&o));
    qitem(&o, "entry", OLD, "deleted");
    total(&o, "apply", 1, 0, 0);
    assert!(!exact.exists(), "an entry exactly N days old is deleted");
    // N days minus one second: young, listed with no size, counted in kept
    let young = entry(&f.q, OLD);
    ts -= 1_000;
    let o = f.cmd_at(&f.config, ts, &[]).output().unwrap();
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(lines(&o), [format!("item quarantine entry {OLD} bytes=0 keep young"), format!("total mode=dry-run delete=0 kept=1 failed=0 bytes=0 free_bytes={}", free_of(&lines(&o)))], "a young entry is one line and not walked");
    assert!(young.is_dir(), "a dry run deletes nothing");
    // the control: one second later the same entry is old
    let o = f.cmd_at(&f.config, ts + 1_000, &[]).output().unwrap();
    qitem(&o, "entry", OLD, "would-delete");
    // a future date (100 days on: inside the current year + 1 at any time of year) is young too, with the wall clock as
    // "now"; a date before 2020 is no shape at all
    let now = now_ms() + 3_600_000;
    let future = format!("old-orch-chats-{}", ymd(now + 100 * DAY_MS));
    entry(&f.q, &future);
    entry(&f.q, "old-orch-chats-20191231");
    let o = f.cmd_at(&f.config, now, &[]).output().unwrap();
    assert_eq!(code(&o), 0, "{}", err(&o));
    qitem(&o, "entry", OLD, "would-delete");
    qitem(&o, "entry", &future, "keep young");
    qno_item(&o, "old-orch-chats-20191231");
    total(&o, "dry-run", 1, 1, 0);
}

/// The `free_bytes=` value of the total line, as text.
fn free_of(ls: &[String]) -> String {
    ls.last().unwrap().split(" free_bytes=").nth(1).unwrap().to_string()
}

#[test]
fn sq_shapes_only_the_session_shapes_are_entries_and_any_other_name_is_never_deleted_whole() {
    let f = qfix(&[]);
    // each of the five shapes is an entry (all dated 2020-01-01: old)
    let shapes = [
        "session-1234abcd-jobdir-20200101",
        "session-1234abcd-jobtmp-20200101",
        "orch-0abcdef0-tmp-20200101",
        "orch-0abcdef0-jobtmp-20200101",
        "orch-sa-checks-20200101",
        "old-orch-chats-20200101",
        "old-orch-tmp-20200101",
        "old-orch-jobtmp-20200101",
        "old-orch-chats-0abcdef0-20200101",
        "orch-00000000-tmp-20200101",
    ];
    // names of another shape: not deleted whole, not listed as an entry
    let others = [
        "orch-usage-20200101",
        "a47-teardown-20200101",
        "session-xyz-jobdir-20200101",
        "session-12345678-jobdir-12340101",
        "session-12345678-jobdir-20201301",
        "session-12345678-jobdir-20200230",
        "session-ABCDEF01-jobdir-20200101",
        "session-1234567-jobdir-20200101",
        "orch-0abcdef0-tmp-20191231",
        "orch-sa-checks-2020010",
        "orch-0abcdef0-work-20200101",
        "orch-0abcdef0-chats-20200101",
    ];
    for n in shapes {
        entry(&f.q, n);
    }
    for n in others {
        entry(&f.q, n);
    }
    // a top-level FILE with a shape name is not an entry
    file(&f.q, "orch-0abcdef1-tmp-20200101", b"a file\n");
    // build output inside a name of another shape is still handled (criterion 5)
    nm(&f.q, "a47-teardown-20200101/node_modules");
    let o = f.apply();
    assert_eq!(code(&o), 0, "{}", err(&o));
    for n in shapes {
        qitem(&o, "entry", n, "deleted");
        assert!(!f.q.join(n).exists(), "{n} is gone");
    }
    for n in others {
        qno_item(&o, n);
        assert!(f.q.join(n).join("notes.txt").is_file(), "{n} is kept whole");
    }
    qno_item(&o, "orch-0abcdef1-tmp-20200101");
    assert!(f.q.join("orch-0abcdef1-tmp-20200101").is_file());
    qitem(&o, "node_modules", "a47-teardown-20200101/node_modules", "deleted");
    total(&o, "apply", 11, 0, 0);
}

// ---- delete whole

#[test]
fn sq_whole_an_old_entry_holds_repos_with_unpushed_work_and_goes_whole_its_size_counts_the_git_folder() {
    let f = qfix(&[]);
    // a: the entry itself is a git repo with one unpushed commit and a stash, and 1 MiB of incompressible bytes
    // inside its `.git`
    let a = entry(&f.q, OLD);
    git_init(&a);
    file(&a, "f.txt", b"v1\n");
    commit(&a, "pushed nowhere: no remote at all");
    file(&a, "f.txt", b"wip\n");
    g(&a, &["stash", "-q"]);
    file(&a, "g.txt", b"local work\n");
    commit(&a, "unpushed");
    assert!(!g(&a, &["stash", "list"]).is_empty(), "the control: the stash is there");
    let big = file(&a, ".git/big.bin", &noisy(1 << 20));
    // b: a nested clone with no remote and a notes file beside it
    let b = entry(&f.q, "old-orch-tmp-20200101");
    let sub = b.join("sub/clone");
    fs::create_dir_all(&sub).unwrap();
    git_init(&sub);
    commit(&sub, "local commit of the nested clone");
    file(&b, "notes.txt", b"notes kept beside the clone\n");
    // the dry run lists both and deletes nothing
    let o = f.dry();
    assert_eq!(code(&o), 0, "{}", err(&o));
    qitem(&o, "entry", OLD, "would-delete");
    qitem(&o, "entry", "old-orch-tmp-20200101", "would-delete");
    assert_eq!(lines(&o).len(), 3, "one line per entry: {:?}", lines(&o));
    total(&o, "dry-run", 2, 0, 0);
    assert!(a.is_dir() && b.is_dir() && big.is_file(), "a dry run deletes nothing");
    // the size walk enters the repo's `.git`: the 1 MiB file counts, a sparse or compressed file could not under-count
    assert!(qbytes_in(&lines(&o), "entry", OLD) >= 1 << 20, "bytes counts the file inside `.git`: {:?}", lines(&o));
    // --apply deletes both whole
    let o = f.apply();
    assert_eq!(code(&o), 0, "{}", err(&o));
    qitem(&o, "entry", OLD, "deleted");
    qitem(&o, "entry", "old-orch-tmp-20200101", "deleted");
    total(&o, "apply", 2, 0, 0);
    assert!(!a.exists() && !b.exists(), "both entries are gone");
}

#[test]
fn sq_linked_an_old_entry_whose_repo_links_a_work_tree_outside_it_is_kept() {
    let f = qfix(&[]);
    let (q, e) = (&f.q, "20200101");
    let n = |h: &str| format!("old-orch-chats-{h}-{e}");
    // 1: a linked work tree made by the real git: the work tree's `.git` file names the main repo's folder
    let main = f.t.0.join("q2-target-gitfile");
    fs::create_dir_all(&main).unwrap();
    git_init(&main);
    commit(&main, "the main clone");
    let kept_gitfile = entry(q, &n("a0000001"));
    g(&main, &["worktree", "add", "-q", "-b", "side", &s(&kept_gitfile.join("wt"))]);
    assert!(kept_gitfile.join("wt/.git").is_file(), "the work tree holds a `.git` file");
    // build output inside the kept entry: left alone (the reading Q8 of the plan)
    let kept_target = tagged(&kept_gitfile, "target");
    // 2: a `.git` file whose target is gone
    let gone = entry(q, &n("a0000002"));
    gitfile(&gone.join("w"), &f.out.join("q2-target-gone/.git"));
    // 3: both ends of a linked pair
    let both = entry(q, &n("a0000003"));
    fs::create_dir_all(both.join("main/.git/worktrees/wt")).unwrap();
    fs::create_dir_all(both.join("wt")).unwrap();
    gitfile(&both.join("wt"), &both.join("main/.git/worktrees/wt"));
    file(&both, "main/.git/worktrees/wt/gitdir", format!("{}\n", s(&both.join("wt/.git"))).as_bytes());
    // 4: a bare repo (`HEAD`, `objects`, no `refs`) with a work tree record
    let kept_bare = entry(q, &n("a0000004"));
    file(&kept_bare, "bare/HEAD", b"ref: refs/heads/main\n");
    fs::create_dir_all(kept_bare.join("bare/objects")).unwrap();
    file(&kept_bare, "bare/worktrees/x/gitdir", format!("{}\n", s(&outside(&f, "q2-target-bare"))).as_bytes());
    // 5: a repo whose git folder is spelled `.GIT` (a case-sensitive file system only)
    let mut kept_upper: Option<PathBuf> = None;
    if case_sensitive() {
        let up = entry(q, &n("a0000005"));
        record(&up.join("repo"), "x", &outside(&f, "q2-target-upper"));
        fs::rename(up.join("repo/.git"), up.join("repo/.GIT")).unwrap();
        kept_upper = Some(up);
    } else {
        eprintln!("skipped: the file system is case-insensitive, so a folder spelled `.GIT` is the folder `.git`");
    }
    // 6: a non-bare repo with a work tree record
    let kept_rec = entry(q, &n("a0000006"));
    file(&kept_rec, "repo/.git/HEAD", b"ref: refs/heads/main\n");
    record(&kept_rec.join("repo"), "x", &outside(&f, "q2-target-records"));
    // 7: `a/b/.git` with a relative line that climbs out of the entry. Four `..` from the folder holding the file
    // (the entry's `a/b`) land in the fixture's temp root; from the entry top, the repo top or the run's working
    // folder the same text names a folder that is not there.
    let kept_dots = entry(q, &n("a0000007"));
    fs::create_dir_all(kept_dots.join("a/b")).unwrap();
    file(&kept_dots, "a/b/.git", b"gitdir: ../../../../q2-target-dots\n");
    let dots_target = beside(&f, "q2-target-dots");
    // 8: a relative record, taken from `.git/worktrees/x`: six `..` land in the temp root
    let kept_rel = entry(q, &n("a0000008"));
    file(&kept_rel, "repo/.git/HEAD", b"ref: refs/heads/main\n");
    file(&kept_rel, "repo/.git/worktrees/x/gitdir", b"../../../../../../q2-target-rel\n");
    let rel_target = beside(&f, "q2-target-rel");
    // the controls: the same relative texts resolved from a wrong base are not there
    let q_real = q.canonicalize().unwrap();
    assert!(!q_real.join(n("a0000007")).join("../../../../q2-target-dots").exists(), "from the entry top the line of arm 7 names nothing");
    assert!(!q_real.join(n("a0000008")).join("repo").join("../../../../../../q2-target-rel").exists(), "from the repo top the record of arm 8 names nothing");
    assert!(!std::env::current_dir().unwrap().join("../../../../q2-target-dots").exists() && !std::env::current_dir().unwrap().join("../../../../../../q2-target-rel").exists(), "from the working folder the same texts name nothing");
    let o = f.apply();
    assert_eq!(code(&o), 0, "{}", err(&o));
    let ls = lines(&o);
    let mut want: Vec<String> = vec![
        format!("item quarantine entry {} bytes=<n> keep linked-worktree", n("a0000001")),
        format!("repo {}/wt keep linked-worktree", n("a0000001")),
        format!("item quarantine entry {} bytes=<n> deleted", n("a0000002")),
        format!("item quarantine entry {} bytes=<n> deleted", n("a0000003")),
        format!("item quarantine entry {} bytes=<n> keep linked-worktree", n("a0000004")),
        format!("repo {}/bare keep linked-worktree", n("a0000004")),
    ];
    if kept_upper.is_some() {
        want.extend([
            format!("item quarantine entry {} bytes=<n> keep linked-worktree", n("a0000005")),
            format!("repo {}/repo keep linked-worktree", n("a0000005")),
        ]);
    }
    want.extend([
        format!("item quarantine entry {} bytes=<n> keep linked-worktree", n("a0000006")),
        format!("repo {}/repo keep linked-worktree", n("a0000006")),
        format!("item quarantine entry {} bytes=<n> keep linked-worktree", n("a0000007")),
        format!("repo {}/a/b keep linked-worktree", n("a0000007")),
        format!("item quarantine entry {} bytes=<n> keep linked-worktree", n("a0000008")),
        format!("repo {}/repo keep linked-worktree", n("a0000008")),
        format!("total mode=apply delete=2 kept={} failed=0 bytes=<n> free_bytes=<n>", if kept_upper.is_some() { 6 } else { 5 }),
    ]);
    assert!(shaped_lines(&ls, &want), "the full ordered output: {ls:?}");
    assert!(!gone.exists() && !both.exists(), "an entry whose link is gone, or that holds both ends, goes whole");
    for kept in [&kept_gitfile, &kept_bare, &kept_rec, &kept_dots, &kept_rel] {
        assert!(kept.join("notes.txt").is_file(), "{} is kept", kept.file_name().unwrap().to_str().unwrap());
    }
    if let Some(up) = &kept_upper {
        assert!(up.join("repo/.GIT/worktrees/x/gitdir").is_file());
    }
    assert!(kept_target.join("CACHEDIR.TAG").is_file(), "the tagged `target` of the kept entry is left alone");
    assert!(dots_target.is_dir() && rel_target.is_dir(), "the outside targets are untouched");
}

#[test]
fn sq_unreadable_what_the_walk_cannot_judge_keeps_the_whole_entry_and_the_run_goes_on() {
    let f = qfix(&[]);
    let (q, e) = (&f.q, "20200101");
    let n = |h: &str| format!("old-orch-chats-{h}-{e}");
    // an existing repo outside the quarantine dir, for the lines that name one
    let target = outside(&f, "q2-target-deep");
    fs::create_dir_all(target.join(".git")).unwrap();
    // 1: a `.git` file one level past the depth limit (24 below the entry top), naming that repo
    let deep = entry(q, &n("b0000001"));
    let mut p = deep.clone();
    for i in 0..24 {
        p = p.join(format!("d{i:02}"));
    }
    fs::create_dir_all(&p).unwrap();
    let deep_git = p.join(".git");
    assert_eq!(deep_git.strip_prefix(&deep).unwrap().components().count(), 25, "the `.git` file lies 25 levels below the entry top");
    fs::write(&deep_git, format!("gitdir: {}\n", s(&target.join(".git"))).as_bytes()).unwrap();
    // 4: a `.git` file that is no gitfile
    let garbage = entry(q, &n("b0000004"));
    file(&garbage, "w/.git", b"not a gitfile at all\n");
    // a plain old entry beside them, and the entry that goes
    let plain = entry(q, OLD);
    // 2 and 3: folders of mode 000 (skipped where the effective uid is 0)
    let mut modes: Vec<Mode> = Vec::new();
    let mut mode_entries = 0usize;
    // the `.git` folder holding the inner mode-000 folder (arm 3), for the on-disk check
    let mut inner_git: Option<PathBuf> = None;
    if root_runner() {
        eprintln!("skipped: the effective uid is 0 and file modes are ignored (the mode-000 arms)");
    } else {
        let locked = entry(q, &n("b0000002"));
        let dir = locked.join("locked");
        fs::create_dir_all(&dir).unwrap();
        file(&dir, "f.txt", b"x\n");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o000)).unwrap();
        modes.push(Mode(locked.clone(), 0o700));
        let inside = entry(q, &n("b0000003"));
        let inner = inside.join("repo/.git/locked");
        fs::create_dir_all(&inner).unwrap();
        fs::set_permissions(&inner, fs::Permissions::from_mode(0o000)).unwrap();
        modes.push(Mode(inside.clone(), 0o700));
        inner_git = Some(inside.join("repo/.git"));
        mode_entries = 2;
    }
    let o = f.apply();
    assert_eq!(code(&o), 0, "the run is not stopped: {}", err(&o));
    let ls = lines(&o);
    qitem_in(&ls, "entry", &n("b0000001"), "keep unreadable");
    if mode_entries == 2 {
        qitem_in(&ls, "entry", &n("b0000002"), "keep unreadable");
        qitem_in(&ls, "entry", &n("b0000003"), "keep unreadable");
    }
    qitem_in(&ls, "entry", &n("b0000004"), "keep unreadable");
    qitem_in(&ls, "entry", OLD, "deleted");
    assert_eq!(ls.len(), 4 + mode_entries, "one line per entry and the total: {ls:?}");
    total_in(&ls, "apply", 1, 2 + mode_entries, 0);
    assert!(deep_git.is_file() && garbage.join("w/.git").is_file(), "each kept entry is still on disk");
    for m in &modes {
        assert!(m.0.is_dir(), "a kept entry holding a mode-000 folder is still on disk");
    }
    if let Some(g) = &inner_git {
        assert!(g.join("locked").is_dir(), "the mode-000 folder inside the repo's `.git` is still on disk");
    }
    assert!(!plain.exists());
    drop(modes);
}

/// The entry limit on a plain old entry of 13 counted entries: 12 keeps it, 13 and 100 give `would-delete`. At 100 the
/// bigger entries kept for a reason other than the count stay kept. Dry runs in-process, with a lowered limit.
#[test]
fn sq_unreadable_only_the_count_depends_on_the_entry_limit_and_each_other_keep_stays() {
    assert_eq!(QUARANTINE_LIMITS.entry_visited, 2_000_000, "the limit the command runs with");
    assert_eq!(QUARANTINE_LIMITS.entry_depth, 24, "the depth limit the command runs with");
    let n = |h: &str| format!("old-orch-chats-{h}-20200101");
    for (limit, plain_word) in [(12, "keep unreadable"), (13, "would-delete"), (100, "would-delete")] {
        let f = qfix(&[]);
        let big = |h: &str| {
            let e = entry(&f.q, &n(h));
            for i in 0..12 {
                file(&e, &format!("f{i:02}"), b"f\n");
            }
            e
        };
        big("c0000001");
        let target = outside(&f, "q2-target-room");
        fs::create_dir_all(target.join(".git")).unwrap();
        gitfile(&big("c0000002").join("zz"), &target.join(".git"));
        file(&big("c0000003"), "w/.git", b"not a gitfile\n");
        let mut deep = big("c0000004");
        for i in 0..24 {
            deep = deep.join(format!("d{i:02}"));
        }
        file(&deep, "f.txt", b"x\n");
        let young = format!("old-orch-chats-{}", ymd(now_ms() + 100 * DAY_MS));
        entry(&f.q, &young);
        let mut locked: Option<Mode> = None;
        if !root_runner() {
            let e = big("c0000005");
            fs::create_dir_all(e.join("locked")).unwrap();
            fs::set_permissions(e.join("locked"), fs::Permissions::from_mode(0o000)).unwrap();
            locked = Some(Mode(e, 0o700));
        }
        let r = f.inproc(false, QuarantineLimits { entry_visited: limit, ..QUARANTINE_LIMITS }, &|_| {});
        qitem_in(&r.lines, "entry", &n("c0000001"), plain_word);
        qitem_in(&r.lines, "entry", &young, "keep young");
        if limit == 100 {
            qitem_in(&r.lines, "entry", &n("c0000002"), "keep linked-worktree");
            qitem_in(&r.lines, "entry", &n("c0000003"), "keep unreadable");
            qitem_in(&r.lines, "entry", &n("c0000004"), "keep unreadable");
            if locked.is_some() {
                qitem_in(&r.lines, "entry", &n("c0000005"), "keep unreadable");
            }
        }
    }
}

/// The keep walk with a small entry limit: build output and the inside of a `.git` folder do not count, and the
/// limit itself keeps the entry.
#[test]
fn sq_unreadable_unit_the_entry_limit_counts_no_build_output_and_no_git_folder_and_keeps_the_entry() {
    // a limit of 10 and an entry holding a `.git` folder with 30 files and a `node_modules` folder with 30: neither
    // is entered, so the walk stays far under the limit
    let t = Tmp::new();
    let e = t.0.join("entry");
    fs::create_dir_all(e.join(".git")).unwrap();
    fs::create_dir_all(e.join("node_modules/pkg")).unwrap();
    for i in 0..30 {
        file(&e, &format!(".git/f{i:02}"), b"g\n");
        file(&e, &format!("node_modules/pkg/f{i:02}"), b"j\n");
    }
    file(&e, "a.txt", b"a\n");
    let home = fs::symlink_metadata(&e).unwrap().dev();
    let w = keep_walk(&e, home, &[], 24, 10);
    assert_eq!(w.reason, None, "nothing keeps the entry: {w:?}");
    assert_eq!(keep_walk(&e, home.wrapping_add(1), &[], 24, 10).reason, Some("other-device"), "a folder inside on another device");
    // a limit of 10 and 11 plain files, then a folder `zz` whose `.git` file links a repo outside: the limit is
    // reached before anything else can be read, and the entry is kept `unreadable`
    let e2 = t.0.join("entry2");
    fs::create_dir_all(&e2).unwrap();
    for i in 0..11 {
        file(&e2, &format!("f{i:02}"), b"f\n");
    }
    let target = t.0.join("q2-target-unit");
    fs::create_dir_all(target.join(".git")).unwrap();
    gitfile(&e2.join("zz"), &target.join(".git"));
    let home2 = fs::symlink_metadata(&e2).unwrap().dev();
    let w = keep_walk(&e2, home2, &[], 24, 10);
    assert_eq!(w.reason, Some("unreadable"), "the entry limit keeps the entry: {w:?}");
    assert!(w.linking.is_empty(), "nothing was linked before the limit");
    // the control: the same entry with room enough is kept `linked-worktree`
    let w = keep_walk(&e2, home2, &[], 24, 500_000);
    assert_eq!(w.reason, Some("linked-worktree"), "{w:?}");
    assert_eq!(w.linking, vec![b"zz".to_vec()]);
}

#[test]
fn sq_deep_build_deep_build_output_and_a_deep_git_folder_do_not_keep_an_old_entry() {
    let f = qfix(&[]);
    let e = entry(&f.q, OLD);
    // a `node_modules` tree 30 folders deep, and a folder chain 30 deep inside a repo's `.git`
    let mut p = e.join("node_modules");
    for i in 0..30 {
        p = p.join(format!("n{i:02}"));
    }
    fs::create_dir_all(&p).unwrap();
    file(&p, "index.js", b"deep\n");
    let mut gdir = e.join("repo/.git");
    for i in 0..30 {
        gdir = gdir.join(format!("g{i:02}"));
    }
    fs::create_dir_all(&gdir).unwrap();
    file(&gdir, "f", b"deep\n");
    let o = f.apply();
    assert_eq!(code(&o), 0, "{}", err(&o));
    qitem(&o, "entry", OLD, "deleted");
    total(&o, "apply", 1, 0, 0);
    assert!(!e.exists(), "the entry is deleted, not kept unreadable");
}

// ---- build output

/// The layout of `sq-build-cap`: the top-level folders `A` (two `node_modules` folders) and `B` (one), and one old
/// plain session entry.
fn cap_layout(f: &QFix) {
    let top_a = f.q.join("A");
    fs::create_dir_all(&top_a).unwrap();
    nm(&top_a, "x/node_modules");
    nm(&top_a, "node_modules");
    let top_b = f.q.join("B");
    fs::create_dir_all(&top_b).unwrap();
    nm(&top_b, "node_modules");
    entry(&f.q, OLD);
}

/// The layout of the entries-visited arm: the top-level folder `B` with four plain files.
fn four_files(f: &QFix) {
    let top = f.q.join("B");
    fs::create_dir_all(&top).unwrap();
    for i in 0..4 {
        file(&top, &format!("f{i}"), b"f\n");
    }
}

#[test]
fn sq_build_cap_over_the_matches_cap_of_one_top_level_entry_keeps_its_build_output_and_the_run_goes_on() {
    // in-process: no knob reaches the binary. A dry run, so no delete is reached. Each run gets its own fixture
    // (`inproc` says why).
    let f = qfix(&[]);
    cap_layout(&f);
    let r = f.inproc(false, QuarantineLimits { build_matches: 1, ..QUARANTINE_LIMITS }, &|_| {});
    assert_eq!(r.code, 0, "{:?}", r.stderr.as_deref());
    assert!(r.stderr.is_none(), "{:?}", r.stderr);
    let want = [
        "item quarantine build-output A bytes=0 keep over-cap",
        "item quarantine node_modules B/node_modules bytes=<n> would-delete",
        "item quarantine entry old-orch-chats-20200101 bytes=<n> would-delete",
        "total mode=dry-run delete=2 kept=1 failed=0 bytes=<n> free_bytes=<n>",
    ];
    assert!(shaped_lines(&r.lines, &want), "the full ordered output: {:?}", r.lines);
    assert!(f.q.join("A/node_modules").is_dir() && f.q.join("B/node_modules").is_dir() && f.q.join(OLD).is_dir(), "a dry run deletes nothing");
    // the twin: the same layout with room for two matches, on its own fixture; nothing is over the cap
    let twin = qfix(&[]);
    cap_layout(&twin);
    let r = twin.inproc(false, QUARANTINE_LIMITS, &|_| {});
    assert_eq!(r.code, 0, "{:?}", r.stderr.as_deref());
    qitem_in(&r.lines, "node_modules", "A/node_modules", "would-delete");
    qitem_in(&r.lines, "node_modules", "A/x/node_modules", "would-delete");
    qitem_in(&r.lines, "node_modules", "B/node_modules", "would-delete");
    qno_item_in(&r.lines, "A");
    total_in(&r.lines, "dry-run", 4, 0, 0);
    // the entries-visited cap, the same way: four plain files under a limit of three
    let f2 = qfix(&[]);
    four_files(&f2);
    let r = f2.inproc(false, QuarantineLimits { build_visited: 3, ..QUARANTINE_LIMITS }, &|_| {});
    assert_eq!(r.code, 0, "{:?}", r.stderr.as_deref());
    assert!(shaped_lines(&r.lines, &["item quarantine build-output B bytes=0 keep over-cap", "total mode=dry-run delete=0 kept=1 failed=0 bytes=0 free_bytes=<n>"]), "{:?}", r.lines);
    // and under a limit of four, on its own fixture: no item line, the bare total
    let f3 = qfix(&[]);
    four_files(&f3);
    let r = f3.inproc(false, QuarantineLimits { build_visited: 4, ..QUARANTINE_LIMITS }, &|_| {});
    assert_eq!(r.code, 0, "{:?}", r.stderr.as_deref());
    total_in(&r.lines, "dry-run", 0, 0, 0);
}

#[test]
fn sq_order_lines_come_in_byte_order_of_the_top_level_names_then_of_the_rel_path() {
    let f = qfix(&[]);
    // made in the order b, a, C (the case-insensitive default file system tells `C` from `a` and `b`)
    for n in ["b", "a", "C"] {
        nm(&f.q, &format!("{n}/node_modules"));
    }
    // inside `a`, made in the order y, x, W: `W` (0x57) sorts before `n` (0x6e), `x` and `y`
    for n in ["y", "x", "W"] {
        nm(&f.q, &format!("a/{n}/node_modules"));
    }
    let o = f.dry();
    assert_eq!(code(&o), 0, "{}", err(&o));
    let ls = lines(&o);
    let want = ["C/node_modules", "a/W/node_modules", "a/node_modules", "a/x/node_modules", "a/y/node_modules", "b/node_modules"];
    assert_eq!(ls.len(), want.len() + 1, "{ls:?}");
    for (l, w) in ls.iter().zip(want) {
        assert!(l.starts_with(&format!("item quarantine node_modules {w} bytes=")) && l.ends_with(" would-delete"), "wanted {w}: {ls:?}");
    }
    total(&o, "dry-run", 6, 0, 0);
}

#[test]
fn sq_live_a_live_ticket_name_at_any_depth_the_walk_reaches_keeps_the_entry() {
    let f = qfix(&[]);
    fs::write(f.lanes.join("lane-1"), lane_rec("tk-live")).unwrap();
    // one name at depth 2, one at depth 6 spelled in upper case and naming a file
    let e1 = entry(&f.q, "old-orch-chats-c0000001-20200101");
    file(&e1, "s/tk-live.notes", b"n\n");
    let e2 = entry(&f.q, "old-orch-chats-c0000002-20200101");
    file(&e2, "d1/d2/d3/d4/d5/TK-LIVE.notes", b"n\n");
    let plain = entry(&f.q, OLD);
    // the dry run has no re-check before a delete: the first verdict alone keeps both
    let o = f.dry();
    assert_eq!(code(&o), 0, "{}", err(&o));
    qitem(&o, "entry", "old-orch-chats-c0000001-20200101", "keep live-lane");
    qitem(&o, "entry", "old-orch-chats-c0000002-20200101", "keep live-lane");
    qitem(&o, "entry", OLD, "would-delete");
    total(&o, "dry-run", 1, 2, 0);
    let o = f.apply();
    assert_eq!(code(&o), 0, "{}", err(&o));
    qitem(&o, "entry", "old-orch-chats-c0000001-20200101", "keep live-lane");
    qitem(&o, "entry", "old-orch-chats-c0000002-20200101", "keep live-lane");
    qitem(&o, "entry", OLD, "deleted");
    total(&o, "apply", 1, 2, 0);
    assert!(e1.is_dir() && e2.is_dir() && !plain.exists(), "both entries the ticket names stay");
}

/// The seam arms run in-process and assert only what the in-process run can reach: exit 0 or 3, the keep line, and
/// the entry on disk (libtest runs each test on a spawned thread, so the single-thread guard before a delete
/// refuses an in-process delete on macOS; each positive delete is proven by a binary arm).
#[test]
fn sq_claim_midrun_a_lane_claimed_between_the_verdict_and_the_delete_keeps_the_entry() {
    let f = qfix(&[]);
    let e = entry(&f.q, OLD);
    file(&e, "x/tk-mid.notes", b"n\n");
    let lanes = f.lanes.clone();
    let v = strs(&["--config", &s(&f.config), "--lanes-dir", &s(&f.lanes), "--lanes-config", &s(&f.lanes_config), "--quarantine", "--ts-ms", &(now_ms() + 3_600_000).to_string(), "--apply", "--record", &s(&f.rec)]);
    let r = clean_with_step_before_each_delete(&parse_clean(&v).unwrap(), LIMITS, &|_| {
        fs::write(lanes.join("lane-1"), lane_rec("tk-mid")).unwrap();
    });
    assert_eq!(r.code, 0, "the run is not stopped: {:?}", r.stderr.as_deref());
    assert!(r.stderr.is_none(), "{:?}", r.stderr);
    qitem_in(&r.lines, "entry", OLD, "keep live-lane");
    total_in(&r.lines, "apply", 0, 1, 0);
    assert_eq!(r.lines.len(), 2, "{:?}", r.lines);
    assert!(e.is_dir(), "the entry is still on disk");
}

/// The layout of `sq-other-device`: one old plain entry holding a subfolder, and a top-level `node_modules` (no
/// session shape, a match at depth 1).
fn other_device_layout(f: &QFix) {
    let e = entry(&f.q, OLD);
    fs::create_dir_all(e.join("s")).unwrap();
    nm(&f.q, "node_modules");
}

#[test]
fn sq_other_device_every_folder_read_as_another_device_is_kept_other_device() {
    // in-process, with the test-only `home_dev` one past the device of the quarantine dir: no knob reaches the
    // binary, and a second file system is not at hand. A dry run. Each run gets its own fixture (`inproc` says why).
    let f = qfix(&[]);
    other_device_layout(&f);
    let home = fs::symlink_metadata(&f.q).unwrap().dev() + 1;
    let r = f.inproc(false, QuarantineLimits { home_dev: Some(home), ..QUARANTINE_LIMITS }, &|_| {});
    assert_eq!(r.code, 0, "{:?}", r.stderr.as_deref());
    assert!(r.stderr.is_none(), "{:?}", r.stderr);
    // the full ordered output: top-level names in byte order, so `node_modules` (`n`) comes before the entry (`o`)
    let want = [
        "item quarantine node_modules node_modules bytes=0 keep other-device",
        "item quarantine entry old-orch-chats-20200101 bytes=0 keep other-device",
        "total mode=dry-run delete=0 kept=2 failed=0 bytes=0 free_bytes=<n>",
    ];
    assert!(shaped_lines(&r.lines, &want), "the full ordered output: {:?}", r.lines);
    assert!(f.q.join(OLD).join("s").is_dir() && f.q.join("node_modules").is_dir());
    // the twin: the same layout with the real device as the home device, on its own fixture; both go
    let twin = qfix(&[]);
    other_device_layout(&twin);
    let r = twin.inproc(false, QUARANTINE_LIMITS, &|_| {});
    assert_eq!(r.code, 0, "{:?}", r.stderr.as_deref());
    qitem_in(&r.lines, "entry", OLD, "would-delete");
    qitem_in(&r.lines, "node_modules", "node_modules", "would-delete");
    total_in(&r.lines, "dry-run", 2, 0, 0);
}

// ---- refusals, the call, the combined run

#[test]
fn sq_refuse_the_quarantine_dir_the_two_keys_and_the_usage_refusals_are_exit_2_one_line() {
    let f = qfix(&[]);
    let e = entry(&f.q, OLD);
    let ts = now_ms() + 3_600_000;
    // (label, the config file, the extra arguments, the stderr line after `scratch: `); every case is a DRY run
    let mut cases: Vec<(&str, PathBuf, Vec<&str>, String)> = Vec::new();
    let four = [
        format!("  jobs_root: {}\n", s(&f.jobs)),
        "  busy_minutes: 15\n".to_string(),
        format!("  quarantine_dir: {}\n", s(&f.q)),
        "  quarantine_age_days: 3\n".to_string(),
    ];
    let pick = |name: &str, keep: &[usize]| -> PathBuf { keyed(&f, name, &keep.iter().map(|i| four[*i].clone()).collect::<Vec<_>>()) };
    // the two keys
    let no_q = pick("no-q", &[0, 1, 3]);
    cases.push(("the quarantine dir key is missing", no_q, vec![], "cleanup.quarantine_dir is missing from the config".to_string()));
    let no_age = pick("no-age", &[0, 1, 2]);
    cases.push(("the age key is missing", no_age, vec![], "cleanup.quarantine_age_days is missing from the config".to_string()));
    // the folder
    let missing = f.t.0.join("q-nope");
    let gone = keyed(&f, "gone", &[four[0].clone(), four[1].clone(), format!("  quarantine_dir: {}\n", s(&missing)), four[3].clone()]);
    cases.push(("the quarantine dir is not there", gone, vec![], "quarantine dir cannot be resolved".to_string()));
    // the filesystem root reaches the verb through a link (the config loader refuses a value that ends in `/`)
    let slash = f.t.0.join("slash");
    std::os::unix::fs::symlink("/", &slash).unwrap();
    let rooted = keyed(&f, "rooted", &[four[0].clone(), four[1].clone(), format!("  quarantine_dir: {}\n", s(&slash)), four[3].clone()]);
    cases.push(("the quarantine dir is the filesystem root", rooted, vec![], "quarantine dir may not be the filesystem root".to_string()));
    // inside a git work tree
    let wt = f.t.0.join("wt");
    fs::create_dir_all(&wt).unwrap();
    git_init(&wt);
    commit(&wt, "wt");
    let in_wt = wt.join("q");
    fs::create_dir_all(&in_wt).unwrap();
    let treed = keyed(&f, "treed", &[four[0].clone(), four[1].clone(), format!("  quarantine_dir: {}\n", s(&in_wt)), four[3].clone()]);
    cases.push(("the quarantine dir is inside a git work tree", treed, vec![], "quarantine dir is inside a git work tree".to_string()));
    // the three nesting arms: the jobs root inside the quarantine dir, the quarantine dir inside the jobs root,
    // and the two equal
    let big_q = f.t.0.join("q-big");
    let inner_jobs = big_q.join("jobs");
    fs::create_dir_all(&inner_jobs).unwrap();
    let j_in_q = keyed(&f, "j-in-q", &[format!("  jobs_root: {}\n", s(&inner_jobs)), four[1].clone(), format!("  quarantine_dir: {}\n", s(&big_q)), four[3].clone()]);
    cases.push(("the jobs root lies inside the quarantine dir", j_in_q, vec![], "jobs root and quarantine dir nest".to_string()));
    let q_in_jobs = f.jobs.join("q-inner");
    fs::create_dir_all(&q_in_jobs).unwrap();
    let nested = keyed(&f, "nested", &[four[0].clone(), four[1].clone(), format!("  quarantine_dir: {}\n", s(&q_in_jobs)), four[3].clone()]);
    cases.push(("the quarantine dir lies inside the jobs root", nested, vec![], "jobs root and quarantine dir nest".to_string()));
    let same = keyed(&f, "same", &[four[0].clone(), four[1].clone(), format!("  quarantine_dir: {}\n", s(&f.jobs)), four[3].clone()]);
    cases.push(("the two are the same folder", same, vec![], "jobs root and quarantine dir nest".to_string()));
    for (label, cfg, extra, want) in &cases {
        let o = f.cmd_at(cfg, ts, extra).output().unwrap();
        assert_eq!(code(&o), 2, "{label}: stdout {:?} stderr {:?}", out(&o), err(&o));
        assert!(out(&o).is_empty(), "{label}: a refusal prints nothing on stdout");
        assert_eq!(err(&o), format!("scratch: {want}\n"), "{label}: the refusal is one stderr line");
        private(&o, &f.t);
    }
    // the usage: neither --job-tmp nor --quarantine, and --only without --job-tmp
    let (cfg, lanes, lcfg) = (s(&f.config), s(&f.lanes), s(&f.lanes_config));
    let t = ts.to_string();
    for (label, cmd) in [
        ("neither --job-tmp nor --quarantine", strs(&["scratch", "clean", "--config", &cfg, "--lanes-dir", &lanes, "--lanes-config", &lcfg, "--ts-ms", &t])),
        ("--only without --job-tmp", strs(&["scratch", "clean", "--config", &cfg, "--lanes-dir", &lanes, "--lanes-config", &lcfg, "--only", "a", "--ts-ms", &t])),
    ] {
        let o = harness(&cmd);
        assert_eq!(code(&o), 2, "{label}: stdout {:?} stderr {:?}", out(&o), err(&o));
        assert!(out(&o).is_empty(), "{label}: a refusal prints nothing on stdout");
        assert_eq!(err(&o), "scratch: --job-tmp is required\n", "{label}");
    }
    assert!(e.is_dir(), "nothing was deleted by a refused run");
    // `harness scratch` alone prints a usage text holding both forms of the call (so does `harness` alone)
    let job_form = "scratch clean --config <file> --lanes-dir <abs> --lanes-config <file> --job-tmp <abs> [--only <name> ...] [--quarantine] [--apply --record <abs file>] [--ts-ms <n>]";
    let q_form = "scratch clean --config <file> --lanes-dir <abs> --lanes-config <file> --quarantine [--apply --record <abs file>] [--ts-ms <n>]";
    for args in [vec![], vec!["scratch"], vec!["scratch", "nope"]] {
        let o = harness(&strs(&args));
        assert_eq!(code(&o), 2, "{args:?}");
        assert!(out(&o).is_empty());
        let e = err(&o);
        assert!(e.contains(job_form) && e.contains(q_form), "{args:?}: {e}");
        assert!(e.find(job_form) < e.find(q_form), "{args:?}: the job tmp form comes first: {e}");
    }
    let o = harness(&strs(&["scratch"]));
    assert!(err(&o).contains("| harness scratch clean --config <file> --lanes-dir <abs> --lanes-config <file> --quarantine [--apply --record <abs file>] [--ts-ms <n>]"), "{}", err(&o));
    // a quarantine-only run with busy_minutes absent is not refused
    let no_busy = pick("no-busy", &[0, 2, 3]);
    let o = f.cmd_at(&no_busy, ts, &[]).output().unwrap();
    assert_eq!(code(&o), 0, "stdout {:?} stderr {:?}", out(&o), err(&o));
    qitem(&o, "entry", OLD, "would-delete");
    total(&o, "dry-run", 1, 0, 0);
    // and the same file with --job-tmp is refused, as in part 1
    let mut c = Command::new(BIN);
    c.args(["scratch", "clean", "--config", &s(&no_busy), "--lanes-dir", &lanes, "--lanes-config", &lcfg, "--job-tmp", &s(&f.job_tmp), "--quarantine", "--ts-ms", &t]);
    refused(&c.output().unwrap(), "cleanup.busy_minutes is missing from the config");
    assert!(e.is_dir());
}

#[test]
fn sq_combined_one_run_prints_the_clone_lines_then_the_quarantine_lines_and_one_total() {
    let f = qfix(&[]);
    let bare = f.seed();
    // a clean pushed clone in the job tmp: the clone comes from the bare repo through its remote-tracking ref, and
    // its remote is then set to an https URL, so no network is used
    let clone = f.job_tmp.join("a");
    g(&f.job_tmp, &["clone", "-q", "--no-hardlinks", &s(&bare), "a"]);
    g(&clone, &["remote", "set-url", "origin", "https://example.invalid/r.git"]);
    let old = entry(&f.q, OLD);
    nm(&old, "node_modules");
    let mut c = f.both(now_ms() + 3_600_000);
    c.args(["--apply", "--record", &s(&f.rec)]);
    let o = c.output().unwrap();
    assert_eq!(code(&o), 0, "{}", err(&o));
    let ls = lines(&o);
    assert_eq!(ls.len(), 3, "one clone line, one quarantine line, one total: {ls:?}");
    assert!(ls[0].starts_with("item scratch clone a bytes=") && ls[0].ends_with(" deleted"), "{ls:?}");
    assert!(ls[1].starts_with(&format!("item quarantine entry {OLD} bytes=")) && ls[1].ends_with(" deleted"), "{ls:?}");
    assert!(ls[2].starts_with("total mode=apply delete=2 kept=0 failed=0 bytes="), "{ls:?}");
    // the free space is that of the job tmp: a number, not the zero of a folder that cannot be read
    let free: u64 = ls[2].split(" free_bytes=").nth(1).unwrap().parse().unwrap();
    assert!(free > 0, "{ls:?}");
    assert!(!clone.exists() && !old.exists(), "both parts deleted");
    // the record holds the printed lines, byte for byte
    assert_eq!(fs::read_to_string(&f.rec).unwrap(), out(&o));
    // a part 1 config whose quarantine dir lies inside a git work tree runs WITHOUT --quarantine as before
    let wt = f.t.0.join("wt");
    fs::create_dir_all(wt.join("q")).unwrap();
    git_init(&wt);
    commit(&wt, "wt");
    let cfg = f.t.0.join("part1.yaml");
    fs::write(&cfg, format!("{CLEAN_CONFIG}\ncleanup:\n  jobs_root: {}\n  busy_minutes: 15\n  quarantine_dir: {}\n  quarantine_age_days: 3\n", s(&f.jobs), s(&wt.join("q")))).unwrap();
    let mut c = Command::new(BIN);
    c.args(["scratch", "clean", "--config", &s(&cfg), "--lanes-dir", &s(&f.lanes), "--lanes-config", &s(&f.lanes_config), "--job-tmp", &s(&f.job_tmp), "--ts-ms", &(now_ms() + 3_600_000).to_string()]);
    let o = c.output().unwrap();
    assert_eq!(code(&o), 0, "a job-tmp-only run does not judge the quarantine dir: {}", err(&o));
    total(&o, "dry-run", 0, 0, 0);
    // the same config WITH --quarantine is refused
    let mut c = Command::new(BIN);
    c.args(["scratch", "clean", "--config", &s(&cfg), "--lanes-dir", &s(&f.lanes), "--lanes-config", &s(&f.lanes_config), "--job-tmp", &s(&f.job_tmp), "--quarantine", "--ts-ms", &(now_ms() + 3_600_000).to_string()]);
    refused(&c.output().unwrap(), "quarantine dir is inside a git work tree");
}

#[test]
fn sq_build_tagged_target_and_node_modules_go_an_untagged_target_stays_and_a_deleted_entry_counts_once() {
    let f = qfix(&[]);
    let tagged_dir = tagged(&f.q, "a/target");
    file(&tagged_dir, "debug/x.o", b"o\n");
    let nested = nm(&f.q, "b/x/node_modules");
    let untagged = f.q.join("untagged/target");
    fs::create_dir_all(untagged.join("debug")).unwrap();
    file(&untagged, "debug/x.o", b"kept\n");
    // inside an entry selected for delete: counted once, with the entry
    let old = entry(&f.q, OLD);
    nm(&old, "node_modules");
    let o = f.apply();
    assert_eq!(code(&o), 0, "{}", err(&o));
    qitem(&o, "target", "a/target", "deleted");
    qitem(&o, "node_modules", "b/x/node_modules", "deleted");
    qitem(&o, "entry", OLD, "deleted");
    qno_item(&o, "untagged");
    qno_item(&o, format!("{OLD}/node_modules").as_str());
    assert_eq!(lines(&o).len(), 4, "{:?}", lines(&o));
    total(&o, "apply", 3, 0, 0);
    assert!(!tagged_dir.exists() && !nested.exists() && !old.exists());
    assert!(untagged.join("debug/x.o").is_file(), "an untagged `target` is not build output");
}

#[test]
fn sq_symlink_no_link_is_followed_and_a_link_is_removed_as_the_link_only() {
    let f = qfix(&[]);
    // an old link with a shape name, to a folder outside the quarantine dir
    let outside_dir = f.out.join("q2-target-outside");
    fs::create_dir_all(outside_dir.join("sub")).unwrap();
    file(&outside_dir, "sub/f.txt", b"behind the link\n");
    let old_link = f.q.join(OLD);
    std::os::unix::fs::symlink(&outside_dir, &old_link).unwrap();
    // a young link with a shape name
    let young = format!("old-orch-chats-{}", ymd(now_ms() + 3_600_000));
    let young_link = f.q.join(&young);
    std::os::unix::fs::symlink(&outside_dir, &young_link).unwrap();
    // links named node_modules and target, at the top level and inside a walked folder
    fs::create_dir_all(f.q.join("w")).unwrap();
    let nm_link = f.q.join("node_modules");
    let t_link = f.q.join("target");
    let inner = f.q.join("w/node_modules");
    for l in [&nm_link, &t_link, &inner] {
        std::os::unix::fs::symlink(&outside_dir, l).unwrap();
    }
    let before = snap(&outside_dir);
    let o = f.apply();
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(lines(&o).len(), 3, "two entry lines and the total: {:?}", lines(&o));
    assert_eq!(lines(&o)[0], format!("item quarantine entry {OLD} bytes=0 deleted"));
    assert_eq!(lines(&o)[1], format!("item quarantine entry {young} bytes=0 keep young"));
    total(&o, "apply", 1, 1, 0);
    assert!(!old_link.exists() && !old_link.symlink_metadata().is_ok(), "the old link is gone");
    assert!(fs::symlink_metadata(&young_link).unwrap().file_type().is_symlink(), "the young link is still a link");
    for l in [&nm_link, &t_link, &inner] {
        assert!(fs::symlink_metadata(l).unwrap().file_type().is_symlink(), "a link named node_modules or target is kept: {}", l.display());
    }
    assert_eq!(snap(&outside_dir), before, "the folder behind the links is byte-equal");
}

#[test]
fn sq_dry_a_dry_run_leaves_the_quarantine_dir_unchanged() {
    let f = qfix(&[]);
    entry(&f.q, "orch-0abcdef0-tmp-20200101");
    nm(&f.q, "orch-0abcdef0-tmp-20200101/node_modules");
    let b = entry(&f.q, OLD);
    tagged(&b, "target");
    entry(&f.q, "session-1234abcd-jobdir-20200101");
    let young = format!("old-orch-chats-{}", ymd(now_ms() + 3_600_000));
    entry(&f.q, &young);
    nm(&f.q, &format!("{young}/node_modules"));
    let plain = f.q.join("plain");
    fs::create_dir_all(&plain).unwrap();
    file(&plain, "f.txt", b"not an entry\n");
    file(&f.q, "loose.txt", b"loose\n");
    let before = snap(&f.q);
    let o = f.dry();
    assert_eq!(code(&o), 0, "{}", err(&o));
    let ls = lines(&o);
    // byte order of the top-level names: `old-…` (the 2020 date before the run's own date), `orch-…`, `session-…`
    assert_eq!(ls.len(), 6, "{ls:?}");
    assert!(ls[0].starts_with(&format!("item quarantine entry {OLD} bytes=")) && ls[0].ends_with(" would-delete"), "{ls:?}");
    assert_eq!(ls[1], format!("item quarantine entry {young} bytes=0 keep young"), "{ls:?}");
    assert!(ls[2].starts_with(&format!("item quarantine node_modules {young}/node_modules bytes=")) && ls[2].ends_with(" would-delete"), "{ls:?}");
    assert!(ls[3].starts_with("item quarantine entry orch-0abcdef0-tmp-20200101 bytes=") && ls[3].ends_with(" would-delete"), "{ls:?}");
    assert!(ls[4].starts_with("item quarantine entry session-1234abcd-jobdir-20200101 bytes=") && ls[4].ends_with(" would-delete"), "{ls:?}");
    total(&o, "dry-run", 4, 1, 0);
    assert_eq!(snap(&f.q), before, "the quarantine dir is the same before and after (path, kind, size, mtime, link target)");
    assert!(!f.rec.exists(), "a dry run writes no record");
}

#[test]
fn sq_privacy_no_output_line_holds_a_temp_root_or_a_scratch_path() {
    let f = qfix(&[]);
    let old = entry(&f.q, OLD);
    let target = outside(&f, "q2-target-privacy");
    fs::create_dir_all(target.join(".git")).unwrap();
    gitfile(&old.join("w"), &target.join(".git"));
    tagged(&old, "target");
    let spaced = f.q.join("a b");
    fs::create_dir_all(&spaced).unwrap();
    nm(&spaced, "node_modules");
    file(&f.q, "@shelf/x/node_modules/f.js", b"j\n");
    fs::write(f.lanes.join("lane-1"), lane_rec("tk-private")).unwrap();
    entry(&f.q, &format!("old-orch-chats-{}", ymd(now_ms() + 3_600_000)));
    let dry = f.dry();
    let applied = f.apply();
    for o in [&dry, &applied] {
        assert_eq!(code(o), 0, "{}", err(o));
        assert!(lines(o).len() >= 3);
        private(o, &f.t);
    }
    // a name that is not printable ASCII is printed in hex
    assert!(out(&dry).contains("hex:6120622f6e6f64655f6d6f64756c6573"), "hex:<the bytes of `a b/node_modules`>");
    assert!(!out(&dry).contains("a b") && !out(&applied).contains("a b"), "a name with a space is not printed as text");
    // the refusals carry no path either
    let bad = keyed(&f, "nested", &[format!("  jobs_root: {}\n", s(&f.jobs)), "  busy_minutes: 15\n".to_string(), format!("  quarantine_dir: {}\n", s(&f.jobs.join("q"))), "  quarantine_age_days: 3\n".to_string()]);
    private(&f.cmd_at(&bad, now_ms(), &[]).output().unwrap(), &f.t);
    private(&f.cmd_at(&f.config, now_ms(), &["--only", "x"]).output().unwrap(), &f.t);
    // the helper, both ways. On this machine: a child that prints a path of the scratch folders is caught, and the
    // program's own fixed words are not a leak on a runner whose temp folder is `/tmp`.
    let printing = Command::new("/bin/echo").arg(&f.q).output().unwrap();
    assert!(leaks_scratch(&printing, f.t.name(), &temp_opens()), "the helper sees a printed scratch path");
    let says = |text: &str| Command::new("/bin/echo").arg(text).output().unwrap();
    let runner = ["/tmp/".to_string()];
    assert!(leaks_scratch(&says("/tmp/hsq-7-0/q/old-orch-chats-20200101"), "hsq-7-0", &runner), "a printed scratch path is a leak");
    assert!(!leaks_scratch(&says("scratch: quarantine dir is inside a git work tree"), "hsq-7-0", &runner), "the fixed words are no leak");
    assert!(old.is_dir(), "the entry kept `linked-worktree` is still on disk");
}
