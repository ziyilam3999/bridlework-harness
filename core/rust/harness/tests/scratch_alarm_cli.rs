//! Tests for `harness scratch alarm` (docs/scratch.md is the contract). The in-process arms pass a small GB (one
//! block of the file system, 4096 bytes) and the free figure they choose; the command arms use the real GB.
#![cfg(unix)]
use harness::scratch::{alarm, AlarmArgs, Run, GB};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_harness");
const BLOCK: u64 = 4096;
const BASE: &str = "repos:\n\nbudgets:\n  s_wall_seconds: 1\n  s_tokens: 1\n  m_wall_seconds: 1\n  m_tokens: 1\n  l_wall_seconds: 1\n  l_tokens: 1\n\nshadow:\n  p1a_cap: 5\n  p4a_cap: 10\n  d2a_cap: 20\n  p7_cap: 10\n  p1a_token_budget: 1\n  p4a_token_budget: 1\n  d2a_token_budget: 1\n  p7_token_budget: 1\n\nlanes:\n  count: 4\n\nfriction:\n  inbox: /synthetic-inbox.jsonl\n\nfactory:\n  design_tier: T3\n";
static SEQ: AtomicUsize = AtomicUsize::new(0);

/// The scratch of one arm: a temp root with a jobs root and a config file naming it (both alarm keys set to 1).
struct Arm {
    dir: PathBuf,
    jobs: PathBuf,
    cfg: PathBuf,
}

