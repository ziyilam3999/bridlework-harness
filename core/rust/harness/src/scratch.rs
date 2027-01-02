//! `harness scratch clean` (std only, Unix; `docs/scratch.md` is the contract): the disk-clean-up verb that deletes a
//! scratch clone of one job tmp only when nothing in it is unsaved or unpushed, and keeps and lists everything else.
//! Dry run unless `--apply`.
//!
//! Part 2 (`--quarantine`, below under "the quarantine part"): old session entries of the quarantine dir are deleted
//! whole unless a keep applies (a live linked work tree, a live lane name, something unreadable, another device), and
//! the cargo-tagged `target` and `node_modules` folders of the quarantine dir are deleted where no whole delete covers
//! them. The same run lock, live set, single-thread guard, record and exit rules; one total line counts both parts.
//!
//! The walks do not follow a link. The canonicalise steps do, by design: the jobs root, the lanes dir, the quarantine
//! dir, the temp folder, `/tmp` and `/private/tmp`, the folder of the record, the resolve of `--job-tmp` (the target
//! of a link on its way included), a local remote's path, an alternates line's store (read as git reads the line;
//! canonicalised where that succeeds, so a link is followed before a `..` after it applies; Linux: `resolve_store`),
//! the real path of the object store a relative alternates line is taken from, the store a `commondir` file names
//! (resolved the same way), the real paths of the link walk (the repo folder, each link met in it and the parent
//! folder of a dangling link), and the compare of git's `--show-toplevel` with the clone folder. So does the stat that
//! gives each folder on the path of an alternates entry its device and inode (the compare of an
//! alternates entry with the candidates is by identity; a store that is gone is matched as spelled too). The verb
//! never runs a shell or calls an rm program: a clone is removed through the engine's no-follow delete path
//! (`quarantine::walk_and_delete`, the path `quarantine` uses for listed entries), which enters the job tmp by its
//! canonical path and each folder below it by a chdir checked against its no-follow stat, and removes the clone with
//! the standard library's recursive delete (a link inside it is unlinked as the link). The short gaps between the
//! dev/ino check and the delete's own steps are named in `docs/scratch.md`, known limits.
//! Every git call is a
//! child process in the caller's environment with every `GIT_*` variable removed, its output in a temp file outside
//! the jobs root, timed out. No thread is
//! started: the single-thread guard is called right before each delete and nowhere else. Live tickets are the lane
//! records plus the parked records, read under the lanes dir lock at start and again before each delete. A run
//! holds a non-blocking `flock` on the jobs root. No absolute path, home folder or user name is printed on either
//! stream: item lines name a clone by its path below the job tmp, in hex when that is not printable ASCII.
//!
//! `harness scratch alarm` (below under "the alarm") is read only: it prints a line when the disk of the jobs root
//! has less free space than `cleanup.alarm_free_gb`, and one per job tmp of the jobs root whose files take more disk
//! than `cleanup.alarm_job_tmp_gb`.

use crate::config::Config;
use crate::lane;
use crate::open_flags::{O_DIRECTORY, O_NOFOLLOW, O_NONBLOCK, OPEN_NOFOLLOW_NONBLOCK};
use crate::quarantine::{cache_tag_ok, refuse_unless_single_thread, walk_and_delete, CACHEDIR_TAG};
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use Verdict::{Delete, Keep};

pub const USAGE: &str = "usage: harness scratch clean --config <file> --lanes-dir <abs> --lanes-config <file> --job-tmp <abs> [--only <name> ...] [--quarantine] [--apply --record <abs file>] [--ts-ms <n>] | harness scratch clean --config <file> --lanes-dir <abs> --lanes-config <file> --quarantine [--apply --record <abs file>] [--ts-ms <n>] | harness scratch alarm --config <abs file>";

/// Fixed cap on entries visited by the walk of the job tmp (depth 1 and 2). Over it: exit 3, nothing deleted. It is
/// the only walk cap that stops the run.
pub const MAX_JOB_TMP_VISITED: usize = 100_000;
/// Fixed cap on entries visited inside one candidate by the nested-repo walk. Reaching it keeps THAT candidate
/// (`keep unreadable`) and the run goes on with the next candidate.
pub const MAX_INNER_VISITED: usize = 100_000;
/// Fixed cap on entries one walk of a repo folder visits when it looks for symbolic links. Reaching it keeps every
/// clone of the run that checks 1 to 4 did not already keep (`unreadable`).
pub const MAX_LINK_VISITED: usize = 1_000_000;
/// Every git child is killed after this long: its clone is kept `git-failed`.
pub const GIT_TIMEOUT: Duration = Duration::from_secs(60);
/// The most git output one call reads. Over it: `git-failed`.
const GIT_OUT_CAP: usize = 64 << 20;
/// The most bytes of one `objects/info/alternates` file that is read.
const ALTERNATES_CAP: usize = 64 << 10;
/// Folders below a candidate top that the live-name check looks into.
const LIVE_DEPTH: usize = 4;
/// Entries of the candidate's own `.git` that its repo walk visits at most (past it the candidate is kept
/// `unreadable`).
const GIT_DIR_SIZE_CAP: usize = 2_000_000;
const GIT_FAILED: &str = "git-failed";
const UNREADABLE: &str = "unreadable";
/// Folders below the top of one old entry that the keep walk enters at most. A folder at that depth holding any
/// entry keeps the whole entry `unreadable`.
const MAX_ENTRY_DEPTH: usize = 24;
/// Counted entries of one keep walk, so it records at most that many names below the entry top. Over it: THAT entry
/// is kept `unreadable` and the run goes on. The same number as the size walk's cap.
const MAX_ENTRY_VISITED: usize = 2_000_000;
/// Entries one size walk visits at most (an old entry, or a build-output match). Over it the verdict is unchanged
/// and `bytes` is a lower bound.
const MAX_SIZE_VISITED: usize = 2_000_000;
/// Entries the build-output walk of one top-level entry of the quarantine dir visits at most (the cap of
/// `quarantine drop-build`). Over it: no build output of that entry is deleted (`keep over-cap`).
const MAX_BUILD_VISITED: usize = 200_000;
/// Build-output matches one top-level entry holds at most (the cap of `quarantine drop-build`). Over it: the same.
const MAX_BUILD_MATCHES: usize = 1000;
/// A build-output match lies at most this many levels below the quarantine dir (a top-level `node_modules` is 1).
const MAX_BUILD_DEPTH: usize = 16;
/// The most bytes of one `.git` file or `worktrees/<name>/gitdir` record that is read.
const GITFILE_CAP: usize = 64 << 10;
const OTHER_DEVICE: &str = "other-device";
const LINKED_WORKTREE: &str = "linked-worktree";
const LIVE_LANE: &str = "live-lane";

/// The walk caps of one run. The CLI passes `LIMITS`; an in-process test may pass smaller ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub job_tmp_visited: usize,
    pub inner_visited: usize,
    pub link_visited: usize,
}

/// The production caps, the CLI constants above.
pub const LIMITS: Limits = Limits { job_tmp_visited: MAX_JOB_TMP_VISITED, inner_visited: MAX_INNER_VISITED, link_visited: MAX_LINK_VISITED };

/// The walk caps of the quarantine part (`--quarantine`). The CLI passes `QUARANTINE_LIMITS`; an in-process test may
/// pass smaller ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuarantineLimits {
    /// Folders below the top of one old entry that the keep walk enters at most.
    pub entry_depth: usize,
    /// Counted entries of one keep walk.
    pub entry_visited: usize,
    /// Entries of one size walk (an old entry, or a build-output match).
    pub size_visited: usize,
    /// Entries the build-output walk of one top-level entry visits at most.
    pub build_visited: usize,
    /// Build-output matches one top-level entry holds at most.
    pub build_matches: usize,
    /// TEST ONLY: the device each device check of the quarantine part compares against. `None` (what the CLI
    /// passes): the device of the canonical quarantine dir. `Some(n)`: that number, so an in-process test can
    /// make each folder read as another device (`keep other-device` needs a second file system otherwise).
    pub home_dev: Option<u64>,
}

/// The production caps of the quarantine part, the constants above.
pub const QUARANTINE_LIMITS: QuarantineLimits = QuarantineLimits {
    entry_depth: MAX_ENTRY_DEPTH,
    entry_visited: MAX_ENTRY_VISITED,
    size_visited: MAX_SIZE_VISITED,
    build_visited: MAX_BUILD_VISITED,
    build_matches: MAX_BUILD_MATCHES,
    home_dev: None,
};

/// A refusal or a stop: the exit code and the stderr line AFTER the `scratch: ` prefix. The line never carries a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stop(pub i32, pub String);

/// One parsed `harness scratch clean` command line. The option shapes are validated here; what the paths name is
/// checked by the run, before anything is deleted.
#[derive(Debug, Clone)]
pub struct CleanArgs {
    pub config: PathBuf,
    pub lanes_dir: PathBuf,
    pub lanes_config: PathBuf,
    /// The tmp folder of one job. `None` only for the quarantine-only form (`--quarantine` without `--job-tmp`).
    pub job_tmp: Option<PathBuf>,
    /// `--quarantine`: the quarantine part runs too (or alone, when `job_tmp` is `None`).
    pub quarantine: bool,
    pub only: Vec<String>,
    pub apply: bool,
    pub record: Option<PathBuf>,
    pub ts_ms: u64,
}

/// A usage refusal is one line too (the contract: a refusal is one stderr line `scratch: <phrase>`); the bare
/// `harness scratch` and `harness scratch <a word other than clean or alarm>` print the usage text.
fn usage_err(m: &str) -> Stop {
    Stop(2, m.to_string())
}

/// Absolute, holds no `.` or `..` component (the raw text is scanned: `Path` hides an interior `.`).
fn plain_absolute(s: &str) -> bool {
    s.starts_with('/') && !s.split('/').any(|seg| seg == "." || seg == "..")
}

/// A required single-valued flag: `None` is a usage error naming the flag.
fn req<'a>(k: &str, v: Option<&'a str>) -> Result<&'a str, Stop> {
    v.ok_or_else(|| usage_err(&format!("--{k} is required")))
}

fn now_ms() -> Option<u64> {
    SystemTime::now().duration_since(UNIX_EPOCH).ok().map(|d| d.as_millis() as u64)
}

/// `harness scratch clean ...` (the arguments after `clean`).
pub fn parse_clean(a: &[String]) -> Result<CleanArgs, Stop> {
    type Slot<'a> = Option<&'a str>;
    let (mut config, mut lanes_dir, mut lanes_config, mut job_tmp, mut record, mut ts): (Slot, Slot, Slot, Slot, Slot, Slot) =
        (None, None, None, None, None, None);
    let mut only: Vec<String> = Vec::new();
    let mut apply = false;
    let mut quarantine = false;
    let mut it = a.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--config" | "--lanes-dir" | "--lanes-config" | "--job-tmp" | "--record" | "--ts-ms" => {
                let val = it.next().ok_or_else(|| usage_err("an option is missing its value"))?;
                let slot = match arg.as_str() {
                    "--config" => &mut config,
                    "--lanes-dir" => &mut lanes_dir,
                    "--lanes-config" => &mut lanes_config,
                    "--job-tmp" => &mut job_tmp,
                    "--record" => &mut record,
                    _ => &mut ts,
                };
                if slot.replace(val.as_str()).is_some() {
                    return Err(usage_err("an option was given twice"));
                }
            }
            "--only" => {
                let val = it.next().ok_or_else(|| usage_err("--only is missing its value"))?;
                if val.is_empty() || val.contains('/') || val == "." || val == ".." {
                    return Err(usage_err("--only must name a depth-1 entry of the job tmp (a folder name: no slash, not `.` or `..`)"));
                }
                only.push(val.clone());
            }
            "--apply" => {
                if apply {
                    return Err(usage_err("--apply was given twice"));
                }
                apply = true;
            }
            "--quarantine" => {
                if quarantine {
                    return Err(usage_err("--quarantine was given twice"));
                }
                quarantine = true;
            }
            s if s.starts_with("--") => return Err(usage_err("unknown option")),
            // the word is not echoed: it may be a path
            _ => return Err(usage_err("unexpected argument")),
        }
    }
    if apply && record.is_none() {
        return Err(usage_err("--apply needs --record (the run appends its lines to that file)"));
    }
    if !apply && record.is_some() {
        return Err(usage_err("--record goes with --apply only"));
    }
    let ts_ms = match ts {
        Some(s) => {
            if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
                return Err(usage_err("--ts-ms must be a non-negative integer"));
            }
            s.parse::<u64>().map_err(|_| usage_err("--ts-ms is out of range"))?
        }
        None => now_ms().ok_or_else(|| Stop(2, "the clock is before the epoch".to_string()))?,
    };
    for (flag, val) in [("--lanes-dir", lanes_dir), ("--record", record)] {
        if val.is_some_and(|v| !plain_absolute(v)) {
            return Err(usage_err(&format!("{flag} must be an absolute path with no `.` or `..` component")));
        }
    }
    // one of the two parts must be named: `--job-tmp` (the job tmp part), or `--quarantine` alone. `--only` limits
    // the job tmp part, so it needs `--job-tmp`.
    if job_tmp.is_none() && (!quarantine || !only.is_empty()) {
        return Err(usage_err("--job-tmp is required"));
    }
    // `--job-tmp` is judged by the run, against the jobs root: any wrong shape (relative and `..` included) is the
    // one refusal that names the shape it must have.
    Ok(CleanArgs {
        config: PathBuf::from(req("config", config)?),
        lanes_dir: PathBuf::from(req("lanes-dir", lanes_dir)?),
        lanes_config: PathBuf::from(req("lanes-config", lanes_config)?),
        job_tmp: job_tmp.map(PathBuf::from),
        quarantine,
        only,
        apply,
        record: record.map(PathBuf::from),
        ts_ms,
    })
}

/// The result of one run: the stdout lines in order (empty for a refusal), the exit code, and the one stderr line of
/// a refusal, a stop or an alarm run with a job tmp that cannot be read (prefix included).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Run {
    pub lines: Vec<String>,
    pub code: i32,
    pub stderr: Option<String>,
}

/// A run that stopped: the exit code, the stderr line after the `scratch: ` prefix, and the lines printed so far.
struct Halt(i32, String, Vec<String>);

/// The run lock: a `flock` on the jobs root, let go by an unlock call on drop. A close alone does not let go of it
/// while a child between its fork and its exec holds a copy of the descriptor.
struct RunLock(File);

impl RunLock {
    fn take(root: &Path) -> std::io::Result<RunLock> {
        let f = File::open(root)?;
        f.try_lock()?;
        Ok(RunLock(f))
    }
}

impl Drop for RunLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

type Res<T> = Result<T, Halt>;

/// A refusal (exit 2) or a stop (exit 3) with the lines printed so far: what `map_err` builds.
fn halted(code: i32, lines: &[String], m: &str) -> Halt {
    Halt(code, m.to_string(), lines.to_vec())
}

fn refuse<T>(lines: &[String], m: &str) -> Res<T> {
    Err(halted(2, lines, m))
}

fn cannot<T>(lines: &[String], m: &str) -> Res<T> {
    Err(halted(3, lines, m))
}

/// The run with the caller's caps and no step (the CLI passes `LIMITS`).
pub fn clean(args: &CleanArgs, limits: Limits) -> Run {
    clean_with_step_before_each_delete(args, limits, &|_| {})
}

