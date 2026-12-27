//! Tests for `harness scratch alarm` (docs/scratch.md is the contract). The in-process arms pass a small GB (one
//! block of the file system, 4096 bytes) and the free figure they choose; the command arms use the real GB.
#![cfg(unix)]
use harness::{lane::free_bytes, scratch::{alarm, AlarmArgs, Run, GB}};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_harness");
const BLOCK: u64 = 4096;
const BASE: &str = "repos:\n\nbudgets:\n  s_wall_seconds: 1\n  s_tokens: 1\n  m_wall_seconds: 1\n  m_tokens: 1\n  l_wall_seconds: 1\n  l_tokens: 1\n\nshadow:\n  p1a_cap: 5\n  p4a_cap: 10\n  d2a_cap: 20\n  p7_cap: 10\n  p1a_token_budget: 1\n  p4a_token_budget: 1\n  d2a_token_budget: 1\n  p7_token_budget: 1\n\nlanes:\n  count: 4\n\nfriction:\n  inbox: /synthetic-inbox.jsonl\n\nfactory:\n  design_tier: T3\n";
static SEQ: AtomicUsize = AtomicUsize::new(0);

/// The scratch of one arm: a temp root with a jobs root and a config file naming it (both alarm keys set to 1). The
/// modes `mode` sets come back last first when the arm drops, so the temp root can be removed.
struct Arm { dir: PathBuf, jobs: PathBuf, cfg: PathBuf, modes: Vec<(PathBuf, u32)> }