impl Drop for Arm {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn arm() -> Arm {
    let raw = std::env::temp_dir().join(format!("hsa-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::SeqCst)));
    let _ = fs::remove_dir_all(&raw);
    fs::create_dir_all(raw.join("jobs")).unwrap();
    let dir = raw.canonicalize().unwrap();
    let jobs = dir.join("jobs");
    let cfg = write_cfg(&dir, "harness.yaml", Some(&jobs), &[("alarm_free_gb", 1), ("alarm_job_tmp_gb", 1)]);
    Arm { dir, jobs, cfg }
}

/// A config that loads, with a `cleanup` section of the given keys.
fn write_cfg(dir: &Path, name: &str, root: Option<&Path>, keys: &[(&str, u64)]) -> PathBuf {
    let mut text = format!("{BASE}\ncleanup:\n");
    if let Some(r) = root {
        text.push_str(&format!("  jobs_root: {}\n", r.display()));
    }
    for (k, v) in keys {
        text.push_str(&format!("  {k}: {v}\n"));
    }
    let p = dir.join(name);
    fs::write(&p, text).unwrap();
    p
}

/// The in-process call: one GB is one block, the free figure is `free` (`None`: it cannot be read).
fn call(cfg: &Path, free: Option<u64>) -> Run {
    alarm(&AlarmArgs { config: cfg.to_path_buf() }, BLOCK, &|_| free)
}

/// The run is exactly these lines, this code and this stderr.
fn is(r: &Run, lines: &[&str], code: i32, stderr: &str) {
    let want: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    assert_eq!((r.lines.clone(), r.code, r.stderr.clone()), (want, code, (!stderr.is_empty()).then(|| stderr.to_string())), "{r:?}");
}

/// The run was refused: no line, exit 2, one stderr line after the `scratch: ` prefix.
fn refused_run(r: &Run) {
    assert_eq!((r.lines.is_empty(), r.code, r.stderr.as_deref().is_some_and(|e| e.starts_with("scratch: ") && !e.contains('\n'))), (true, 2, true), "{r:?}");
}

/// A job `<name>` whose tmp holds one file of `len` bytes; the tmp is returned.
fn job(jobs: &Path, name: &str, len: u64) -> PathBuf {
    let tmp = jobs.join(name).join("tmp");
    fs::create_dir_all(&tmp).unwrap();
    file(&tmp.join("f"), len);
    tmp
}

fn file(p: &Path, len: u64) {
    fs::write(p, vec![0; len as usize]).unwrap();
}

/// The modes of folders an arm made 000 or 444, restored last first on drop so the temp root can be removed.
struct Modes(Vec<(PathBuf, u32)>);

impl Drop for Modes {
    fn drop(&mut self) {
        for (p, m) in self.0.iter().rev() {
            let _ = fs::set_permissions(p, fs::Permissions::from_mode(*m));
        }
    }
}

fn mode(g: &mut Modes, p: &Path, m: u32) {
    g.0.push((p.to_path_buf(), fs::metadata(p).unwrap().permissions().mode()));
    fs::set_permissions(p, fs::Permissions::from_mode(m)).unwrap();
}

fn s(p: &Path) -> String {
    p.to_str().unwrap().to_string()
}

/// `harness scratch alarm <args>`: the code, stdout and stderr.
fn cmd(args: &[&str]) -> (i32, String, String) {
    let o = Command::new(BIN).arg("scratch").arg("alarm").args(args).output().unwrap();
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).to_string(), String::from_utf8_lossy(&o.stderr).to_string())
}

/// A command refused: exit 2, nothing on stdout, one stderr line that starts with `scratch: ` and `why`.
fn refused(args: &[&str], why: &str) {
    let (code, out, err) = cmd(args);
    assert_eq!((code, out.is_empty(), err.starts_with(&format!("scratch: {why}")), err.matches('\n').count()), (2, true, true, 1), "args {args:?}: stdout {out:?} stderr {err:?}");
}

/// A job tmp at the limit prints nothing; one more file of one byte (a block on disk) prints its line.
#[test]
fn sa_limit() {
    let a = arm();
    let tmp = job(&a.jobs, "a", BLOCK);
    is(&call(&a.cfg, Some(BLOCK)), &[], 0, "");
    file(&tmp.join("g"), 1);
    is(&call(&a.cfg, Some(BLOCK)), &["alarm job-tmp job=a alarm_job_tmp_gb=1"], 1, "");
    assert_eq!(GB, 1_000_000_000, "one GB is 10^9 bytes");
}

/// Free disk at the limit prints nothing; one byte under prints the line, the free GB rounded down; a figure that
/// cannot be read is a refusal, though a job is over the limit.
#[test]
fn sa_free() {
    let a = arm();
    let cfg = write_cfg(&a.dir, "four.yaml", Some(&a.jobs), &[("alarm_free_gb", 4), ("alarm_job_tmp_gb", 1)]);
    is(&call(&cfg, Some(4 * BLOCK)), &[], 0, "");
    is(&call(&cfg, Some(4 * BLOCK - 1)), &["alarm low-disk free_gb=3 alarm_free_gb=4"], 1, "");
    // the low-disk line comes before the job lines
    job(&a.jobs, "a", BLOCK + 1);
    is(&call(&cfg, Some(0)), &["alarm low-disk free_gb=0 alarm_free_gb=4", "alarm job-tmp job=a alarm_job_tmp_gb=1"], 1, "");
    refused_run(&call(&a.cfg, None));
}

/// Six jobs made in another order print in the byte order of their names; a name that is not printable ASCII is hex.
#[test]
fn sa_order() {
    let a = arm();
    for n in ["é", "f", "b", "e", "z", "a"] { job(&a.jobs, n, BLOCK + 1); }
    is(&call(&a.cfg, Some(u64::MAX)), &["alarm job-tmp job=a alarm_job_tmp_gb=1", "alarm job-tmp job=b alarm_job_tmp_gb=1", "alarm job-tmp job=e alarm_job_tmp_gb=1", "alarm job-tmp job=f alarm_job_tmp_gb=1", "alarm job-tmp job=z alarm_job_tmp_gb=1", "alarm job-tmp job=hex:c3a9 alarm_job_tmp_gb=1"], 1, "");
}

/// A linked job, a linked tmp and a link inside a tmp are not followed; a second name of one file counts once.
#[test]
fn sa_links() {
    let a = arm();
    let out = a.dir.join("out");
    fs::create_dir_all(out.join("tmp")).unwrap();
    file(&out.join("tmp/f"), 2 * BLOCK);
    // the second name would put this tmp over the limit if the file counted twice
    let twice = job(&a.jobs, "d", BLOCK);
    fs::hard_link(twice.join("f"), twice.join("g")).unwrap();
    // a job with no tmp (e), a file named tmp (f), and the parent of the linked tmp (b)
    for d in ["b", "e", "f"] { fs::create_dir_all(a.jobs.join(d)).unwrap(); }
    fs::write(a.jobs.join("f/tmp"), b"x").unwrap();
    job(&a.jobs, "h", 2 * BLOCK);
    let link = std::os::unix::fs::symlink;
    link(&out, a.jobs.join("a")).unwrap();
    let target = out.join("tmp");
    link(&target, a.jobs.join("b/tmp")).unwrap();
    link(&target, job(&a.jobs, "c", 0).join("link")).unwrap();
    // only the real job h is over the limit
    is(&call(&a.cfg, Some(u64::MAX)), &["alarm job-tmp job=h alarm_job_tmp_gb=1"], 1, "");
}

/// A job folder and a deep folder of mode 000 cannot be read: the other lines stay and stderr names the first job.
#[test]
fn sa_unreadable() {
    let a = arm();
    job(&a.jobs, "a", BLOCK + 1);
    fs::create_dir_all(a.jobs.join("m/tmp")).unwrap();
    fs::create_dir_all(a.jobs.join("n/tmp/x")).unwrap();
    // over the limit in the part that can be read, then a folder that cannot be
    let p = job(&a.jobs, "p", 2 * BLOCK);
    fs::create_dir_all(p.join("x")).unwrap();
    let mut g = Modes(Vec::new());
    mode(&mut g, &a.jobs.join("m"), 0o000);
    mode(&mut g, &a.jobs.join("n/tmp/x"), 0o000);
    mode(&mut g, &p.join("x"), 0o000);
    // m comes first of the three in name order
    is(&call(&a.cfg, Some(u64::MAX)), &["alarm job-tmp job=a alarm_job_tmp_gb=1", "alarm job-tmp job=p alarm_job_tmp_gb=1"], 2, "scratch: the job tmp of m cannot be read");
    // with m readable, the deep folder of n is the first that cannot be read
    mode(&mut g, &a.jobs.join("m"), 0o755);
    is(&call(&a.cfg, Some(u64::MAX)), &["alarm job-tmp job=a alarm_job_tmp_gb=1", "alarm job-tmp job=p alarm_job_tmp_gb=1"], 2, "scratch: the job tmp of n cannot be read");
    // a jobs root of mode 000 cannot be read: a refusal with no line
    mode(&mut g, &a.jobs, 0o000);
    refused_run(&call(&a.cfg, Some(u64::MAX)));
}

/// A folder of mode 444 is judged by what the file system lets be read: where its entries can be looked up, its files
/// count; where they cannot (the stat of an entry of a 444 folder is refused on macOS), the job is named on stderr.
#[test]
fn sa_mode_444() {
    let a = arm();
    job(&a.jobs, "a", BLOCK + 1);
    let r = job(&a.jobs, "r", BLOCK + 1);
    let mut g = Modes(Vec::new());
    mode(&mut g, &r, 0o444);
    let run = call(&a.cfg, Some(u64::MAX));
    if fs::symlink_metadata(r.join("f")).is_ok() {
        is(&run, &["alarm job-tmp job=a alarm_job_tmp_gb=1", "alarm job-tmp job=r alarm_job_tmp_gb=1"], 1, "");
    } else {
        is(&run, &["alarm job-tmp job=a alarm_job_tmp_gb=1"], 2, "scratch: the job tmp of r cannot be read");
    }
}

/// By the command, with the real GB (needs a disk with 1 to 10000 GB free): the largest limit alarms, 1 GB does not.
#[test]
fn sa_command() {
    let a = arm();
    let big = write_cfg(&a.dir, "big.yaml", Some(&a.jobs), &[("alarm_free_gb", 10_000), ("alarm_job_tmp_gb", 1)]);
    let (code, out, err) = cmd(&["--config", &s(&big)]);
    let free = out.strip_prefix("alarm low-disk free_gb=").and_then(|t| t.split_once(' ')).map_or("", |(n, _)| n);
    assert_eq!((code, err.is_empty(), out.ends_with(" alarm_free_gb=10000\n"), !free.is_empty() && free.bytes().all(|b| b.is_ascii_digit())), (1, true, true, true), "{out:?} {err:?}");
    let (code, out, _) = cmd(&["--config", &s(&a.cfg)]);
    assert_eq!((code, out.is_empty()), (0, true), "no alarm: {out:?}");
}

/// By the command: each bad command line and each bad config is exit 2 with an empty stdout.
#[test]
fn sa_command_refused() {
    let a = arm();
    let keys = [("alarm_free_gb", 1), ("alarm_job_tmp_gb", 1)];
    let cfg = |name: &str, root: Option<&Path>, keys: &[(&str, u64)]| s(&write_cfg(&a.dir, name, root, keys));
    let (gone, not_dir) = (a.dir.join("gone"), a.dir.join("a-file"));
    for (p, t) in [(&not_dir, "x"), (&a.dir.join("empty.yaml"), "")] { fs::write(p, t).unwrap(); }
    let base = s(&a.cfg);
    // each missing key, no jobs root on disk, a file as jobs root, an empty config, a relative path, one with a `..` part
    for (c, why) in [
        (cfg("c1.yaml", Some(&a.jobs), &[keys[1]]), "cleanup.alarm_free_gb is missing"),
        (cfg("c2.yaml", Some(&a.jobs), &[keys[0]]), "cleanup.alarm_job_tmp_gb is missing"),
        (cfg("c3.yaml", None, &keys), "cleanup.jobs_root is missing"),
        (cfg("c4.yaml", Some(&gone), &keys), "jobs root cannot be resolved"),
        (cfg("c5.yaml", Some(&not_dir), &keys), "jobs root is not a directory"),
        (s(&a.dir.join("empty.yaml")), "config unreadable ("),
        (base[1..].to_string(), "--config must be an absolute path"),
        (format!("{}/../harness.yaml", a.dir.display()), "--config must be an absolute path"),
    ] {
        refused(&["--config", &c], why);
    }
    // no argument, another flag, one argument too many
    refused(&[], "--config is required");
    refused(&["--apply"], "unknown option");
    refused(&["--config"], "an option is missing its value");
    refused(&["--config", &base, "--config", &base], "an option was given twice");
    refused(&["--config", &base, "extra"], "unexpected argument");
}