/// TEST SEAM (named and documented like `quarantine::sweep_with_step_before_each_move`; no product caller may grow on
/// it): the run with a caller-supplied step run after an item's verdict and BEFORE its pre-delete re-check (the
/// live-set re-read, the verdict again, the dev/ino chain), so a test can land a change exactly inside that gap,
/// with no thread and no timing luck. The step receives the candidate's path and runs only under `--apply`, only for
/// items whose first verdict is a delete; everything else is the production code path, the delete included.
pub fn clean_with_step_before_each_delete(args: &CleanArgs, limits: Limits, step: &dyn Fn(&Path)) -> Run {
    clean_with_all_limits(args, limits, QUARANTINE_LIMITS, step)
}

/// The run with the caps of both parts and the test seam step (the CLI passes `LIMITS` and `QUARANTINE_LIMITS`; an
/// in-process test passes smaller ones). The step runs before each delete of either part.
pub fn clean_with_all_limits(args: &CleanArgs, limits: Limits, qlimits: QuarantineLimits, step: &dyn Fn(&Path)) -> Run {
    match run(args, limits, qlimits, step) {
        Ok(r) => r,
        Err(Halt(code, m, lines)) => Run { lines, code, stderr: Some(format!("scratch: {m}")) },
    }
}

/// `harness scratch clean ...` and `harness scratch alarm ...` (the arguments after `scratch`). The exits of `alarm`
/// are at `alarm_cmd`. For `clean`: exit 0 done (or everything kept); 2 refused (one
/// stderr line `scratch: <phrase>`, nothing on stdout, nothing deleted), or the usage text for `harness scratch`
/// alone or with a word that is neither; 3: busy, lanes unreadable, the job tmp walk cap or an unreadable job tmp or
/// quarantine dir, the thread guard, a failed record append (these stop the run), or at least one failed delete (the
/// run goes on).
pub fn scratch_cmd(a: &[String]) -> i32 {
    let Some((sub, rest)) = a.split_first() else {
        eprintln!("{USAGE}");
        return 2;
    };
    if sub == "alarm" {
        return alarm_cmd(rest);
    }
    if sub != "clean" {
        eprintln!("{USAGE}");
        return 2;
    }
    let args = match parse_clean(rest) {
        Ok(x) => x,
        Err(Stop(code, m)) => {
            eprintln!("scratch: {m}");
            return code;
        }
    };
    let r = clean(&args, LIMITS);
    for l in &r.lines {
        println!("{l}");
    }
    if let Some(e) = &r.stderr {
        eprintln!("{e}");
    }
    r.code
}

// ---------------------------------------------------------------- the alarm (scratch alarm)

/// The bytes of one GB, as the two alarm keys count it. The CLI passes it; an in-process test passes a smaller one.
pub const GB: u64 = 1_000_000_000;

/// One parsed `harness scratch alarm` command line.
#[derive(Debug, Clone)]
pub struct AlarmArgs {
    pub config: PathBuf,
}

/// `harness scratch alarm ...` (the arguments after `alarm`): `--config <abs file>` and nothing else.
pub fn parse_alarm(a: &[String]) -> Result<AlarmArgs, Stop> {
    match a {
        [] => Err(usage_err("--config is required")),
        [_] if a[0] == "--config" => Err(usage_err("an option is missing its value")),
        [flag, v] if flag == "--config" => {
            plain_absolute(v).then(|| AlarmArgs { config: PathBuf::from(v) }).ok_or_else(|| usage_err("--config must be an absolute path with no `.` or `..` component"))
        }
        _ if a.iter().filter(|s| s.as_str() == "--config").count() > 1 => Err(usage_err("an option was given twice")),
        // the first word that is not `--config` or its value; a stray word is not echoed: it may be a path
        [flag, _, w, ..] if flag == "--config" && !w.starts_with("--") => Err(usage_err("unexpected argument")),
        [w, ..] if w.starts_with("--") => Err(usage_err("unknown option")),
        _ => Err(usage_err("unexpected argument")),
    }
}

/// `harness scratch alarm --config <abs file>`: exit 0 with no line, 1 with one or more, 2 with one stderr line (and
/// the other alarm lines, when that line names a job tmp that cannot be read).
fn alarm_cmd(a: &[String]) -> i32 {
    let r = match parse_alarm(a) {
        Ok(x) => alarm(&x, GB, &lane::free_bytes),
        Err(Stop(code, m)) => Run { lines: Vec::new(), code, stderr: Some(format!("scratch: {m}")) },
    };
    for l in &r.lines {
        println!("{l}");
    }
    if let Some(e) = &r.stderr {
        eprintln!("{e}");
    }
    r.code
}

/// The alarm, read only. `gb` is the bytes of one GB and `free_bytes` the free figure of a folder (`None`: it cannot
/// be read). The exits are those of `alarm_cmd`. A job tmp that cannot be read hides no other line: stderr names the
/// first such job in name order.
pub fn alarm(args: &AlarmArgs, gb: u64, free_bytes: &dyn Fn(&Path) -> Option<u64>) -> Run {
    match alarm_run(args, gb, free_bytes) {
        Ok(r) => r,
        Err(Stop(code, m)) => Run { lines: Vec::new(), code, stderr: Some(format!("scratch: {m}")) },
    }
}

fn alarm_run(a: &AlarmArgs, gb: u64, free_bytes: &dyn Fn(&Path) -> Option<u64>) -> Result<Run, Stop> {
    let miss = |k: &str| Stop(2, format!("cleanup.{k} is missing from the config"));
    let cfg = Config::load(&a.config).map_err(|e| Stop(2, format!("config unreadable ({e})")))?;
    let c = cfg.cleanup();
    let root = c.jobs_root.as_deref().ok_or_else(|| miss("jobs_root"))?;
    let free_gb = c.alarm_free_gb.ok_or_else(|| miss("alarm_free_gb"))?;
    let tmp_gb = c.alarm_job_tmp_gb.ok_or_else(|| miss("alarm_job_tmp_gb"))?;
    let jobs_root = canonical_dir(&[], "jobs root", Path::new(root)).map_err(|Halt(code, m, _)| Stop(code, m))?;
    let names = sorted_names(&jobs_root).map_err(|_| Stop(2, "jobs root cannot be read".to_string()))?;
    let free = free_bytes(&jobs_root).ok_or_else(|| Stop(2, "the free space of the jobs root cannot be read".to_string()))?;
    let mut lines = Vec::new();
    if free < free_gb.saturating_mul(gb) {
        lines.push(format!("alarm low-disk free_gb={} alarm_free_gb={free_gb}", free / gb));
    }
    // is there a real folder at the path: `Ok(false)` is a link, a file or nothing there; `Err` cannot be examined
    let real_dir = |p: &Path| match fs::symlink_metadata(p) {
        Ok(m) => Ok(m.is_dir()),
        Err(e) if not_found(&e) => Ok(false),
        Err(_) => Err(()),
    };
    let (limit, mut unreadable) = (tmp_gb.saturating_mul(gb), None);
    for name in &names {
        let has = real_dir(&jobs_root.join(name)).and_then(|j| if j { real_dir(&jobs_root.join(name).join("tmp")) } else { Ok(false) });
        if has == Err(()) {
            unreadable = unreadable.or_else(|| Some(shown(name.as_bytes())));
            continue;
        }
        let (bytes, whole) = if has == Ok(true) { size(&jobs_root.join(name).join("tmp"), limit, &mut HashSet::new()) } else { (0, true) };
        if bytes > limit {
            lines.push(format!("alarm job-tmp job={} alarm_job_tmp_gb={tmp_gb}", shown(name.as_bytes())));
        }
        if !whole {
            unreadable = unreadable.or_else(|| Some(shown(name.as_bytes())));
        }
    }
    match unreadable {
        Some(job) => Ok(Run { lines, code: 2, stderr: Some(format!("scratch: the job tmp of {job} cannot be read")) }),
        None => Ok(Run { code: i32::from(!lines.is_empty()), lines, stderr: None }),
    }
}

/// The bytes the regular files of `dir` take on disk (blocks times 512), a file with more than one name counted
/// once, and whether each entry the walk came to could be read. No link is entered. The walk stops once `bytes` is
/// over `limit`, so what lies behind that point is not looked at; an entry gone while it is walked is skipped.
fn size(dir: &Path, limit: u64, seen: &mut HashSet<(u64, u64)>) -> (u64, bool) {
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if not_found(&e) => return (0, true),
        Err(_) => return (0, false),
    };
    let (mut bytes, mut whole) = (0u64, true);
    for ent in rd {
        let path = match ent {
            Ok(e) => e.path(),
            Err(e) if not_found(&e) => continue,
            Err(_) => {
                whole = false;
                continue;
            }
        };
        let m = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if not_found(&e) => continue,
            Err(_) => {
                whole = false;
                continue;
            }
        };
        if m.file_type().is_dir() {
            let (more, w) = size(&path, limit - bytes, seen);
            (bytes, whole) = (bytes.saturating_add(more), whole && w);
        } else if m.is_file() && seen.insert((m.dev(), m.ino())) {
            bytes = bytes.saturating_add(m.blocks() * 512);
        }
        if bytes > limit {
            return (bytes, whole);
        }
    }
    (bytes, whole)
}

// ---------------------------------------------------------------- small helpers

fn os(bytes: &[u8]) -> OsString {
    OsString::from_vec(bytes.to_vec())
}

fn bytes_of(name: &OsStr) -> Vec<u8> {
    name.as_bytes().to_vec()
}

fn not_found(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::NotFound
}

/// The printed name of a rel path: as text when every byte is printable ASCII 0x21-0x7e, else `hex:<lowercase hex>`.
fn shown(rel: &[u8]) -> String {
    if rel.iter().all(|b| (0x21..=0x7e).contains(b)) {
        return String::from_utf8(rel.to_vec()).unwrap_or_default();
    }
    let mut s = String::from("hex:");
    rel.iter().for_each(|b| s.push_str(&format!("{b:02x}")));
    s
}

fn mtime_ms(m: &fs::Metadata) -> Option<u64> {
    m.modified().ok()?.duration_since(UNIX_EPOCH).ok().map(|d| d.as_millis() as u64)
}

/// A canonical, existing directory, or exit 2 naming `what`. The refusal never carries the path.
fn canonical_dir(lines: &[String], what: &str, p: &Path) -> Res<PathBuf> {
    let canon = p.canonicalize().map_err(|_| halted(2, lines, &format!("{what} cannot be resolved")))?;
    match fs::symlink_metadata(&canon) {
        Ok(m) if m.is_dir() => Ok(canon),
        _ => refuse(lines, &format!("{what} is not a directory")),
    }
}

/// Does `dir` or any folder above it (up to `/`) hold a `.git` entry: is `dir` inside a git work tree?
fn inside_git_work_tree(dir: &Path) -> bool {
    (0..).scan(Some(dir), |cur, _| {
        let d = *cur;
        *cur = d.and_then(Path::parent);
        d
    })
    .any(|d| fs::symlink_metadata(d.join(".git")).is_ok())
}

/// `--job-tmp` must resolve, component by component with no-follow stats, to exactly `<jobs_root>/<one name>/tmp`, a
/// real directory. A link is tolerated only in a component that does not lie inside the canonical jobs root (so
/// `/var` may be a link to `/private/var`), never below it. Any other shape (a sibling, deeper or shallower path,
/// the jobs root, a link below the root, `..`, relative) is the one refusal.
fn job_tmp_shape(lines: &[String], jobs_root: &Path, given: &Path) -> Res<PathBuf> {
    let bad = || halted(2, lines, "job tmp is not <jobs root>/<id>/tmp");
    if !given.is_absolute() || given.components().any(|c| !matches!(c, Component::RootDir | Component::Normal(_))) {
        return Err(bad());
    }
    let mut prefix = PathBuf::new();
    for c in given.components() {
        prefix.push(c.as_os_str());
        let meta = fs::symlink_metadata(&prefix).map_err(|_| bad())?;
        if !meta.file_type().is_symlink() {
            continue;
        }
        let target = fs::read_link(&prefix).map_err(|_| bad())?;
        let joined = if target.is_absolute() { target } else { prefix.parent().unwrap_or(Path::new("/")).join(target) };
        let resolved = joined.canonicalize().map_err(|_| bad())?;
        if resolved.starts_with(jobs_root) {
            return Err(bad());
        }
    }
    let canon = given.canonicalize().map_err(|_| bad())?;
    let rel: Vec<OsString> = canon.strip_prefix(jobs_root).map_err(|_| bad())?.components().map(|c| c.as_os_str().to_os_string()).collect();
    if rel.len() != 2 || rel[1] != *"tmp" {
        return Err(bad());
    }
    for part in [jobs_root.join(&rel[0]).as_path(), canon.as_path()] {
        let meta = fs::symlink_metadata(part).map_err(|_| bad())?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err(bad());
        }
    }
    Ok(canon)
}

/// The live ticket names: lane records plus parked records, read under the lanes dir lock (held only while reading).
/// A lanes dir that is gone or no longer a real directory counts as a read error (the lane readers read a missing
/// dir as empty).
fn read_live(lanes_dir: &Path, cap: u32) -> Result<Vec<String>, ()> {
    match fs::symlink_metadata(lanes_dir) {
        Ok(m) if m.file_type().is_dir() => {}
        _ => return Err(()),
    }
    let (live, parked) = lane::state_locked(lanes_dir, cap).map_err(|_| ())?;
    Ok(live.iter().chain(parked.iter()).map(|r| r.ticket.clone()).collect())
}

/// Open the record for appending, created when missing, without following a link and without blocking (a fifo does
/// not block the open); the handle must then be a regular file or a character device (`/dev/null`, `/dev/full`). A
/// link at the path, a fifo, a socket, a directory, a block device or any other open failure cannot be opened.
fn open_record(p: &Path) -> Result<File, ()> {
    let f = OpenOptions::new().append(true).create(true).custom_flags(OPEN_NOFOLLOW_NONBLOCK).open(p).map_err(|_| ())?;
    let m = f.metadata().map_err(|_| ())?;
    if !(m.is_file() || m.file_type().is_char_device()) {
        return Err(());
    }
    Ok(f)
}

/// Every recorded ancestor of a candidate is opened as a directory without following a link, and the handle's own
/// stat must be the same real directory the walk recorded (same dev, same ino).
fn chain_ok(chain: &[(PathBuf, u64, u64)]) -> bool {
    chain.iter().all(|(p, dev, ino)| {
        let open = OpenOptions::new().read(true).custom_flags(O_DIRECTORY | O_NOFOLLOW).open(p);
        match open.and_then(|f| f.metadata()) {
            Ok(m) => m.is_dir() && m.dev() == *dev && m.ino() == *ino,
            Err(_) => false,
        }
    })
}

/// Does `dir` hold any entry? A missing dir holds none; any other read failure is an error.
fn has_entry(dir: &Path) -> Result<bool, ()> {
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if not_found(&e) => return Ok(false),
        Err(_) => return Err(()),
    };
    let mut rd = rd;
    match rd.next() {
        None => Ok(false),
        Some(Ok(_)) => Ok(true),
        Some(Err(_)) => Err(()),
    }
}

// ---------------------------------------------------------------- the structures