impl Drop for Arm {
    fn drop(&mut self) {
        for (p, m) in self.modes.iter().rev() { let _ = fs::set_permissions(p, fs::Permissions::from_mode(*m)); }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn arm() -> Arm {
    let raw = std::env::temp_dir().join(format!("hsa-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::SeqCst)));
    let _ = fs::remove_dir_all(&raw);
    fs::create_dir_all(raw.join("jobs")).unwrap();
    let dir = raw.canonicalize().unwrap();
    let cfg = write_cfg(&dir, "harness.yaml", Some(&dir.join("jobs")), &[("alarm_free_gb", 1), ("alarm_job_tmp_gb", 1)]);
    Arm { jobs: dir.join("jobs"), dir, cfg, modes: Vec::new() }
}

/// A config that loads, with a `cleanup` section of the given keys.
fn write_cfg(dir: &Path, name: &str, root: Option<&Path>, keys: &[(&str, u64)]) -> PathBuf {
    let mut text = format!("{BASE}\ncleanup:\n{}", root.map_or(String::new(), |r| format!("  jobs_root: {}\n", r.display())));
    keys.iter().for_each(|(k, v)| text.push_str(&format!("  {k}: {v}\n")));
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

/// The folder `<jobs root>/<d>` gets mode `m` (an empty `d` is the jobs root); its old mode comes back when the arm drops.
fn mode(a: &mut Arm, d: &str, m: u32) {
    let p = a.jobs.join(d);
    a.modes.push((p.clone(), fs::metadata(&p).unwrap().permissions().mode()));
    fs::set_permissions(&p, fs::Permissions::from_mode(m)).unwrap();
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

/// A job tmp at the limit of its key prints nothing; one more block prints its line with that key (1, and 2). The bytes on disk count, not the length: two files of one byte are two blocks, and two bytes.
#[test]
fn sa_limit() {
    let a = arm();
    let two = write_cfg(&a.dir, "two.yaml", Some(&a.jobs), &[("alarm_free_gb", 1), ("alarm_job_tmp_gb", 2)]);
    for (cfg, n, k, len) in [(&a.cfg, "a", 1, BLOCK), (&two, "b", 2, 2 * BLOCK)] {
        let tmp = job(&a.jobs, n, len);
        is(&call(cfg, Some(BLOCK)), &[], 0, "");
        file(&tmp.join("g"), 1);
        is(&call(cfg, Some(BLOCK)), &[&format!("alarm job-tmp job={n} alarm_job_tmp_gb={k}")], 1, "");
    }
    let a = arm();
    let tmp = job(&a.jobs, "c", 1);
    file(&tmp.join("g"), 1);
    is(&call(&a.cfg, Some(u64::MAX)), &["alarm job-tmp job=c alarm_job_tmp_gb=1"], 1, "");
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
    is(&call(&a.cfg, None), &[], 2, "scratch: the free space of the jobs root cannot be read");
}

/// Six jobs made in another order print in the byte order of their names; a name that is not printable ASCII is hex.
#[test]
fn sa_order() {
    let a = arm();
    for n in ["é", "f", "b", "e", "z", "a"] { job(&a.jobs, n, BLOCK + 1); }
    // the bytes on disk (blocks times 512) of the file of each job, by name: read before the run, and read again in a failure text
    let disk = |jobs: &Path| ["a", "b", "e", "f", "z", "é"].map(|n| (n, fs::symlink_metadata(jobs.join(n).join("tmp/f")).ok().map(|m| m.blocks() * 512)));
    let before = disk(&a.jobs);
    let run = call(&a.cfg, Some(u64::MAX));
    let want = ["alarm job-tmp job=a alarm_job_tmp_gb=1", "alarm job-tmp job=b alarm_job_tmp_gb=1", "alarm job-tmp job=e alarm_job_tmp_gb=1", "alarm job-tmp job=f alarm_job_tmp_gb=1", "alarm job-tmp job=z alarm_job_tmp_gb=1", "alarm job-tmp job=hex:c3a9 alarm_job_tmp_gb=1"];
    // the lines, the code and the stderr of the run beside the expected ones; the limit is 4096 bytes
    let got = (run.lines, run.code, run.stderr);
    assert_eq!(got, (want.map(String::from).to_vec(), 1, None), "run (lines, code, stderr) {got:?}; expected (lines, code, stderr) ({want:?}, 1, none); bytes on disk of each job file (name, bytes) before the run {before:?}, read again {:?}", disk(&a.jobs));
}

/// The files of a sub folder of a tmp count, and of one deeper still: a is over the limit through a sub folder, b through one two levels below, c through its own file and a sub folder together, and g through two files of one byte in one sub folder.
#[test]
fn sa_sub_folders() {
    let a = arm();
    for d in ["a/tmp/d", "b/tmp/d/e", "c/tmp/d", "g/tmp/d"] { fs::create_dir_all(a.jobs.join(d)).unwrap(); }
    file(&a.jobs.join("a/tmp/d/f"), BLOCK + 1);
    file(&a.jobs.join("b/tmp/d/e/f"), BLOCK + 1);
    job(&a.jobs, "c", BLOCK);
    file(&a.jobs.join("c/tmp/d/g"), 1);
    // two files of one byte: two blocks, over the limit only together
    file(&a.jobs.join("g/tmp/d/f"), 1);
    file(&a.jobs.join("g/tmp/d/g"), 1);
    is(&call(&a.cfg, Some(u64::MAX)), &["alarm job-tmp job=a alarm_job_tmp_gb=1", "alarm job-tmp job=b alarm_job_tmp_gb=1", "alarm job-tmp job=c alarm_job_tmp_gb=1", "alarm job-tmp job=g alarm_job_tmp_gb=1"], 1, "");
}

/// A linked job, a linked tmp and a link inside a tmp are not followed; a second name of one file counts once, in two sub folders too.
#[test]
fn sa_links() {
    let a = arm();
    // the links point at the job h or at its tmp, which is over the limit: a followed one would print a line
    let h = job(&a.jobs, "h", 2 * BLOCK);
    // the second name would put this tmp over the limit if the file counted twice
    let twice = job(&a.jobs, "d", BLOCK);
    fs::hard_link(twice.join("f"), twice.join("g")).unwrap();
    // one file of one block under two names in two sub folders of k, none in the tmp: a seen set for each sub folder counts it twice, in any listing order
    let k = a.jobs.join("k/tmp");
    for d in ["x", "y"] { fs::create_dir_all(k.join(d)).unwrap(); }
    file(&k.join("x/f"), BLOCK);
    fs::hard_link(k.join("x/f"), k.join("y/g")).unwrap();
    // a job with no tmp (e), a file named tmp (f), and the parent of the linked tmp (b)
    for d in ["b", "e", "f"] { fs::create_dir_all(a.jobs.join(d)).unwrap(); }
    fs::write(a.jobs.join("f/tmp"), b"x").unwrap();
    std::os::unix::fs::symlink(a.jobs.join("h"), a.jobs.join("a")).unwrap();
    std::os::unix::fs::symlink(&h, a.jobs.join("b/tmp")).unwrap();
    std::os::unix::fs::symlink(&h, job(&a.jobs, "c", 0).join("link")).unwrap();
    // only the real job h is over the limit
    is(&call(&a.cfg, Some(u64::MAX)), &["alarm job-tmp job=h alarm_job_tmp_gb=1"], 1, "");
}

/// A job folder and a deep folder of mode 000 cannot be read: the other lines stay and stderr names the first such job in name order, of either kind. A job read only in part stays so, whatever follows its 000 folder.
#[test]
fn sa_unreadable() {
    let mut a = arm();
    job(&a.jobs, "a", BLOCK + 1);
    job(&a.jobs, "p", 2 * BLOCK);
    // job folders m and o; p is over the limit and its tmp holds 000 folders. The 000 folder of n is made before its readable one, that of q after it: a listing by creation order or by the name hash of macOS meets the 000 folder of n first, one by reverse creation that of q
    for d in ["m", "o", "n/tmp/x", "n/tmp/y", "q/tmp/b", "q/tmp/a", "p/tmp/a", "p/tmp/z"] { fs::create_dir_all(a.jobs.join(d)).unwrap(); }
    for d in ["m", "o", "n/tmp/x", "q/tmp/a", "p/tmp/a", "p/tmp/z"] { mode(&mut a, d, 0o000); }
    // m comes first of the unreadable jobs in name order
    is(&call(&a.cfg, Some(u64::MAX)), &["alarm job-tmp job=a alarm_job_tmp_gb=1", "alarm job-tmp job=p alarm_job_tmp_gb=1"], 2, "scratch: the job tmp of m cannot be read");
    // with no free disk the low-disk line comes first, and the exit and stderr are the same
    is(&call(&a.cfg, Some(0)), &["alarm low-disk free_gb=0 alarm_free_gb=1", "alarm job-tmp job=a alarm_job_tmp_gb=1", "alarm job-tmp job=p alarm_job_tmp_gb=1"], 2, "scratch: the job tmp of m cannot be read");
    // with m readable, the deep folder of n comes before the job folder o and the deep folder of q
    mode(&mut a, "m", 0o755);
    is(&call(&a.cfg, Some(u64::MAX)), &["alarm job-tmp job=a alarm_job_tmp_gb=1", "alarm job-tmp job=p alarm_job_tmp_gb=1"], 2, "scratch: the job tmp of n cannot be read");
    // a jobs root of mode 000 cannot be read: a refusal with no line
    mode(&mut a, "", 0o000);
    is(&call(&a.cfg, Some(u64::MAX)), &[], 2, "scratch: jobs root cannot be read");
}

/// A name that is not printable ASCII is hex on stderr too: for a job folder of mode 000, then for a folder of its tmp, each the only one that cannot be read.
#[test]
fn sa_hex_unreadable() {
    let mut a = arm();
    fs::create_dir_all(a.jobs.join("é/tmp/x")).unwrap();
    for d in ["é", "é/tmp/x"] {
        mode(&mut a, d, 0o000);
        is(&call(&a.cfg, Some(u64::MAX)), &[], 2, "scratch: the job tmp of hex:c3a9 cannot be read");
        mode(&mut a, d, 0o755);
    }
}

/// A folder of mode 444 is judged by what the file system lets be read: where its entries can be looked up, its files
/// count; where they cannot (the stat of an entry of a 444 folder is refused on macOS), the job is named on stderr.
#[test]
fn sa_mode_444() {
    let mut a = arm();
    job(&a.jobs, "a", BLOCK + 1);
    let r = job(&a.jobs, "r", BLOCK + 1);
    for d in ["r", "r/tmp"] {
        mode(&mut a, d, 0o444);
        let run = call(&a.cfg, Some(u64::MAX));
        let ok = fs::symlink_metadata(r.join("f")).is_ok();
        is(&run, &["alarm job-tmp job=a alarm_job_tmp_gb=1", "alarm job-tmp job=r alarm_job_tmp_gb=1"][..if ok { 2 } else { 1 }], if ok { 1 } else { 2 }, if ok { "" } else { "scratch: the job tmp of r cannot be read" });
        mode(&mut a, d, 0o755);
    }
}

/// By the command, with the real GB (needs a disk with 1 to 10000 GB free): the largest limit alarms and its free GB is the figure of the disk in GB of 10^9 bytes; 1 GB does not alarm.
#[test]
fn sa_command() {
    let a = arm();
    let big = write_cfg(&a.dir, "big.yaml", Some(&a.jobs), &[("alarm_free_gb", 10_000), ("alarm_job_tmp_gb", 1)]);
    let (code, out, err) = cmd(&["--config", &big.display().to_string()]);
    let free = out.strip_prefix("alarm low-disk free_gb=").and_then(|t| t.split_once(' ')).and_then(|(n, _)| n.parse::<u64>().ok());
    // the disk is read again a moment later: two GB of difference are allowed
    let again = free_bytes(&a.jobs).unwrap() / GB;
    assert_eq!((code, err.is_empty(), out.ends_with(" alarm_free_gb=10000\n"), free.is_some_and(|n| n.abs_diff(again) <= 2)), (1, true, true, true), "{out:?} {err:?} {again}");
    let (code, out, _) = cmd(&["--config", &a.cfg.display().to_string()]);
    assert_eq!((code, out.is_empty()), (0, true), "no alarm: {out:?}");
}

/// By the command: each bad command line and each bad config is exit 2 with an empty stdout.
#[test]
fn sa_command_refused() {
    let a = arm();
    let keys = [("alarm_free_gb", 1), ("alarm_job_tmp_gb", 1)];
    let cfg = |name: &str, root: Option<&Path>, keys: &[(&str, u64)]| write_cfg(&a.dir, name, root, keys).display().to_string();
    let (base, abs) = (a.cfg.display().to_string(), "--config must be an absolute path");
    let (gone, not_dir, empty) = (a.dir.join("gone"), a.dir.join("a-file"), a.dir.join("empty.yaml"));
    for (p, t) in [(&not_dir, "x"), (&empty, "")] { fs::write(p, t).unwrap(); }
    // each missing key, no jobs root on disk, a file as jobs root, an empty config, a relative path, one with a `.` or `..` part
    for (c, why) in [
        (cfg("c1.yaml", Some(&a.jobs), &[keys[1]]), "cleanup.alarm_free_gb is missing"),
        (cfg("c2.yaml", Some(&a.jobs), &[keys[0]]), "cleanup.alarm_job_tmp_gb is missing"),
        (cfg("c3.yaml", None, &keys), "cleanup.jobs_root is missing"),
        (cfg("c4.yaml", Some(&gone), &keys), "jobs root cannot be resolved"),
        (cfg("c5.yaml", Some(&not_dir), &keys), "jobs root is not a directory"),
        (empty.display().to_string(), "config unreadable ("),
        (base[1..].to_string(), abs),
        (format!("{}/./harness.yaml", a.dir.display()), abs),
        (format!("{}/../harness.yaml", a.dir.display()), abs),
    ] {
        refused(&["--config", &c], why);
    }
    // no argument, another flag, one argument too many
    refused(&[], "--config is required");
    refused(&["--apply"], "unknown option");
    refused(&["--config"], "an option is missing its value");
    refused(&["--config", &base, "--config", &base], "an option was given twice");
    refused(&["--config", &base, "extra"], "unexpected argument");
    refused(&["extra"], "unexpected argument"); refused(&["--other", &base], "unknown option");
    refused(&["--other", "x", "y"], "unknown option"); refused(&["--config", &base, "--apply"], "unknown option");
}