/// Everything the checks of one run share.
struct Ctx {
    busy_minutes: u64,
    now_ms: u64,
    /// The `--only` names: a candidate under one of them skips the busy check.
    only: Vec<String>,
    /// Canonical folders a local-path remote may not lie in: the jobs root, the quarantine dir (when set), the temp
    /// folder, `/tmp`, `/private/tmp`.
    local_roots: Vec<PathBuf>,
    alt: Alternates,
    limits: Limits,
    /// The canonical temp folder the git output files go to.
    out_dir: PathBuf,
}

/// What the run read from every candidate's `objects/info/alternates`.
struct Alternates {
    /// An alternates file that exists but cannot be read (or is over the cap), a line of one that cannot be resolved
    /// with certainty, or a repo scan that is incomplete: every candidate not already kept by an earlier check (1 to
    /// 4) is kept `unreadable`. The same holds when a candidate's `.git` is a file (a linked worktree): there is no
    /// `objects` folder below that file to read, so that read fails like an unreadable file.
    unreadable: bool,
    /// The object stores the alternates files name: absolute and canonical when the joined path canonicalises, else
    /// as spelled (a store that is gone; on Linux `<file>/..` too, `resolve_store`).
    sources: Vec<PathBuf>,
    /// The device and inode of every folder on the path of every store (the store's own folder included), found with
    /// a stat that follows links: a store spelled through another path of the same folder (a macOS firmlink such as
    /// `/System/Volumes/Data/...`, a bind mount) is told from the spelling by identity.
    ids: HashSet<(u64, u64)>,
}

impl Alternates {
    /// Is `c` named by any candidate's alternates line (its own included)? A store lies inside `c` when `c` is the
    /// folder of one of its path components: by identity first, then by the spelled path.
    fn named(&self, c: &Cand) -> bool {
        let own = c.chain.last().map(|(_, dev, ino)| (*dev, *ino));
        own.is_some_and(|k| self.ids.contains(&k)) || self.sources.iter().any(|s| s.starts_with(&c.path))
    }

    /// Fill `ids` from `sources`. A path that does not exist, or that runs through a file, is skipped. A file at the
    /// end of a path is entered too: its identity is no folder's, so it can only keep a clone, never free one. Any
    /// other stat failure leaves the identity unknown, so every clone that checks 1 to 4 did not already keep is kept
    /// `unreadable`. The stat follows links, so each folder of the path of a store that is there, or of a gone store's
    /// spelled path, is matched by identity.
    fn identify(&mut self) {
        let mut seen: HashSet<PathBuf> = HashSet::new();
        for s in &self.sources {
            for a in s.ancestors() {
                if !seen.insert(a.to_path_buf()) {
                    break; // this folder and every one above it were done with an earlier store
                }
                match fs::metadata(a) {
                    Ok(m) => {
                        self.ids.insert((m.dev(), m.ino()));
                    }
                    Err(e) if not_found(&e) || e.kind() == std::io::ErrorKind::NotADirectory => {}
                    Err(_) => self.unreadable = true,
                }
            }
        }
    }
}

/// One candidate: a real directory at depth 1 or 2 of the job tmp holding a `.git` entry of any type.
struct Cand {
    /// Raw bytes of the path below the job tmp (`/` between the components): the sort key and the printed name.
    rel: Vec<u8>,
    /// The components below the canonical job tmp, one or two.
    comps: Vec<OsString>,
    path: PathBuf,
    /// The job tmp, the depth-1 folder and the candidate, each with the dev/ino it had when walked.
    chain: Vec<(PathBuf, u64, u64)>,
    /// The candidate's alternates file names at least one store: it depends on another object store.
    depends: bool,
}

/// One verdict: delete, or keep with the reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Delete,
    Keep(&'static str),
}

/// How one candidate ended in the run: the verdict, or a delete that failed part way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Delete,
    Keep(&'static str),
    Failed,
}

// ---------------------------------------------------------------- the run

fn run(a: &CleanArgs, limits: Limits, ql: QuarantineLimits, step: &dyn Fn(&Path)) -> Res<Run> {
    let mut lines: Vec<String> = Vec::new();
    // ---- refusals (exit 2): every check runs before anything is read for a verdict, let alone deleted
    let cfg = Config::load(&a.config).map_err(|e| halted(2, &lines, &format!("config unreadable ({e})")))?;
    let cleanup = cfg.cleanup();
    // the jobs root is required in each run (the run lock is taken on it); busy_minutes only with the job tmp part;
    // the two quarantine keys only with --quarantine
    let Some(jobs_root_text) = cleanup.jobs_root.as_deref() else {
        return refuse(&lines, "cleanup.jobs_root is missing from the config");
    };
    if a.job_tmp.is_some() && cleanup.busy_minutes.is_none() {
        return refuse(&lines, "cleanup.busy_minutes is missing from the config");
    }
    if a.quarantine {
        if cleanup.quarantine_dir.is_none() {
            return refuse(&lines, "cleanup.quarantine_dir is missing from the config");
        }
        if cleanup.quarantine_age_days.is_none() {
            return refuse(&lines, "cleanup.quarantine_age_days is missing from the config");
        }
    }
    let jobs_root = canonical_dir(&lines, "jobs root", Path::new(jobs_root_text))?;
    if jobs_root == Path::new("/") {
        return refuse(&lines, "jobs root may not be the filesystem root");
    }
    if inside_git_work_tree(&jobs_root) {
        return refuse(&lines, "jobs root is inside a git work tree");
    }
    // the lanes dir must be an existing real directory: never read as "no live lane"
    match fs::symlink_metadata(&a.lanes_dir) {
        Ok(m) if m.file_type().is_dir() => {}
        _ => return refuse(&lines, "lanes dir missing"),
    }
    let lanes_dir = a.lanes_dir.canonicalize().map_err(|_| halted(2, &lines, "lanes dir missing"))?;
    let lanes_cfg = Config::load(&a.lanes_config).map_err(|_| halted(2, &lines, "lanes config unreadable"))?;
    let cap = lanes_cfg.lane_count().min(999_999_999) as u32;
    let job_tmp = match &a.job_tmp {
        Some(given) => Some(job_tmp_shape(&lines, &jobs_root, given)?),
        None => None,
    };
    let mut record_roots: Vec<PathBuf> = vec![jobs_root.clone(), lanes_dir.clone()];
    let mut local_roots: Vec<PathBuf> = vec![jobs_root.clone()];
    let mut qdir: Option<PathBuf> = None;
    if let Some(q) = cleanup.quarantine_dir.as_deref() {
        let q = canonical_dir(&lines, "quarantine dir", Path::new(q))?;
        // judged like the jobs root, but only when --quarantine walks it; a job-tmp-only run reads the key as before
        if a.quarantine {
            if q == Path::new("/") {
                return refuse(&lines, "quarantine dir may not be the filesystem root");
            }
            if inside_git_work_tree(&q) {
                return refuse(&lines, "quarantine dir is inside a git work tree");
            }
            // whole path components of the canonical paths: neither may equal or lie inside the other
            if q.starts_with(&jobs_root) || jobs_root.starts_with(&q) {
                return refuse(&lines, "jobs root and quarantine dir nest");
            }
        }
        record_roots.push(q.clone());
        local_roots.push(q.clone());
        qdir = Some(q);
    }
    let out_dir = canonical_dir(&lines, "the temp folder", &std::env::temp_dir())?;
    if out_dir.starts_with(&jobs_root) {
        return refuse(&lines, "the temp folder lies inside the jobs root");
    }
    local_roots.push(out_dir.clone());
    for t in ["/tmp", "/private/tmp"] {
        if let Ok(c) = Path::new(t).canonicalize() {
            local_roots.push(c);
        }
    }
    if let Some(r) = &a.record {
        // the record lies outside the roots (its folder resolved), and its folder exists
        let placed = r.parent().and_then(|p| p.canonicalize().ok()).filter(|pc| !record_roots.iter().any(|root| pc.starts_with(root)));
        if placed.is_none() {
            return refuse(&lines, "record must lie outside the roots, in an existing folder");
        }
    }
    // ---- the run lock (no lock file): a second run is busy and deletes nothing
    let _lock = RunLock::take(&jobs_root).map_err(|_| Halt(3, "busy".to_string(), Vec::new()))?;
    // ---- the record is opened before any delete; a file that cannot be opened (or of a refused kind) refuses the run
    let mut record: Option<File> = None;
    if let Some(r) = &a.record {
        record = Some(open_record(r).map_err(|_| halted(2, &lines, "record cannot be opened"))?);
    }
    // ---- the live set, then the walk (read only, complete before the first verdict)
    let live = read_live(&lanes_dir, cap).map_err(|_| Halt(3, "lanes unreadable".to_string(), Vec::new()))?;
    // the top-level names of the quarantine dir, in byte order, read before the first verdict of either part
    let qtops: Vec<OsString> = match (&qdir, a.quarantine) {
        (Some(q), true) => sorted_names(q).map_err(|_| halted(3, &lines, "the quarantine dir cannot be read; nothing was deleted"))?,
        _ => Vec::new(),
    };
    let mut delete = 0usize;
    let mut kept = 0usize;
    let mut failed = 0usize;
    let mut freed = 0u64;
    // ---- part 1: the job tmp, one line per candidate, in byte order of the rel path
    if let Some(job_tmp) = &job_tmp {
        let busy_minutes = cleanup.busy_minutes.unwrap_or(0); // refused above when the part runs without it
        let mut cands = walk_job_tmp(&lines, job_tmp, limits.job_tmp_visited)?;
        let mut alt = Alternates { unreadable: false, sources: Vec::new(), ids: HashSet::new() };
        for c in &mut cands {
            match read_alternates(c, limits.link_visited) {
                Ok(list) => {
                    c.depends = !list.is_empty();
                    alt.sources.extend(list);
                }
                Err(()) => alt.unreadable = true,
            }
        }
        // every repo folder under the job tmp, at any depth (the scan enters no link and reads no `.git` file), a
        // nested one inside a kept clone, a bare repo or a `.git` folder included: a borrower below depth 2 is not a
        // candidate, and the clone it borrows from must stay. An incomplete scan keeps every clone that checks 1 to
        // 4 did not already keep.
        match scan_alternates(job_tmp, limits.job_tmp_visited, limits.link_visited) {
            Ok(list) => alt.sources.extend(list),
            Err(()) => alt.unreadable = true,
        }
        alt.identify();
        let x = Ctx { busy_minutes, now_ms: a.ts_ms, only: a.only.clone(), local_roots, alt, limits, out_dir };
        for c in &cands {
            if !a.only.is_empty() && !a.only.iter().any(|o| o.as_bytes() == c.comps[0].as_bytes()) {
                continue; // --only limits the run to the depth-1 entries it names
            }
            let name = shown(&c.rel);
            let (verdict, bytes) = judge(c, &x, &live, true);
            let mut outcome = match verdict {
                Delete => Outcome::Delete,
                Keep(r) => Outcome::Keep(r),
            };
            if outcome == Outcome::Delete && a.apply {
                step(&c.path); // the TEST SEAM: after the verdict, before the pre-delete re-check
                let live_now = read_live(&lanes_dir, cap).map_err(|_| halted(3, &lines, "lanes unreadable"))?;
                // the pre-delete re-check, in order: the live set (and the live names), the verdict again, the dev/ino chain
                let hit = live_hit(c, &live_now, limits.inner_visited);
                if hit == Ok(true) {
                    outcome = Outcome::Keep(LIVE_LANE);
                } else if hit.is_err() || judge(c, &x, &live_now, false).0 != Delete || !chain_ok(&c.chain) {
                    outcome = Outcome::Keep("changed");
                } else {
                    // the thread guard runs right before THIS delete, after the lane re-read (the delete changes the
                    // process working directory); a run that tries no delete never calls it
                    if refuse_unless_single_thread().is_err() {
                        return cannot(&lines, "a delete needs a process with one thread (the delete changes the process working folder); nothing more was deleted");
                    }
                    if delete_cand(job_tmp, &c.comps).is_err() {
                        outcome = Outcome::Failed;
                    }
                }
            }
            let word = match outcome {
                Outcome::Failed => "failed".to_string(),
                Outcome::Delete if !a.apply => "would-delete".to_string(),
                Outcome::Delete => "deleted".to_string(),
                Outcome::Keep(r) => format!("keep {r}"),
            };
            let line = format!("item scratch clone {name} bytes={bytes} {word}");
            emit(&mut lines, &mut record, &line)?;
            match outcome {
                Outcome::Delete => {
                    delete += 1;
                    freed = freed.saturating_add(bytes);
                }
                Outcome::Failed => failed += 1,
                Outcome::Keep(_) => kept += 1,
            }
        }
    }
    // ---- part 2: the quarantine dir, after the job tmp lines; --only does not limit it
    if let (Some(qdir), true) = (&qdir, a.quarantine) {
        let home = ql.home_dev.unwrap_or_else(|| fs::symlink_metadata(qdir).map_or(0, |m| m.dev()));
        let mut q = Quarantine {
            a,
            qdir,
            home,
            age_days: cleanup.quarantine_age_days.unwrap_or(0), // refused above when missing
            lanes_dir: &lanes_dir,
            cap,
            limits: ql,
            step,
            live: &live,
            lines: &mut lines,
            record: &mut record,
        };
        let t = quarantine_run(&mut q, &qtops)?;
        delete += t.delete;
        kept += t.kept;
        failed += t.failed;
        freed = freed.saturating_add(t.freed);
    }
    // the free space of the job tmp when it is given, else that of the quarantine dir
    let free = match (&job_tmp, &qdir) {
        (Some(j), _) => lane::free_bytes(j).unwrap_or(0),
        (None, Some(q)) if a.quarantine => lane::free_bytes(q).unwrap_or(0),
        _ => 0,
    };
    let mode = if a.apply { "apply" } else { "dry-run" };
    let total = format!("total mode={mode} delete={delete} kept={kept} failed={failed} bytes={freed} free_bytes={free}");
    emit(&mut lines, &mut record, &total)?;
    Ok(Run { code: if failed > 0 { 3 } else { 0 }, lines, stderr: None })
}

/// One line of the run: collected (stdout is written when the run ends, with the lines collected so far if it stops),
/// and under `--apply` appended to the record right away: a line is printed only after its append was tried. A failed
/// append stops the run at once (exit 3, earlier deletes stand, later items are not handled); the line whose append
/// failed is printed but is not in the record.
fn emit(lines: &mut Vec<String>, record: &mut Option<File>, line: &str) -> Res<()> {
    lines.push(line.to_string());
    if let Some(f) = record {
        let written = f.write_all(line.as_bytes()).and_then(|_| f.write_all(b"\n")).is_ok();
        if !written {
            return cannot(lines, "record append failed");
        }
    }
    Ok(())
}

/// Delete one entry through the engine's no-follow delete path: the canonical root is entered by its path, each
/// folder below it by a chdir verified against its no-follow stat. The working directory is restored when that is
/// possible (a failed restore is ignored).
fn delete_cand(root: &Path, comps: &[OsString]) -> Result<(), ()> {
    let saved = std::env::current_dir().map_err(|_| ())?;
    let (last, mids) = comps.split_last().ok_or(())?;
    let walked = walk_and_delete(root, mids, last);
    let _ = std::env::set_current_dir(&saved);
    walked.map_err(|_| ())
}

// ---------------------------------------------------------------- the quarantine part (--quarantine)

/// What the two parts of a run count.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Tally {
    delete: usize,
    kept: usize,
    failed: usize,
    freed: u64,
}

impl Tally {
    fn count(&mut self, outcome: Outcome, bytes: u64) {
        match outcome {
            Outcome::Delete => {
                self.delete += 1;
                self.freed = self.freed.saturating_add(bytes);
            }
            Outcome::Failed => self.failed += 1,
            Outcome::Keep(_) => self.kept += 1,
        }
    }
}

/// The item word of an outcome.
fn word_of(outcome: Outcome, apply: bool) -> String {
    match outcome {
        Outcome::Failed => "failed".to_string(),
        Outcome::Delete if !apply => "would-delete".to_string(),
        Outcome::Delete => "deleted".to_string(),
        Outcome::Keep(r) => format!("keep {r}"),
    }
}

/// A link's own identity (a chain of one, the link itself): it is a link still, with the dev/ino it had when the
/// run listed it.
fn same_link(top: &(PathBuf, u64, u64)) -> bool {
    fs::symlink_metadata(&top.0).is_ok_and(|m| m.file_type().is_symlink() && m.dev() == top.1 && m.ino() == top.2)
}

/// The components of a chain: the name of each of its folders, below the quarantine dir.
fn chain_ids(chain: &[(PathBuf, u64, u64)]) -> Vec<OsString> {
    chain.iter().map(|(p, _, _)| p.file_name().unwrap_or_default().to_os_string()).collect()
}

/// The rel path of components below the quarantine dir, as bytes (`/` between them).
fn join_rel(comps: &[OsString]) -> Vec<u8> {
    let mut rel = Vec::new();
    for (i, c) in comps.iter().enumerate() {
        if i > 0 {
            rel.push(b'/');
        }
        rel.extend_from_slice(c.as_bytes());
    }
    rel
}

/// Everything the quarantine part of one run shares.
struct Quarantine<'a> {
    a: &'a CleanArgs,
    /// The canonical quarantine dir.
    qdir: &'a Path,
    /// The device every device check compares against (that of the quarantine dir, or the test-only `home_dev`).
    home: u64,
    /// `cleanup.quarantine_age_days`: an entry is old `age_days` days after the date in its name.
    age_days: u64,
    lanes_dir: &'a Path,
    /// The bound of the lane record names.
    cap: u32,
    limits: QuarantineLimits,
    step: &'a dyn Fn(&Path),
    /// The live ticket names read at the start of the run.
    live: &'a [String],
    lines: &'a mut Vec<String>,
    record: &'a mut Option<File>,
}

/// Milliseconds after the epoch at 00:00:00 UTC of the civil date `y`-`m`-`d` (Howard Hinnant's `days_from_civil`).
fn date_ms(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    (era * 146_097 + doe - 719_468) * 86_400_000
}

/// The civil year of the moment `ms` after the epoch.
fn year_of(ms: u64) -> i64 {
    // `civil_from_days`, the year alone
    let days = (ms / 86_400_000) as i64 + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    y + i64::from(mp < 10)
}

/// Exactly eight lowercase hex digits.
fn is_h8(b: &[u8]) -> bool {
    b.len() == 8 && b.iter().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c))
}

/// The date in the name of a session entry, as milliseconds after the epoch at 00:00:00 UTC (None for a name of
/// another shape): `session-<h8>-job(dir|tmp)-<date>`, `orch-<h8>-(job)?tmp-<date>`, `orch-sa-checks-<date>`,
/// `old-orch-(chats|tmp|jobtmp)-(<h8>-)?<date>`, where `<h8>` is eight lowercase hex digits and `<date>` is a real
/// calendar day (`YYYYMMDD`) of a year from 2020 to `max_year`.
fn session_date(name: &[u8], max_year: i64) -> Option<i64> {
    let p: Vec<&[u8]> = name.split(|b| *b == b'-').collect();
    let eq = |i: usize, w: &[u8]| p.get(i).is_some_and(|x| *x == w);
    let in_ = |i: usize, words: &[&[u8]]| p.get(i).is_some_and(|x| words.contains(x));
    let four = p.len() == 4 && ((eq(0, b"session") && is_h8(p[1]) && in_(2, &[b"jobdir", b"jobtmp"])) || (eq(0, b"orch") && is_h8(p[1]) && in_(2, &[b"tmp", b"jobtmp"])) || (eq(0, b"orch") && eq(1, b"sa") && eq(2, b"checks")));
    let five = (p.len() == 4 || p.len() == 5) && eq(0, b"old") && eq(1, b"orch") && in_(2, &[b"chats", b"tmp", b"jobtmp"]) && (p.len() == 4 || is_h8(p[3]));
    // both shapes end in the date
    let date: &[u8] = if four || five { p[p.len() - 1] } else { return None };
    if date.len() != 8 || !date.iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> i64 { date[r].iter().fold(0, |n, b| n * 10 + i64::from(b - b'0')) };
    let (y, m, d) = (num(0..4), num(4..6), num(6..8));
    if y < 2020 || y > max_year || !(1..=12).contains(&m) {
        return None;
    }
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let last = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][(m - 1) as usize];
    (1..=last).contains(&d).then(|| date_ms(y, m as u32, d as u32))
}

/// The entry names of `dir` in byte order. A dir that is gone holds none; any other read failure is an error.
fn sorted_names(dir: &Path) -> Result<Vec<OsString>, ()> {
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if not_found(&e) => return Ok(Vec::new()),
        Err(_) => return Err(()),
    };
    let mut names: Vec<OsString> = Vec::new();
    for ent in rd {
        names.push(ent.map_err(|_| ())?.file_name());
    }
    names.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    Ok(names)
}

/// The bytes of one small regular file, opened without following a link and without blocking (a fifo does not block
/// the open). `Ok(None)`: there is no such file. `Err(())`: it cannot be opened or read, is no regular file (a
/// folder, a fifo) or is over the cap.
fn read_small(p: &Path) -> Result<Option<Vec<u8>>, ()> {
    let mut f = match OpenOptions::new().read(true).custom_flags(OPEN_NOFOLLOW_NONBLOCK).open(p) {
        Ok(f) => f,
        Err(e) if not_found(&e) || e.kind() == std::io::ErrorKind::NotADirectory => return Ok(None),
        Err(_) => return Err(()),
    };
    if !f.metadata().map_err(|_| ())?.is_file() {
        return Err(());
    }
    let mut buf = Vec::new();
    (&mut f).take(GITFILE_CAP as u64 + 1).read_to_end(&mut buf).map_err(|_| ())?;
    if buf.len() > GITFILE_CAP {
        return Err(());
    }
    Ok(Some(buf))
}

/// The bytes of the path one line names, as git trims it: nothing at the start, and space, tab, carriage return and
/// line feed at the end.
fn rtrim(buf: &[u8]) -> &[u8] {
    let end = buf.iter().rposition(|b| !b.is_ascii_whitespace()).map_or(0, |i| i + 1);
    &buf[..end]
}

/// The path a `.git` file names: the `gitdir: ` line, as bytes (the rest of that line, trimmed as git trims it). An
/// empty line and a comment line come before it; any other first line, no such line, or an empty path is None: the
/// file cannot be read as a gitfile.
fn gitfile_path(buf: &[u8]) -> Option<Vec<u8>> {
    for line in buf.split(|b| *b == b'\n') {
        if line.is_empty() || line[0] == b'#' {
            continue;
        }
        let path = rtrim(line.strip_prefix(b"gitdir: ")?);
        return (!path.is_empty()).then(|| path.to_vec());
    }
    None
}

/// The `worktrees/<name>/gitdir` records of the git dir `gitdir` (a `.git` folder or a bare repo): the name of each
/// work tree and the bytes of its record, in byte order of the names. Each is taken from
/// `<git dir>/worktrees/<name>` when it is relative. No `worktrees` folder names none. A folder that cannot be read,
/// a record that cannot be read, is no regular file or is empty is an error.
fn worktree_records(gitdir: &Path) -> Result<Vec<(OsString, Vec<u8>)>, ()> {
    let wt = gitdir.join("worktrees");
    let names = sorted_names(&wt)?;
    let mut out = Vec::new();
    for name in names {
        if let Some(buf) = read_small(&wt.join(&name).join("gitdir"))? {
            let path = rtrim(&buf);
            if path.is_empty() {
                return Err(());
            }
            out.push((name, path.to_vec()));
        }
    }
    Ok(out)
}

/// Does the path `raw` (absolute, or taken from `base`), resolved, lie outside the entry `real_entry` and exist?
/// The target is canonicalised (`..` and links resolved) and compared by whole path components, not by a textual
/// prefix of the spelling. A canonicalisation that finds nothing: the target is gone (`Ok(false)`). Any other
/// canonicalisation failure is an error.
fn target_outside(base: &Path, raw: &[u8], real_entry: &Path) -> Result<bool, ()> {
    let raw = Path::new(OsStr::from_bytes(raw));
    let full = if raw.is_absolute() { raw.to_path_buf() } else { base.join(raw) };
    match full.canonicalize() {
        Ok(real) => Ok(!real.starts_with(real_entry)),
        Err(e) if not_found(&e) => Ok(false),
        Err(_) => Err(()),
    }
}

/// A real directory that is build output: a folder named `node_modules`, or one named `target` holding the cargo
/// cache tag.
fn build_folder(p: &Path, name: &[u8]) -> bool {
    name == b"node_modules" || (name == b"target" && cache_tag_ok(&p.join(CACHEDIR_TAG)))
}

/// Does any name of `names` equal `want`, without regard to ASCII case?
fn has_ci(names: &[OsString], want: &[u8]) -> bool {
    names.iter().any(|n| n.as_bytes().eq_ignore_ascii_case(want))
}

/// What the keep walk of one old entry found.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct KeepWalk {
    /// The reason the entry is kept: `linked-worktree`, `live-lane`, `unreadable` or `other-device`; `None` when no
    /// keep applies.
    pub reason: Option<&'static str>,
    /// The linking repos of the entry: their paths below the entry top (empty for the top itself), byte-sorted.
    pub linking: Vec<Vec<u8>>,
    /// The name of every entry the walk reached, sorted: the pre-delete re-check tests them against the live set
    /// read again.
    pub names: Vec<Vec<u8>>,
}

fn kept_only(reason: &'static str) -> KeepWalk {
    KeepWalk { reason: Some(reason), linking: Vec::new(), names: Vec::new() }
}

/// The keep walk of one old session entry (a real directory): no-follow, on device `home`, looking for (a) a link to
/// a work tree outside the entry, (b) a live ticket name, and for whatever cannot be judged (c: a read, stat or open
/// that fails other than not-found, a `.git` file without a parseable `gitdir:` line, a canonicalisation that fails
/// other than not-found, the depth limit, the entry limit; d: a folder on another device). The walk enters neither a
/// `.git` directory nor a bare repo (of those it reads only the `worktrees/<name>/gitdir` records) nor build output,
/// and what it does not enter does not count toward the limits. A limit or a keep reached inside this entry keeps
/// THIS entry; the caller goes on with the next.
pub fn keep_walk(entry: &Path, home: u64, live: &[String], depth_limit: usize, entry_limit: usize) -> KeepWalk {
    let mut names: Vec<Vec<u8>> = Vec::new();
    let mut linking: Vec<Vec<u8>> = Vec::new();
    let mut live_hit = false;
    let mut visited = 0usize;
    let Ok(real_entry) = entry.canonicalize() else { return kept_only(UNREADABLE) };
    // the entry's own name is tested like the name of any entry in it
    if let Some(top) = entry.file_name() {
        if !live.is_empty() && names_live(top, live) {
            live_hit = true;
        }
        names.push(top.as_bytes().to_vec());
    }
    // (the folder, its depth below the entry top, its path below the entry top as bytes)
    let mut stack: Vec<(PathBuf, usize, Vec<u8>)> = vec![(entry.to_path_buf(), 0, Vec::new())];
    while let Some((dir, depth, rel)) = stack.pop() {
        let kids = match sorted_names(&dir) {
            Ok(k) => k,
            Err(()) => return kept_only(UNREADABLE),
        };
        if kids.is_empty() {
            continue;
        }
        // a bare repo: an entry named `HEAD` and one named `objects` or `commondir`, each of any type, and no `.git`
        let bare = !has_ci(&kids, b".git") && has_ci(&kids, b"HEAD") && (has_ci(&kids, b"objects") || has_ci(&kids, b"commondir"));
        if bare {
            for (wt, record) in match worktree_records(&dir) {
                Ok(r) => r,
                Err(()) => return kept_only(UNREADABLE),
            } {
                match target_outside(&dir.join("worktrees").join(wt), &record, &real_entry) {
                    Ok(true) => linking.push(rel.clone()),
                    Ok(false) => {}
                    Err(()) => return kept_only(UNREADABLE),
                }
            }
            continue;
        }
        // the depth limit: a folder at the limit that holds any entry, a `.git` entry included
        if depth >= depth_limit {
            return kept_only(UNREADABLE);
        }
        for name in kids {
            visited += 1;
            if visited > entry_limit {
                return kept_only(UNREADABLE);
            }
            let p = dir.join(&name);
            let meta = match fs::symlink_metadata(&p) {
                Ok(m) => m,
                Err(e) if not_found(&e) => continue, // gone since the listing: nothing to judge
                Err(_) => return kept_only(UNREADABLE),
            };
            let raw = name.as_bytes();
            names.push(raw.to_vec());
            // keep (d): a folder on another device, a `.git` folder included
            let real_dir = meta.is_dir() && !meta.file_type().is_symlink();
            if real_dir && meta.dev() != home {
                return kept_only(OTHER_DEVICE);
            }
            // keep (b): the name of any entry, a file or a link included
            if !live.is_empty() && names_live(&name, live) {
                live_hit = true;
            }
            // keep (a): what the repo named `.git` (any ASCII case) links to
            if raw.eq_ignore_ascii_case(b".git") {
                let mut targets: Vec<(PathBuf, Vec<u8>)> = Vec::new();
                let link = meta.file_type().is_symlink();
                if meta.is_dir() && !link {
                    for (wt, record) in match worktree_records(&p) {
                        Ok(r) => r,
                        Err(()) => return kept_only(UNREADABLE),
                    } {
                        targets.push((p.join("worktrees").join(wt), record));
                    }
                } else if link {
                    match p.canonicalize() {
                        Ok(real) => {
                            if !real.starts_with(&real_entry) {
                                linking.push(rel.clone());
                            }
                        }
                        Err(e) if not_found(&e) => {} // its target is gone
                        Err(_) => return kept_only(UNREADABLE),
                    }
                    continue;
                } else if meta.is_file() {
                    match read_small(&p) {
                        Ok(Some(buf)) => match gitfile_path(&buf) {
                            Some(path) => targets.push((dir.clone(), path)),
                            None => return kept_only(UNREADABLE),
                        },
                        _ => return kept_only(UNREADABLE),
                    }
                } else {
                    return kept_only(UNREADABLE); // a fifo, a socket: no gitfile and no folder
                }
                for (base, target) in targets {
                    match target_outside(&base, &target, &real_entry) {
                        Ok(true) => linking.push(rel.clone()),
                        Ok(false) => {}
                        Err(()) => return kept_only(UNREADABLE),
                    }
                }
                continue;
            }
            if real_dir {
                if build_folder(&p, raw) {
                    continue; // build output is not entered by this walk (the size walk measures it)
                }
                let mut below = rel.clone();
                if !below.is_empty() {
                    below.push(b'/');
                }
                below.extend_from_slice(raw);
                stack.push((p, depth + 1, below));
            }
        }
    }
    names.sort();
    names.dedup();
    linking.sort();
    linking.dedup();
    let reason = if !linking.is_empty() { Some(LINKED_WORKTREE) } else if live_hit { Some(LIVE_LANE) } else { None };
    KeepWalk { reason, linking, names }
}

/// The allocated size (blocks times 512) of the entries below `root`: no-follow, on device `home`, entering each
/// folder (a `.git` folder, a bare repo and build output included). `Some(reason)` keeps the whole item: a read or
/// stat that fails other than not-found (`unreadable`), a folder on another device (`other-device`), so the
/// recursive delete meets no folder it cannot read and no mount part way. `None` past the cap: the verdict is
/// unchanged and the bytes are a lower bound.
fn size_walk(root: &Path, home: u64, cap: usize) -> (u64, Option<&'static str>) {
    let mut bytes = 0u64;
    let mut visited = 0usize;
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let rd = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) if not_found(&e) => continue, // gone since its parent was read
            Err(_) => return (bytes, Some(UNREADABLE)),
        };
        for ent in rd {
            let ent = match ent {
                Ok(e) => e,
                Err(_) => return (bytes, Some(UNREADABLE)),
            };
            visited += 1;
            if visited > cap {
                return (bytes, None); // a lower bound; the verdict is not the size walk's to change
            }
            let p = dir.join(ent.file_name());
            let meta = match fs::symlink_metadata(&p) {
                Ok(m) => m,
                Err(e) if not_found(&e) => continue,
                Err(_) => return (bytes, Some(UNREADABLE)),
            };
            bytes = bytes.saturating_add(meta.blocks().saturating_mul(512));
            if meta.is_dir() && !meta.file_type().is_symlink() {
                if meta.dev() != home {
                    return (bytes, Some(OTHER_DEVICE));
                }
                stack.push(p);
            }
        }
    }
    (bytes, None)
}

/// A folder on the way to an item, with the dev/ino it had when walked (the item itself is the last).
type Chain = Vec<(PathBuf, u64, u64)>;

/// One build-output match of the walk of a top-level entry: the kind, its path below the quarantine dir as bytes,
/// and the chain of the entry top and each folder on the way down to the match (the last is the match itself).
struct BMatch {
    kind: &'static str,
    rel: Vec<u8>,
    chain: Chain,
}

/// What the build-output walk of one top-level entry came to.
enum BScan {
    Found(Vec<BMatch>),
    /// A cap of the walk was passed: none of that entry's build output is deleted.
    OverCap,
}

/// The build-output walk of one top-level entry of the quarantine dir (a real directory): no-follow, on device
/// `home`, a match at most `MAX_BUILD_DEPTH` levels below the quarantine dir, into no folder named `.git` (the
/// name matched in any ASCII case), no link and no folder named by a live ticket, and with no descent into a
/// match. A match is a real directory `node_modules`, or one named `target` holding the cargo cache tag. A folder
/// on another device is not entered; a match on another device is still listed (the item line keeps it). A folder
/// that cannot be read is not entered (what is under it stays, and no line names it). The caps count per top-level
/// entry; the matches come back in byte order of their rel path.
fn build_scan(top: &Path, top_meta: &fs::Metadata, home: u64, live: &[String], ql: &QuarantineLimits) -> BScan {
    let top_name = top.file_name().unwrap_or_default().to_os_string();
    let top_chain: Chain = vec![(top.to_path_buf(), top_meta.dev(), top_meta.ino())];
    let mut found: Vec<BMatch> = Vec::new();
    let mut visited = 0usize;
    let push = |found: &mut Vec<BMatch>, kind: &'static str, chain: &Chain| {
        found.push(BMatch { kind, rel: join_rel(&chain_ids(chain)), chain: chain.to_vec() });
    };
    let enter = |p: &Path, meta: &fs::Metadata| {
        let name = p.file_name().unwrap_or_default();
        meta.dev() == home && !name.as_bytes().eq_ignore_ascii_case(b".git") && (live.is_empty() || !names_live(name, live))
    };
    // the top-level entry itself may be a match (depth 1): its own device is the match's
    let kind = build_folder(top, top_name.as_bytes()).then(|| kind_of(top_name.as_bytes()));
    match kind {
        Some(kind) => push(&mut found, kind, &top_chain),
        None if enter(top, top_meta) => {
            // (the folder, the depth of its entries below the quarantine dir, the chain)
            let mut stack: Vec<(PathBuf, usize, Chain)> = vec![(top.to_path_buf(), 2, top_chain)];
            while let Some((dir, depth, chain)) = stack.pop() {
                if depth > MAX_BUILD_DEPTH {
                    continue; // its entries would lie deeper than a match may
                }
                let Ok(kids) = sorted_names(&dir) else { continue };
                for name in kids {
                    visited += 1;
                    if visited > ql.build_visited {
                        return BScan::OverCap;
                    }
                    let p = dir.join(&name);
                    let Ok(meta) = fs::symlink_metadata(&p) else { continue };
                    if !meta.is_dir() || meta.file_type().is_symlink() {
                        continue; // a file, or a link named target or node_modules
                    }
                    let mut chain_below = chain.clone();
                    chain_below.push((p.clone(), meta.dev(), meta.ino()));
                    let matched = build_folder(&p, name.as_bytes());
                    if matched && found.len() >= ql.build_matches {
                        return BScan::OverCap;
                    }
                    if matched {
                        push(&mut found, kind_of(name.as_bytes()), &chain_below);
                        continue; // no descent into a match
                    }
                    if enter(&p, &meta) {
                        stack.push((p, depth + 1, chain_below));
                    }
                }
            }
        }
        None => {}
    }
    found.sort_by(|a, b| a.rel.cmp(&b.rel));
    BScan::Found(found)
}

/// The item word of a build-output folder.
fn kind_of(name: &[u8]) -> &'static str {
    if name == b"node_modules" {
        "node_modules"
    } else {
        "target"
    }
}

/// The quarantine part of the run: the job tmp lines are printed already. Top-level entries are handled in byte
/// order of their names, and the build-output matches inside one entry in byte order of their rel path.
fn quarantine_run(q: &mut Quarantine, qtops: &[OsString]) -> Res<Tally> {
    let mut t = Tally::default();
    let window = q.age_days.saturating_mul(86_400_000);
    let max_year = year_of(q.a.ts_ms) + 1;
    for name in qtops {
        let raw = name.as_bytes();
        if raw.first().is_some_and(|b| *b == b'.' || *b == b'@') {
            continue; // put's shelf, bw retire staging: not entered, not listed
        }
        let path = q.qdir.join(name);
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => continue, // gone since the listing: nothing to judge
        };
        let link = meta.file_type().is_symlink();
        let real_dir = meta.is_dir() && !link;
        // ---- the entry line (a top-level real directory or link whose full name is a session shape). `selected`:
        // an old entry handled whole in this run, kept, deleted or failed: its build output is not walked again.
        let mut selected = false;
        if let Some(date) = session_date(raw, max_year).filter(|_| real_dir || link) {
            if q.a.ts_ms.saturating_sub(date as u64) < window {
                q.emit(format!("item quarantine entry {} bytes=0 keep young", shown(raw)))?;
                t.kept += 1;
            } else if link {
                // an old link: unlinked as the link only, its target untouched
                let outcome = if names_live(name, q.live) {
                    Outcome::Keep(LIVE_LANE)
                } else {
                    let top = (path.clone(), meta.dev(), meta.ino());
                    q.delete_item(&path, &[top], std::slice::from_ref(name))?
                };
                q.emit(format!("item quarantine entry {} bytes=0 {}", shown(raw), word_of(outcome, q.a.apply)))?;
                t.count(outcome, 0);
                selected = true;
            } else {
                selected = true;
                let (bytes, outcome, linking) = q.entry(&path, &meta)?;
                if let Outcome::Keep(reason) = outcome {
                    q.emit(format!("item quarantine entry {} bytes={bytes} keep {reason}", shown(raw)))?;
                    t.kept += 1;
                    if reason == LINKED_WORKTREE {
                        for repo in linking {
                            let mut rel = raw.to_vec();
                            if !repo.is_empty() {
                                rel.push(b'/');
                                rel.extend_from_slice(&repo);
                            }
                            q.emit(format!("repo {} keep {LINKED_WORKTREE}", shown(&rel)))?;
                        }
                    }
                } else {
                    q.emit(format!("item quarantine entry {} bytes={bytes} {}", shown(raw), word_of(outcome, q.a.apply)))?;
                    t.count(outcome, bytes);
                }
            }
        }
        // ---- the build output of this entry (criterion 5): not inside an old entry handled whole in this run
        if real_dir && !selected {
            q.build(&path, &meta, raw, &mut t)?;
        }
    }
    Ok(t)
}

impl Quarantine<'_> {
    /// One line of the run: collected, and under `--apply` appended to the record (a failed append stops the run).
    fn emit(&mut self, line: String) -> Res<()> {
        emit(self.lines, self.record, &line)
    }

    /// One old session entry (a real directory): keep (d) for its top, the size walk (which can keep the whole
    /// entry), the keep walk, and under `--apply` the pre-delete re-check and the delete. Comes back with the bytes
    /// of its line, the outcome, and the linking repos of an entry kept `linked-worktree`.
    fn entry(&mut self, path: &Path, meta: &fs::Metadata) -> Res<(u64, Outcome, Vec<Vec<u8>>)> {
        // a mount at the entry top (its no-follow stat): the entry is not walked
        if meta.dev() != self.home {
            return Ok((0, Outcome::Keep(OTHER_DEVICE), Vec::new()));
        }
        let (bytes, sized) = size_walk(path, self.home, self.limits.size_visited);
        if let Some(reason) = sized {
            return Ok((bytes, Outcome::Keep(reason), Vec::new()));
        }
        let walk = keep_walk(path, self.home, self.live, self.limits.entry_depth, self.limits.entry_visited);
        match walk.reason {
            Some(LINKED_WORKTREE) => Ok((bytes, Outcome::Keep(LINKED_WORKTREE), walk.linking)),
            Some(reason) => Ok((bytes, Outcome::Keep(reason), Vec::new())),
            None => {
                let names: Vec<OsString> = walk.names.iter().map(|n| os(n)).collect();
                let top = (path.to_path_buf(), meta.dev(), meta.ino());
                let outcome = self.delete_item(path, &[top], &names)?;
                Ok((bytes, outcome, Vec::new()))
            }
        }
    }

    /// The pre-delete re-check and the delete of one item whose first verdict is a delete (part 1's frame): the TEST
    /// SEAM step, the live set read again (a read error stops the run), each name the walk recorded tested again
    /// (`keep live-lane`), the item's identity by a no-follow stat (`keep changed`), the thread guard, the delete
    /// through the engine's no-follow path. A dry run deletes nothing and re-checks nothing.
    fn delete_item(&mut self, path: &Path, chain: &[(PathBuf, u64, u64)], names: &[OsString]) -> Res<Outcome> {
        if !self.a.apply {
            return Ok(Outcome::Delete);
        }
        (self.step)(path); // the TEST SEAM: after the verdict, before the pre-delete re-check
        let live_now = read_live(self.lanes_dir, self.cap).map_err(|_| halted(3, self.lines, "lanes unreadable"))?;
        if names.iter().any(|n| names_live(n, &live_now)) {
            return Ok(Outcome::Keep(LIVE_LANE));
        }
        if !chain_ok(chain) && !chain.last().is_some_and(same_link) {
            return Ok(Outcome::Keep("changed"));
        }
        // the thread guard runs right before THIS delete (the delete changes the process working directory)
        if refuse_unless_single_thread().is_err() {
            return cannot(self.lines, "a delete needs a process with one thread (the delete changes the process working folder); nothing more was deleted");
        }
        Ok(if delete_cand(self.qdir, &chain_ids(chain)).is_err() { Outcome::Failed } else { Outcome::Delete })
    }

    /// The build output of one top-level entry (a real directory) that is no whole delete of this run and no old
    /// entry kept by a keep: one line per match, in byte order of the rel path.
    fn build(&mut self, top: &Path, top_meta: &fs::Metadata, top_raw: &[u8], t: &mut Tally) -> Res<()> {
        let matches = match build_scan(top, top_meta, self.home, self.live, &self.limits) {
            BScan::Found(m) => m,
            BScan::OverCap => {
                // none of this entry's build output is deleted; the whole-entry deletes above stand
                self.emit(format!("item quarantine build-output {} bytes=0 keep over-cap", shown(top_raw)))?;
                t.kept += 1;
                return Ok(());
            }
        };
        for m in matches {
            let rel = shown(&m.rel);
            let kept = |reason: &str, bytes: u64| format!("item quarantine {} {rel} bytes={bytes} keep {reason}", m.kind);
            let (p, dev) = m.chain.last().map_or((PathBuf::new(), 0), |(p, d, _)| (p.clone(), *d));
            if dev != self.home {
                self.emit(kept(OTHER_DEVICE, 0))?;
                t.kept += 1;
                continue;
            }
            let (bytes, sized) = size_walk(&p, self.home, self.limits.size_visited);
            if let Some(reason) = sized {
                self.emit(kept(reason, bytes))?;
                t.kept += 1;
                continue;
            }
            let names = chain_ids(&m.chain);
            if names.iter().any(|c| names_live(c, self.live)) {
                self.emit(kept(LIVE_LANE, bytes))?;
                t.kept += 1;
                continue;
            }
            let outcome = self.delete_item(&p, &m.chain, &names)?;
            self.emit(format!("item quarantine {} {rel} bytes={bytes} {}", m.kind, word_of(outcome, self.a.apply)))?;
            t.count(outcome, bytes);
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- the walk

/// Walk the job tmp: no-follow, same device, depth 1 and 2, never into a candidate. An entry whose stat fails is
/// skipped (it is not a candidate and stays); an error reading the job tmp listing itself stops the run (exit 3), and
/// so does the visited cap (nothing deleted). The candidates come back in byte order of their rel path.
fn walk_job_tmp(lines: &[String], job_tmp: &Path, cap: usize) -> Res<Vec<Cand>> {
    let over = || halted(3, lines, "over the job tmp walk cap; nothing was deleted");
    let unreadable = || halted(3, lines, "the job tmp cannot be read; nothing was deleted");
    let root = fs::symlink_metadata(job_tmp).map_err(|_| unreadable())?;
    let dev = root.dev();
    let mut visited = 0usize;
    let mut out: Vec<Cand> = Vec::new();
    let visit = |visited: &mut usize| -> Res<()> {
        *visited += 1;
        if *visited > cap {
            return Err(over());
        }
        Ok(())
    };
    for ent in fs::read_dir(job_tmp).map_err(|_| unreadable())? {
        visit(&mut visited)?;
        let ent = ent.map_err(|_| unreadable())?;
        let name = ent.file_name();
        let p = job_tmp.join(&name);
        let Ok(meta) = fs::symlink_metadata(&p) else { continue };
        if !meta.is_dir() || meta.file_type().is_symlink() || meta.dev() != dev {
            continue; // a file, a link, a folder on another device: not a candidate, never touched
        }
        let chain = vec![(job_tmp.to_path_buf(), dev, root.ino()), (p.clone(), dev, meta.ino())];
        if fs::symlink_metadata(p.join(".git")).is_ok() {
            out.push(Cand { rel: bytes_of(&name), comps: vec![name], path: p, chain, depends: false });
            continue; // a candidate is never descended into
        }
        // depth 2, inside a plain folder (a folder that cannot be read is not descended into and stays as it is)
        if let Ok(rd) = fs::read_dir(&p) {
            for ent in rd.flatten() {
                visit(&mut visited)?;
                let name2 = ent.file_name();
                let p2 = p.join(&name2);
                let Ok(meta2) = fs::symlink_metadata(&p2) else { continue };
                if !meta2.is_dir() || meta2.file_type().is_symlink() || meta2.dev() != dev || !fs::symlink_metadata(p2.join(".git")).is_ok() {
                    continue;
                }
                let mut rel = bytes_of(&name);
                rel.push(b'/');
                rel.extend_from_slice(&bytes_of(&name2));
                let mut chain2 = chain.clone();
                chain2.push((p2.clone(), dev, meta2.ino()));
                out.push(Cand { rel, comps: vec![name.clone(), name2], path: p2, chain: chain2, depends: false });
            }
        }
    }
    out.sort_by(|x, y| x.rel.cmp(&y.rel));
    Ok(out)
}

/// The nested-repo pass over the folder `root`: the candidate's work tree (`work_tree`, its own top-level `.git` entry
/// is not entered and is not a nested repo) or its `.git` folder itself (nothing in it is a repo of its own). No-follow,
/// same device. Returns the allocated bytes visited (a part of the size when the pass stops early) and, when the
/// candidate is kept by this pass, the reason: a repo inside `root`, a folder on another device, any read that fails
/// (a not-found stat of an entry inside the walk is skipped), or the cap. A repo is an entry named `.git` (any case,
/// any type: a case-insensitive file system finds a `.GIT` folder or gitfile) or, below the top of `root`, a folder
/// holding an entry named `HEAD` and one named `objects` (any case, any type: a bare repo, with no `.git` entry, kept
/// in build output or inside the `.git` folder).
fn inner_walk(root: &Path, cap: usize, work_tree: bool) -> (u64, Option<&'static str>) {
    let Ok(top) = fs::symlink_metadata(root) else { return (0, Some(UNREADABLE)) };
    let dev = top.dev();
    let mut visited = 0usize;
    let mut bytes = 0u64;
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { return (bytes, Some(UNREADABLE)) };
        let (mut head, mut objects) = (false, false);
        for ent in rd {
            visited += 1;
            if visited > cap {
                return (bytes, Some(UNREADABLE)); // the cap keeps THIS candidate; the run goes on
            }
            let ent = match ent {
                Ok(e) => e,
                Err(_) => return (bytes, Some(UNREADABLE)),
            };
            let name = ent.file_name();
            let meta = match fs::symlink_metadata(dir.join(&name)) {
                Ok(m) => m,
                Err(e) if not_found(&e) => continue, // gone between the read and the stat: nothing to judge
                Err(_) => return (bytes, Some(UNREADABLE)),
            };
            let raw = name.as_bytes();
            if raw.eq_ignore_ascii_case(b".git") {
                if work_tree && depth == 0 && raw == b".git" {
                    continue; // the candidate's own `.git`: not entered here, not a nested repo
                }
                return (bytes, Some("nested-repo"));
            }
            head |= raw.eq_ignore_ascii_case(b"HEAD");
            objects |= raw.eq_ignore_ascii_case(b"objects");
            bytes = bytes.saturating_add(meta.blocks().saturating_mul(512));
            if meta.is_dir() && !meta.file_type().is_symlink() {
                if meta.dev() != dev {
                    return (bytes, Some("other-device"));
                }
                stack.push((dir.join(&name), depth + 1));
            }
        }
        if depth > 0 && head && objects {
            return (bytes, Some("nested-repo"));
        }
    }
    (bytes, None)
}

/// The allocated size of a clone kept before the nested-repo passes run (its line still carries `bytes=`).
fn size_only(c: &Cand, cap: usize) -> u64 {
    inner_walk(&c.path, cap, true).0.saturating_add(inner_walk(&c.path.join(".git"), GIT_DIR_SIZE_CAP, false).0)
}

/// Does a path component name a live ticket: equal to a live id, or starting with `<id>.`? Compared without regard
/// to ASCII case: the default macOS file system is case-insensitive, so a folder spelled `LIVE-TK` is the folder
/// `live-tk`, and a clone named that way for a live ticket is kept (on doubt's side).
fn names_live(name: &OsStr, live: &[String]) -> bool {
    let b = name.as_bytes();
    live.iter().any(|id| {
        let id = id.as_bytes();
        b.len() >= id.len() && b[..id.len()].eq_ignore_ascii_case(id) && (b.len() == id.len() || b[id.len()] == b'.')
    })
}

/// The live-name rule: a component of the candidate's own path below the job tmp, or the name of any entry (file,
/// link or folder) inside it down to `LIVE_DEPTH` levels below its top (its own `.git` not entered), names a live
/// ticket. With no live ticket nothing is walked. `Err`: any read or stat that failed (not-found included), or the cap.
fn live_hit(c: &Cand, live: &[String], cap: usize) -> Result<bool, ()> {
    if live.is_empty() {
        return Ok(false);
    }
    if c.comps.iter().any(|n| names_live(n, live)) {
        return Ok(true);
    }
    let mut visited = 0usize;
    let mut stack: Vec<(PathBuf, usize)> = vec![(c.path.clone(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        for ent in fs::read_dir(&dir).map_err(|_| ())? {
            visited += 1;
            if visited > cap {
                return Err(());
            }
            let ent = ent.map_err(|_| ())?;
            let name = ent.file_name();
            let meta = fs::symlink_metadata(dir.join(&name)).map_err(|_| ())?;
            if depth == 0 && name.as_bytes() == b".git" {
                continue;
            }
            if names_live(&name, live) {
                return Ok(true);
            }
            if depth + 1 < LIVE_DEPTH && meta.is_dir() && !meta.file_type().is_symlink() {
                stack.push((dir.join(&name), depth + 1));
            }
        }
    }
    Ok(false)
}

/// Was `.git/index`, `.git/HEAD` or `.git/logs/HEAD` changed less than `minutes` before `now`? A missing one is not
/// busy; any other stat failure is an error.
fn busy(gitdir: &Path, minutes: u64, now: u64) -> Result<bool, ()> {
    let window = minutes.saturating_mul(60_000);
    for rel in ["index", "HEAD", "logs/HEAD"] {
        match fs::symlink_metadata(gitdir.join(rel)) {
            Ok(m) => {
                if mtime_ms(&m).ok_or(())?.saturating_add(window) > now {
                    return Ok(true);
                }
            }
            Err(e) if not_found(&e) => {}
            Err(_) => return Err(()),
        }
    }
    Ok(false)
}

/// What the candidate's repo names as a store it shares: the stores its `objects/info/alternates` names (see
/// `read_store_alternates`), then the stores its `commondir` file and the symbolic links in its repo folder name (see
/// `read_shared`).
fn read_alternates(c: &Cand, link_cap: usize) -> Result<Vec<PathBuf>, ()> {
    let gitdir = c.path.join(".git");
    let mut out = read_store_alternates(&gitdir.join("objects"))?;
    out.extend(read_shared(&gitdir, link_cap)?);
    Ok(out)
}

/// The stores the repo folder `gitdir` shares with another repo apart from an alternates line: what its `commondir`
/// file names (absolute, or taken from `gitdir`) and what the symbolic links in it lead to (`link_walk`). A linked
/// `objects` needs no read of its own: `objects/info/alternates` is read through it. A file that cannot be read, a link
/// that cannot be resolved, the walk bound: `Err`, and the caller keeps every clone that checks 1 to 4 did not
/// already keep.
fn read_shared(gitdir: &Path, link_cap: usize) -> Result<Vec<PathBuf>, ()> {
    let mut sh: Vec<PathBuf> = Vec::new();
    link_walk(gitdir, link_cap, &mut sh)?;
    let p = gitdir.join("commondir");
    match OpenOptions::new().read(true).custom_flags(O_NONBLOCK).open(&p) {
        Ok(mut f) => {
            if !f.metadata().map(|m| m.is_file()).unwrap_or(false) {
                return Err(());
            }
            let mut buf = Vec::new();
            (&mut f).take(ALTERNATES_CAP as u64 + 1).read_to_end(&mut buf).map_err(|_| ())?;
            if buf.len() > ALTERNATES_CAP {
                return Err(());
            }
            // as git trims it: one line feed, and a carriage return before it; a space stays
            if buf.last() == Some(&b'\n') {
                buf.pop();
                if buf.last() == Some(&b'\r') {
                    buf.pop();
                }
            }
            let raw = Path::new(OsStr::from_bytes(&buf));
            let full = if raw.is_absolute() { raw.to_path_buf() } else { gitdir.join(raw) };
            sh.push(resolve_store(&full)?);
        }
        Err(e) if not_found(&e) || e.kind() == std::io::ErrorKind::NotADirectory => {}
        Err(_) => return Err(()),
    }
    Ok(sh)
}

/// The symbolic links of the repo folder `root` (a no-follow walk that enters no link): one that leads outside `root`
/// names a store, the real path it leads to. One that leads inside `root` names nothing. `root` itself a link names its
/// target. A link that cannot be resolved (a dangling one that does not stay inside `root`, a loop, any other
/// failure), or more than `cap` entries visited: `Err`.
fn link_walk(root: &Path, cap: usize, sh: &mut Vec<PathBuf>) -> Result<(), ()> {
    let top = fs::symlink_metadata(root).map_err(|_| ())?;
    let real_root = root.canonicalize().map_err(|_| ())?;
    if top.file_type().is_symlink() {
        sh.push(real_root.clone());
    }
    let mut visited = 0usize;
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let rd = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) if not_found(&e) && dir != root => continue, // gone since its parent was read
            Err(_) => return Err(()),
        };
        for ent in rd {
            visited += 1;
            if visited > cap {
                return Err(());
            }
            let p = dir.join(ent.map_err(|_| ())?.file_name());
            let meta = match fs::symlink_metadata(&p) {
                Ok(m) => m,
                Err(e) if not_found(&e) => continue,
                Err(_) => return Err(()),
            };
            if meta.file_type().is_symlink() {
                let real = match p.canonicalize() {
                    Ok(real) => real,
                    Err(e) if not_found(&e) || e.kind() == std::io::ErrorKind::NotADirectory => {
                        // a dangling link names a store only when it leads outside `root`, or by a `..`: one that
                        // stays inside (the `HEAD` link of an unborn branch) names nothing; the rest is unknown
                        let t = fs::read_link(&p).map_err(|_| ())?;
                        let spelled = if t.is_absolute() { t } else { p.parent().ok_or(())?.canonicalize().map_err(|_| ())?.join(t) };
                        if spelled.components().any(|c| c == Component::ParentDir) || !spelled.starts_with(&real_root) {
                            return Err(());
                        }
                        continue;
                    }
                    Err(_) => return Err(()),
                };
                if real.starts_with(&real_root) {
                    continue;
                }
                sh.push(real);
            } else if meta.is_dir() {
                stack.push(p);
            }
        }
    }
    Ok(())
}

/// Does `dir` hold an entry named `name`, of any type (a link too)? Not found is no; any other stat failure is an error.
fn has_name(dir: &Path, name: &str) -> Result<bool, ()> {
    match fs::symlink_metadata(dir.join(name)) {
        Ok(_) => Ok(true),
        Err(e) if not_found(&e) => Ok(false),
        Err(_) => Err(()),
    }
}

/// A bare folder that can hold a repo sharing another repo's store: it holds an entry named `HEAD` and one named
/// `objects` or `commondir`, each of any type (git accepts a bare repo whose `HEAD` is a link to a ref or whose
/// `objects` is a link). A work tree's `.git` folder is recognised by its name instead.
fn is_bare_gitdir(dir: &Path) -> Result<bool, ()> {
    Ok(has_name(dir, "HEAD")? && (has_name(dir, "objects")? || has_name(dir, "commondir")?))
}

/// The most object stores one scan follows through chained alternates (a cap of this verb's own).
const MAX_STORES: usize = 1000;

/// Every object store that a repo folder under the job tmp names in its `objects/info/alternates`, at any depth where
/// the walk enters (a `.git` that is a link or a file is not read), and the stores those name in turn (chained
/// alternates), each as `resolve_store` gives it; with them the stores a repo names by a `commondir` file or by a
/// symbolic link inside its repo folder (`read_shared`). The walk is no-follow and stays on the device of the job tmp;
/// it enters every folder, a work tree, a `.git` folder (a submodule repo in its `modules` included) and a bare repo
/// too, since a borrower may be kept inside any of them. A folder is entered only after a no-follow stat says it is a
/// folder; one swapped for a link after that stat and before its read is read through the link (a read only: nothing
/// is deleted or written by the scan). A `.git` folder is found by its name in any case, a bare repo by an entry named
/// `HEAD` and one named `objects` or `commondir`, each of any type (`is_bare_gitdir`). A `.git` that is a link or a
/// file is not entered: a repo below depth 2 whose `.git` is one is not read (`docs/scratch.md`, known limits). The
/// cap counts folders read, `job_tmp_visited` of the run's limits. `Err`: the scan is incomplete (the cap, a folder
/// that cannot be read, a folder on another device, an alternates file that cannot be read, too many stores): the
/// caller keeps every clone that checks 1 to 4 did not already keep, since a repo the scan did not see could be a
/// borrower of any of them.
fn scan_alternates(job_tmp: &Path, cap: usize, link_cap: usize) -> Result<Vec<PathBuf>, ()> {
    let dev = fs::symlink_metadata(job_tmp).map_err(|_| ())?.dev();
    let mut folders = 0usize;
    let mut queue: Vec<PathBuf> = Vec::new();
    let mut direct: Vec<PathBuf> = Vec::new();
    let mut stack: Vec<PathBuf> = vec![job_tmp.to_path_buf()];
    while let Some(dir) = stack.pop() {
        folders += 1;
        if folders > cap {
            return Err(());
        }
        let rd = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) if not_found(&e) => continue, // gone since its parent was read
            Err(_) => return Err(()),
        };
        for ent in rd {
            let ent = ent.map_err(|_| ())?;
            if !ent.file_type().map_err(|_| ())?.is_dir() {
                continue; // a file or a link: never entered, never read
            }
            let name = ent.file_name();
            let p = dir.join(&name);
            match fs::symlink_metadata(&p) {
                Ok(m) if m.dev() != dev => return Err(()),
                Ok(m) if !m.is_dir() => continue, // swapped for a link or a file before this stat: not entered
                Ok(_) => {}
                Err(e) if not_found(&e) => continue,
                Err(_) => return Err(()),
            }
            if name.as_bytes().eq_ignore_ascii_case(b".git") || is_bare_gitdir(&p)? {
                queue.extend(read_store_alternates(&p.join("objects"))?);
                direct.extend(read_shared(&p, link_cap)?);
            }
            stack.push(p); // entered too: a repo kept inside a bare repo or a `.git` folder is read like any other
        }
    }
    let mut seen: Vec<PathBuf> = Vec::new();
    while let Some(store) = queue.pop() {
        if seen.contains(&store) {
            continue;
        }
        if seen.len() >= MAX_STORES {
            return Err(());
        }
        queue.extend(read_store_alternates(&store)?);
        seen.push(store);
    }
    seen.extend(direct);
    Ok(seen)
}

/// The object stores the `info/alternates` file of the object store `objects` names: each line read as git reads it
/// (the reading of git 2.54.0, pinned by the arms of `scratch_clean_cli.rs` and the unit tests below), its path as
/// `resolve_store` gives it.
///
/// A line ends at a newline. An empty line and a line that starts with `#` name nothing. Nothing else is trimmed: a
/// space, a tab or a carriage return is a byte of the path, and a `:` is an ordinary byte. A line is bytes, never
/// text: a byte that is not UTF-8 is a name byte like any other.
///
/// A line that starts with `"` is C-quoted and is un-quoted by git's rules (`unquote_c`). The line must be that one
/// quoted string: a quoted line with an escape outside those rules, with no closing quote, or with text after the
/// closing quote is not resolved with certainty, and neither is a path whose canonicalisation fails for another
/// reason than a missing component or a path through a file (`NotADirectory`): a folder that cannot be examined, a
/// link loop. Nor the real folder of `objects` when it cannot be found. Each of those is an error: the caller keeps
/// every candidate that checks 1 to 4 did not already keep, since any of them could be the store the line names.
///
/// An un-quoted or plain line names its store as spelled when it is absolute; a relative one is taken from the REAL
/// folder of `objects` (git resolves the real folder of the object store first). The joined path is then resolved
/// through the file system and never by folding `..` into the text: a link is followed first and a `..` after it
/// applies to the link's target, as it does for git. A store whose path canonicalises comes back as its real path. A
/// store whose path holds a component that is not there is gone and names nothing git reads: it comes back as
/// spelled, and the caller matches the folders of that path that exist by identity. On Linux `<file>/..` is taken
/// that way as well, though git reads that store: `resolve_store` says what follows.
///
/// A file that exists but cannot be read, is not a regular file or is over the cap is an error too. A missing file
/// names none.
fn read_store_alternates(objects: &Path) -> Result<Vec<PathBuf>, ()> {
    let p = objects.join("info/alternates");
    let mut f = match OpenOptions::new().read(true).custom_flags(OPEN_NOFOLLOW_NONBLOCK).open(&p) {
        Ok(f) => f,
        Err(e) if not_found(&e) => return Ok(Vec::new()),
        Err(_) => return Err(()),
    };
    if !f.metadata().map(|m| m.is_file()).unwrap_or(false) {
        return Err(());
    }
    let mut buf = Vec::new();
    (&mut f).take(ALTERNATES_CAP as u64 + 1).read_to_end(&mut buf).map_err(|_| ())?;
    if buf.len() > ALTERNATES_CAP {
        return Err(());
    }
    let mut out = Vec::new();
    // the real folder of `objects`, found at the first relative line
    let mut real: Option<PathBuf> = None;
    for line in buf.split(|b| *b == b'\n') {
        if line.is_empty() || line[0] == b'#' {
            continue;
        }
        let bytes = alternates_line(line)?;
        let raw = Path::new(OsStr::from_bytes(&bytes));
        let full = if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            if real.is_none() {
                real = Some(objects.canonicalize().map_err(|_| ())?);
            }
            // as git takes it: from the REAL folder of the object store, never from a link's spelling
            real.as_ref().unwrap().join(raw)
        };
        out.push(resolve_store(&full)?);
    }
    Ok(out)
}

/// The path bytes of one line of an alternates file as git reads the line: a line that does not start with a quote is
/// its own bytes; one that does is un-quoted by git's C-quote rules and must be that one quoted string to the end of
/// the line. `Err`: the quoted line cannot be read with certainty.
fn alternates_line(line: &[u8]) -> Result<Vec<u8>, ()> {
    if line[0] != b'"' {
        return Ok(line.to_vec());
    }
    let (path, rest) = unquote_c(line).ok_or(())?;
    if !rest.is_empty() {
        return Err(());
    }
    Ok(path)
}

/// git's C-quote rules for one string (`quote.c`, `unquote_c_style`): the string starts with `"`. `\"` and `\\` are
/// the quote and the backslash; `\a`, `\b`, `\f`, `\n`, `\r`, `\t` and `\v` are those control characters; `\NNN` is
/// the byte written as exactly three octal digits, the first no larger than 3. A backslash before any other byte is
/// no escape. Read from the left, a backslash takes the byte after it, so after `\\` (one backslash) a quote closes
/// the string: it ends at the first quote that no backslash takes. The un-quoted bytes come back with what follows
/// that closing quote; `None` when the line does not start with a quote, has no closing quote, or holds a backslash
/// before a byte that is not one of these escapes.
fn unquote_c(line: &[u8]) -> Option<(Vec<u8>, &[u8])> {
    if line.first() != Some(&b'"') {
        return None;
    }
    let mut out = Vec::new();
    let mut rest = &line[1..];
    loop {
        // the run of plain bytes, then the quote or the backslash that ends it
        let run = rest.iter().position(|b| *b == b'"' || *b == b'\\')?;
        out.extend_from_slice(&rest[..run]);
        rest = &rest[run..];
        let (byte, used) = match rest {
            [b'"', ..] => return Some((out, &rest[1..])),
            [b'\\', b'"' | b'\\', ..] => (rest[1], 2),
            [b'\\', b'a', ..] => (0x07, 2),
            [b'\\', b'b', ..] => (0x08, 2),
            [b'\\', b'f', ..] => (0x0c, 2),
            [b'\\', b'n', ..] => (b'\n', 2),
            [b'\\', b'r', ..] => (b'\r', 2),
            [b'\\', b't', ..] => (b'\t', 2),
            [b'\\', b'v', ..] => (0x0b, 2),
            [b'\\', d0 @ b'0'..=b'3', d1 @ b'0'..=b'7', d2 @ b'0'..=b'7', ..] => ((d0 - b'0') << 6 | (d1 - b'0') << 3 | (d2 - b'0'), 4),
            _ => return None,
        };
        out.push(byte);
        rest = &rest[used..];
    }
}

/// Where an alternates line's store lies: the joined path canonicalised. A path that canonicalises is the store's
/// real path. A path with a component that is not there, or that runs into a file, names a store that is gone: it
/// comes back as spelled, for the caller's identity match of the folders that exist on it. Any other failure (a
/// folder that cannot be examined, a link loop) is an error: the store is then unknown.
/// Linux, `<file>/..`: the canonicalise fails with `NotADirectory` (git, and macOS, give the folder of the file), so
/// the path is taken for a gone store and comes back as spelled. The chained read of that spelling fails there, the
/// scan is incomplete, and every clone that checks 1 to 4 did not already keep is kept `unreadable`: over-keeping,
/// no loss.
fn resolve_store(full: &Path) -> Result<PathBuf, ()> {
    match full.canonicalize() {
        Ok(real) => Ok(real),
        Err(e) if not_found(&e) || e.kind() == std::io::ErrorKind::NotADirectory => Ok(full.to_path_buf()),
        Err(_) => Err(()),
    }
}

// ---------------------------------------------------------------- git

/// What one git child gave: its exit code (`None` when it could not be run or was killed) and its standard output.
struct GitOut {
    code: Option<i32>,
    out: Vec<u8>,
}

/// Run git in the candidate, read-only, as a child process: every `GIT_*` variable removed from its environment,
/// `GIT_CONFIG_NOSYSTEM=1` and `GIT_CONFIG_GLOBAL=/dev/null` set, the optional locks off, the fsmonitor and the hooks
/// off. Its output goes to a temp file outside the jobs root (no pipe: no reader thread), read back after it exits. The
/// child is polled and killed at `GIT_TIMEOUT`. `Err`: git could not be run, was killed, or wrote over the cap. A
/// non-zero exit is the caller's to judge.
fn git(c: &Cand, x: &Ctx, args: &[&str]) -> Result<GitOut, ()> {
    // each `-c key=value` is joined at run time, as `gitio.rs` joins it: a literal ending in `=value` pools in the
    // binary's read-only data, and the release artifact scan reads that pooled run as an assigned secret
    let (fs_off, hooks) = (["core.fsmonitor", "false"].join("="), ["core.hooksPath", "/dev/null"].join("="));
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let tmp = x.out_dir.join(format!(".harness-scratch-{}-{}.out", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true).custom_flags(OPEN_NOFOLLOW_NONBLOCK);
    let mut child = match opts.open(&tmp).map_err(|_| ()).and_then(|f| {
        let stdio = Stdio::from(f.try_clone().map_err(|_| ())?);
        let mut cmd = Command::new("git");
        cmd.arg("--no-optional-locks").arg("-C").arg(&c.path).arg("-c").arg(fs_off).arg("-c").arg(hooks).args(args);
        cmd.stdin(Stdio::null()).stdout(stdio).stderr(Stdio::null());
        for (k, _) in std::env::vars_os() {
            if k.as_encoded_bytes().starts_with(b"GIT_") {
                cmd.env_remove(k);
            }
        }
        cmd.env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", "/dev/null");
        drop(f);
        cmd.spawn().map_err(|_| ())
    }) {
        Ok(ch) => ch,
        Err(()) => {
            let _ = fs::remove_file(&tmp);
            return Err(());
        }
    };
    // polled with try_wait and a sleep loop: no thread is started, and no pipe can block the child
    let start = Instant::now();
    let code = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st.code(),
            Ok(None) => {}
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
        if start.elapsed() >= GIT_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut buf = Vec::new();
    let read = File::open(&tmp).and_then(|f| f.take(GIT_OUT_CAP as u64 + 1).read_to_end(&mut buf));
    let _ = fs::remove_file(&tmp);
    read.map_err(|_| ())?;
    if buf.len() > GIT_OUT_CAP {
        return Err(());
    }
    Ok(GitOut { code, out: buf })
}

/// A remote URL that names a local path: one that starts with `file:`, or holds no `://` and no `:` before its first
/// `/` (git's rule, so a bare relative name such as `origin.git` counts). A relative path is taken from the
/// candidate folder.
fn local_path_of(url: &str, cand: &Path) -> Option<PathBuf> {
    let rest = if let Some(r) = url.strip_prefix("file://").or_else(|| url.strip_prefix("file:")) {
        r
    } else if url.contains("://") || url[..url.find('/').unwrap_or(url.len())].contains(':') {
        return None; // a URL with a scheme, or a `host:path` spelling
    } else {
        url
    };
    let p = Path::new(rest);
    Some(if p.is_absolute() { p.to_path_buf() } else { cand.join(p) })
}

/// The lines of a `git remote get-url` output, one URL each, as git prints them: an empty output is one empty URL
/// (judged like any other, never skipped).
fn url_lines(out: &[u8]) -> Vec<String> {
    let body = out.strip_suffix(b"\n").unwrap_or(out);
    body.split(|b| *b == b'\n').map(|l| String::from_utf8_lossy(l).trim().to_string()).collect()
}

/// Is a remote URL a local path that keeps the clone (`local-remote`), or one whose path cannot be looked at
/// (`unreadable`)? A local path that exists outside the kept roots, and a URL that names no local path, keep nothing.
fn local_remote(x: &Ctx, url: &str, cand: &Path) -> Option<&'static str> {
    let p = local_path_of(url, cand)?;
    match fs::symlink_metadata(&p) {
        Err(e) if not_found(&e) => return Some("local-remote"),
        Err(_) => return Some(UNREADABLE),
        Ok(_) => {}
    }
    let Ok(canon) = p.canonicalize() else {
        return Some(UNREADABLE);
    };
    x.local_roots.iter().any(|r| canon.starts_with(r)).then_some("local-remote")
}

/// The ignored entries of one `git status --porcelain -z --ignored=matching` output that are not build output: an
/// ignored path is build output only inside a `target` folder holding the cargo cache tag, or inside a folder named
/// `node_modules`. Any other ignored path keeps the clone (`ignored-files`); else `Delete`.
fn ignored_keeps(out: &[u8], c: &Cand) -> Verdict {
    for rec in out.split(|b| *b == 0) {
        let Some(path) = rec.strip_prefix(b"!! ") else { continue };
        if path.is_empty() || build_output(c, path) {
            continue;
        }
        return Keep("ignored-files");
    }
    Delete
}

fn build_output(c: &Cand, path: &[u8]) -> bool {
    let mut at = PathBuf::new();
    let mut tagged = false;
    for part in path.split(|b| *b == b'/').filter(|p| !p.is_empty()) {
        at.push(os(part));
        if *part == *b"node_modules" {
            return true;
        }
        if *part == *b"target" && cache_tag_ok(&c.path.join(&at).join(CACHEDIR_TAG)) {
            tagged = true;
        }
    }
    tagged
}

// ---------------------------------------------------------------- the verdict

/// Every check of one candidate, in order; the first that fails names the reason. With `measure` the allocated bytes
/// come back too (the re-check before a delete needs only the verdict).
fn judge(c: &Cand, x: &Ctx, live: &[String], measure: bool) -> (Verdict, u64) {
    let gitdir = c.path.join(".git");
    let early = |reason: &'static str| (Keep(reason), if measure { size_only(c, x.limits.inner_visited) } else { 0 });
    match fs::symlink_metadata(&gitdir) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => return early("linked-worktree"),
        Err(_) => return early(UNREADABLE),
    }
    for (sub, reason) in [("worktrees", "has-worktrees"), ("modules", "has-submodules")] {
        match has_entry(&gitdir.join(sub)) {
            Ok(true) => return early(reason),
            Ok(false) => {}
            Err(()) => return early(UNREADABLE),
        }
    }
    // the two nested-repo passes: the work tree, then the `.git` folder (a bare repo can sit inside it too)
    let (bytes, kept) = inner_walk(&c.path, x.limits.inner_visited, true);
    let (git_bytes, git_kept) = inner_walk(&gitdir, GIT_DIR_SIZE_CAP, false);
    let bytes = bytes.saturating_add(git_bytes);
    if let Some(reason) = kept.or(git_kept) {
        return (Keep(reason), bytes);
    }
    if x.alt.unreadable {
        // an alternates entry that cannot be read, or a repo scan that is incomplete: every candidate that checks 1
        // to 4 did not already keep is kept, since any of them could be the source; the reason is that failure
        return (Keep(UNREADABLE), bytes);
    }
    if x.alt.named(c) || c.depends {
        return (Keep("alternates-source"), bytes);
    }
    match live_hit(c, live, x.limits.inner_visited) {
        Ok(true) => return (Keep("live-lane"), bytes),
        Ok(false) => {}
        Err(()) => return (Keep(UNREADABLE), bytes),
    }
    if !x.only.iter().any(|o| o.as_bytes() == c.comps[0].as_bytes()) {
        // a clone named by --only is done: the caller says so, and its busy state is not judged
        match busy(&gitdir, x.busy_minutes, x.now_ms) {
            Ok(true) => return (Keep("busy"), bytes),
            Ok(false) => {}
            Err(()) => return (Keep(UNREADABLE), bytes),
        }
    }
    // every git call that fails, is killed or exits non-zero (where zero is the only good answer) keeps `git-failed`
    let run = |args: &[&str]| git(c, x, args).ok().filter(|g| g.code == Some(0));
    // the repo config as git reads it, includes followed: any `filter.*` key
    match git(c, x, &["config", "--includes", "--get-regexp", "^filter[.]"]) {
        Err(()) => return (Keep(GIT_FAILED), bytes),
        Ok(g) => match g.code {
            Some(0) => return (Keep("has-filter"), bytes),
            Some(1) => {}
            _ => return (Keep(GIT_FAILED), bytes),
        },
    }
    // the work tree git judges must be the clone folder: a `core.worktree` that points elsewhere makes every later
    // check read another folder while the files of this one go with the delete
    match git(c, x, &["config", "--get", "core.worktree"]) {
        Err(()) => return (Keep(GIT_FAILED), bytes),
        Ok(g) => match g.code {
            Some(0) => return (Keep("moved-worktree"), bytes),
            Some(1) => {}
            _ => return (Keep(GIT_FAILED), bytes),
        },
    }
    let Some(top) = run(&["rev-parse", "--show-toplevel"]) else {
        return (Keep(GIT_FAILED), bytes);
    };
    let top = PathBuf::from(os(top.out.strip_suffix(b"\n").unwrap_or(&top.out)));
    match (top.canonicalize(), c.path.canonicalize()) {
        (Ok(t), Ok(own)) if t == own => {}
        _ => return (Keep("moved-worktree"), bytes),
    }
    let Some(dirty) = run(&["status", "--porcelain", "--untracked-files=all", "--ignore-submodules=none"]) else {
        return (Keep(GIT_FAILED), bytes);
    };
    if !dirty.out.is_empty() {
        return (Keep("dirty"), bytes);
    }
    // an index flag that hides a changed tracked file from `status`: assume-unchanged (a lower-case tag in
    // `ls-files -v`) and skip-worktree (`S`)
    let Some(tags) = run(&["ls-files", "-v", "-z"]) else {
        return (Keep(GIT_FAILED), bytes);
    };
    if tags.out.split(|b| *b == 0).any(|rec| rec.first().is_some_and(|t| t.is_ascii_lowercase() || *t == b'S')) {
        return (Keep("hidden-edits"), bytes);
    }
    let Some(ignored) = run(&["status", "--porcelain", "-z", "--ignored=matching", "--untracked-files=all", "--ignore-submodules=none"]) else {
        return (Keep(GIT_FAILED), bytes);
    };
    if let Keep(reason) = ignored_keeps(&ignored.out, c) {
        return (Keep(reason), bytes);
    }
    // the stash is found by a ref lookup through git, never by a file stat (after `git pack-refs --all` the ref
    // lives in `packed-refs`)
    match git(c, x, &["rev-parse", "--verify", "--quiet", "refs/stash"]) {
        Err(()) => return (Keep(GIT_FAILED), bytes),
        Ok(g) => match g.code {
            Some(0) => return (Keep("stash"), bytes),
            Some(1) => {}
            _ => return (Keep(GIT_FAILED), bytes),
        },
    }
    let Some(remotes) = run(&["remote"]) else {
        return (Keep(GIT_FAILED), bytes);
    };
    let names: Vec<String> = String::from_utf8_lossy(&remotes.out).lines().map(str::trim).filter(|l| !l.is_empty()).map(|l| l.to_string()).collect();
    if names.is_empty() {
        return (Keep("no-remote"), bytes);
    }
    // every URL of every remote: all its fetch URLs and all its push URLs (a `pushurl` of its own included). A
    // push updates the tracking refs the pushed check reads, so a commit pushed to a local push target only is
    // pushed for that check: the push URLs are judged exactly like the fetch URLs. Any one that fails keeps the clone.
    for name in &names {
        for flags in [&["--all"][..], &["--push", "--all"][..]] {
            let Some(urls) = run(&[&["remote", "get-url"][..], flags, &[name.as_str()]].concat()) else {
                return (Keep(GIT_FAILED), bytes);
            };
            for url in url_lines(&urls.out) {
                if let Some(reason) = local_remote(x, &url, &c.path) {
                    return (Keep(reason), bytes);
                }
            }
        }
    }
    // pushed = reachable from the remote-tracking refs of the remotes that are configured, no fetch. Every other
    // ref counts as work: HEAD, branches, tags, notes, a custom ref, and a leftover tracking ref of a remote that
    // is no longer configured (`--all` names them all; HEAD is part of it)
    if names.iter().any(|n| n.contains(['*', '?', '[', '\\'])) {
        return (Keep(GIT_FAILED), bytes); // a pattern character in a remote name: the glob below would not mean that remote
    }
    let mut rev: Vec<String> = vec!["rev-list".into(), "--all".into(), "--not".into()];
    rev.extend(names.iter().map(|n| format!("--remotes={n}")));
    let rev: Vec<&str> = rev.iter().map(String::as_str).collect();
    let Some(unpushed) = run(&rev) else {
        return (Keep(GIT_FAILED), bytes);
    };
    if !unpushed.out.is_empty() {
        return (Keep("unpushed"), bytes);
    }
    (Delete, bytes)
}

#[cfg(test)]
mod tests {
    use super::{alternates_line, clean_with_step_before_each_delete, read_shared, read_store_alternates, unquote_c, CleanArgs, RunLock, LIMITS};
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    use std::path::PathBuf;

    fn v(b: &[u8]) -> Vec<u8> {
        b.to_vec()
    }

    /// What `read_shared` makes of a repo folder holding only a `commondir` file with `text` in it.
    fn commondir_of(text: &[u8], n: u32) -> Vec<PathBuf> {
        let dir = std::env::temp_dir().join(format!("harness-scratch-unit-{}-{}", std::process::id(), n));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("commondir"), text).unwrap();
        let out = read_shared(&dir, 100);
        let _ = std::fs::remove_dir_all(&dir);
        out.unwrap()
    }

    /// git trims a line feed and a carriage return before it from a `commondir` file, and nothing else: a space at
    /// the end is a byte of the path (git then refuses the repo). The path here is gone, so it comes back as spelled.
    #[test]
    fn a_commondir_line_is_trimmed_of_its_line_end_only() {
        let want = |p: &[u8]| vec![PathBuf::from(OsString::from_vec(v(p)))];
        assert_eq!(commondir_of(b"/no-such-common\n", 1), want(b"/no-such-common"));
        assert_eq!(commondir_of(b"/no-such-common\r\n", 2), want(b"/no-such-common"));
        assert_eq!(commondir_of(b"/no-such-common", 3), want(b"/no-such-common"));
        assert_eq!(commondir_of(b"/no-such-common \n", 4), want(b"/no-such-common "));
        assert_eq!(commondir_of(b"/no-such-common\r", 5), want(b"/no-such-common\r"));
    }

    /// A line is bytes: a byte that is not UTF-8, a space, a colon or a carriage return is a byte of the path, and no
    /// quoted shape is looked for on a line that does not start with a quote.
    #[test]
    fn a_plain_alternates_line_is_its_own_bytes() {
        assert_eq!(alternates_line(b"/a/b/.git/objects").ok(), Some(v(b"/a/b/.git/objects")));
        assert_eq!(alternates_line(b"/a/\xff\xfe/b").ok(), Some(v(b"/a/\xff\xfe/b")));
        assert_eq!(alternates_line(b"/a:b/.git/objects").ok(), Some(v(b"/a:b/.git/objects")));
        assert_eq!(alternates_line(b"/a/b\r").ok(), Some(v(b"/a/b\r")));
        assert_eq!(alternates_line(b" /a/b ").ok(), Some(v(b" /a/b ")));
        assert_eq!(alternates_line(b"../../x/.git/objects").ok(), Some(v(b"../../x/.git/objects")));
        // a quote inside a line is an ordinary byte: only a line that starts with one is quoted
        assert_eq!(alternates_line(b"/a/\"b\"").ok(), Some(v(b"/a/\"b\"")));
        assert_eq!(unquote_c(b"/a/\"b\""), None);
    }

    /// The escapes git's `unquote_c_style` reads, each of which made git 2.54.0 read the store an alternates line
    /// named (probed 2026-12-06): the quote and the backslash, seven control characters, and a byte in three octal
    /// digits.
    #[test]
    fn a_quoted_alternates_line_is_unquoted_by_gits_c_quote_rules() {
        assert_eq!(alternates_line(b"\"/a/b\"").ok(), Some(v(b"/a/b")));
        assert_eq!(alternates_line(b"\"../../../s/.git/objects\"").ok(), Some(v(b"../../../s/.git/objects")));
        assert_eq!(alternates_line(b"\"/a/\\163\"").ok(), Some(v(b"/a/s")));
        assert_eq!(alternates_line(b"\"/a/\\377\\001\\000\"").ok(), Some(v(b"/a/\xff\x01\x00")));
        assert_eq!(alternates_line(b"\"/a/\\\"b\\\"\"").ok(), Some(v(b"/a/\"b\"")));
        assert_eq!(alternates_line(b"\"/a/\\\\b\"").ok(), Some(v(b"/a/\\b")));
        assert_eq!(alternates_line(b"\"/a\\tb\\n\\rc\"").ok(), Some(v(b"/a\tb\n\rc")));
        assert_eq!(alternates_line(b"\"/a\\a\\b\\f\\vc\"").ok(), Some(v(b"/a\x07\x08\x0c\x0bc")));
        // what follows the closing quote comes back with the string
        assert_eq!(unquote_c(b"\"/a\"x").map(|(p, r)| (p, v(r))), Some((v(b"/a"), v(b"x"))));
        assert_eq!(unquote_c(b"\"\"").map(|(p, r)| (p, v(r))), Some((v(b""), v(b""))));
    }

    /// Each shape git gave up on in the same probe (it then took the raw line as a relative path that is not there), and
    /// the text after a closing quote that git reads by no rule this verb can copy: the line is not resolved with
    /// certainty, and the caller keeps every clone that checks 1 to 4 did not already keep.
    #[test]
    fn a_quoted_alternates_line_outside_those_rules_is_not_resolved() {
        for line in [
            &b"\"/a"[..],
            &b"\"/a\\\""[..],
            &b"\"/a\\"[..],
            &b"\"/a\\x2fb\""[..],
            &b"\"/a\\eb\""[..],
            &b"\"/a\\cb\""[..],
            &b"\"/a\\16b\""[..],
            &b"\"/a\\1b\""[..],
            &b"\"/a\\16\""[..],
            &b"\"/a\\400b\""[..],
            &b"\"/a\\378\""[..],
        ] {
            assert_eq!(alternates_line(line), Err(()), "no escape: {line:?}");
        }
        // one quoted string to the end of the line: anything after the closing quote is not read with certainty
        for line in [&b"\"/a\"x"[..], &b"\"/a\" "[..], &b"\"/a\"\t"[..], &b"\"/a\"\"/b\""[..]] {
            assert_eq!(alternates_line(line), Err(()), "text after the closing quote: {line:?}");
        }
    }

    /// The decoder path on a file: a line with a byte that is not UTF-8 comes back byte for byte, and the comment
    /// line and the empty line beside it name nothing. The store is gone here (the default macOS file system refuses
    /// a name with such a byte), so the line comes back as spelled.
    #[test]
    fn a_line_with_a_byte_that_is_not_utf8_comes_back_byte_for_byte() {
        let dir = std::env::temp_dir().join(format!("harness-scratch-unit-{}-{}", std::process::id(), line!()));
        let _ = std::fs::remove_dir_all(&dir);
        let objects = dir.join("objects");
        std::fs::create_dir_all(objects.join("info")).unwrap();
        std::fs::write(objects.join("info/alternates"), b"# a comment\n\n/no-such-store/\xff/x\n").unwrap();
        let out = read_store_alternates(&objects);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(out.ok(), Some(vec![PathBuf::from(OsString::from_vec(v(b"/no-such-store/\xff/x")))]));
    }

    #[test]
    fn run_lock_is_let_go_while_a_copy_of_its_descriptor_is_open() {
        // the copy stands for the one a child holds between its fork and its exec
        let dir = std::env::temp_dir().join(format!("harness-scratch-unit-{}-{}", std::process::id(), line!()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let first = RunLock::take(&dir).unwrap();
        let copy = first.0.try_clone().unwrap();
        let held = RunLock::take(&dir).is_err();
        drop(first);
        let free = RunLock::take(&dir).is_ok();
        drop(copy);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(held, "a second run is busy while the first one runs");
        assert!(free, "the lock outlived its run");
    }

    #[test]
    fn run_lock_is_held_at_the_delete_step_of_a_run() {
        let dir = std::env::temp_dir().join(format!("harness-scratch-unit-{}-{}", std::process::id(), line!()));
        let _ = std::fs::remove_dir_all(&dir);
        let (jobs, lanes, q, cfg) = (dir.join("jobs"), dir.join("lanes"), dir.join("q"), dir.join("harness.yaml"));
        for d in [&jobs, &lanes, &q.join("old-orch-chats-20200101")] {
            std::fs::create_dir_all(d).unwrap();
        }
        let base = "repos:\n\nbudgets:\n  s_wall_seconds: 1\n  s_tokens: 1\n  m_wall_seconds: 1\n  m_tokens: 1\n  l_wall_seconds: 1\n  l_tokens: 1\n\nshadow:\n  p1a_cap: 5\n  p4a_cap: 10\n  d2a_cap: 20\n  p7_cap: 10\n  p1a_token_budget: 1\n  p4a_token_budget: 1\n  d2a_token_budget: 1\n  p7_token_budget: 1\n\nlanes:\n  count: 4\n\nfriction:\n  inbox: /synthetic-inbox.jsonl\n\nfactory:\n  design_tier: T3\n";
        std::fs::write(&cfg, format!("{base}\ncleanup:\n  jobs_root: {}\n  quarantine_dir: {}\n  quarantine_age_days: 3\n", jobs.display(), q.display())).unwrap();
        let a = CleanArgs { config: cfg.clone(), lanes_dir: lanes, lanes_config: cfg, job_tmp: None, quarantine: true, only: Vec::new(), apply: true, record: Some(dir.join("rec")), ts_ms: 1_800_000_000_000 };
        let held = std::cell::Cell::new(None);
        let r = clean_with_step_before_each_delete(&a, LIMITS, &|_| held.set(Some(RunLock::take(&jobs).is_err())));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(held.get(), Some(true), "the lock is held at the step: {:?}", r.stderr);
    }

    /// `keep other-device` for a folder INSIDE an entry, in the keep walk and in the size walk. `home_dev` cannot reach
    /// it (the entry top then differs first), so each walk is called alone with a device number the folder is not on.
    #[test]
    fn each_quarantine_walk_keeps_a_folder_inside_an_entry_on_another_device() {
        let dir = std::env::temp_dir().join(format!("harness-scratch-unit-{}-{}", std::process::id(), line!()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("inside")).unwrap();
        let home = std::os::unix::fs::MetadataExt::dev(&std::fs::symlink_metadata(&dir).unwrap());
        let keeps = |dev: u64| (super::keep_walk(&dir, dev, &[], 24, 100).reason, super::size_walk(&dir, dev, 100).1);
        let (here, elsewhere) = (keeps(home), [home.wrapping_sub(1), home.wrapping_add(1)].map(keeps));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(here, (None, None), "on the entry's own device neither walk keeps it");
        assert_eq!(elsewhere.map(|k| k.0), [Some("other-device"); 2], "the keep walk, a lower and a higher number");
        assert_eq!(elsewhere.map(|k| k.1), [Some("other-device"); 2], "the size walk, a lower and a higher number");
    }
}
