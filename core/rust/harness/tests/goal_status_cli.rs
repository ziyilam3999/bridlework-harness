//! Process-level tests for `harness goal status` (ticket a72-goal-status, A72): the state of each open goal
//! at a time given by flag, read from lanes, done records, the launch records and the modification times of
//! the evidence and prep folders of each goal's block of the groups file. Each test builds its store,
//! privacy list, lanes config, lanes dir, tickets dir, done dir, groups file and evidence and prep folders in
//! a temp folder at run time and runs the real binary as a child process; times arrive by `--at`. An exit 0
//! or exit 1 case checks the whole stdout line by line and an empty stderr; an exit 2 case checks an empty
//! stdout and one exact stderr line. Rows and the deny word are synthetic; the privacy list is injected on
//! the child only, and no test reads a deny-list variable or path.
#![cfg(unix)]
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, UNIX_EPOCH};

const BIN: &str = env!("CARGO_BIN_EXE_harness");
/// The example config: its `lanes.count` is 4, the count every case runs under.
const EXAMPLE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../config/harness.example.yaml");
/// A synthetic deny word: the ONLY entry of the injected list. No clean fixture may contain it.
const DENY: &str = "zzdenyzz";
static SEQ: AtomicUsize = AtomicUsize::new(0);

/// The `--at` of every case.
const AT: &str = "2026-12-05T10:00:00Z";
const MIN: i64 = 60;
const ERR: &str = "harness: error: ";
const TA: &str = "2026-12-04T01:00:00Z";
const STALE: i64 = 3 * 24 * 60 * MIN;

const GA_IDLE: &str = "goal id=g-a state=IDLE proof=none";
const GB_PAUSED: &str = "goal id=g-b state=PAUSED proof=pause";
const GC_PAUSED: &str = "goal id=g-c state=PAUSED proof=pause";
const GROUPS_IDLE_BC_PAUSED: &str = "GROUPS: g-a=IDLE g-b=PAUSED g-c=PAUSED";

// ---------------------------------------------------------------- times

/// The days since the epoch of a civil date (Howard Hinnant's `days_from_civil`).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// The civil date of a count of days since the epoch (Howard Hinnant's `civil_from_days`).
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Seconds since the epoch of `AT`.
fn at_epoch() -> i64 {
    days_from_civil(2026, 12, 5) * 86400 + 10 * 3600
}

/// A UTC time in the `at` form.
fn utc(secs: i64) -> String {
    let (days, rest) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rest / 3600, rest % 3600 / 60, rest % 60)
}

/// A time `secs` before `AT`.
fn ago(secs: i64) -> String {
    utc(at_epoch() - secs)
}

/// A time `secs` after `AT`.
fn ahead(secs: i64) -> String {
    utc(at_epoch() + secs)
}

/// The modification time of a file, `secs` before `AT` (a negative `secs` is a time after `AT`).
fn set_time(p: &Path, secs: i64) {
    let f = fs::File::open(p).unwrap();
    f.set_modified(UNIX_EPOCH + Duration::from_secs((at_epoch() - secs) as u64)).unwrap();
}

/// A `finalized_at=` line holding a time `age` seconds before `AT`.
fn stamp(age: i64) -> String {
    format!("finalized_at={}", at_epoch() - age)
}

// ---------------------------------------------------------------- store rows

fn row_add(id: &str) -> String {
    format!(r#"{{"op":"add","id":"{id}","at":"{TA}","by":"orch-a","title":"goal {id}","done_when":"the line is done","source":"pr:owner/repo#7"}}"#)
}

fn row_pause(id: &str, at: &str) -> String {
    format!(r#"{{"op":"mark","id":"{id}","at":"{at}","by":"orch-a","kind":"pause","ref":"pr:owner/repo#9"}}"#)
}

fn row_block(id: &str, at: &str, waiting: &str, until: &str) -> String {
    format!(r#"{{"op":"mark","id":"{id}","at":"{at}","by":"orch-a","kind":"block","waiting":"{waiting}","until":"{until}"}}"#)
}

fn row_unmark(id: &str, at: &str, kind: &str) -> String {
    format!(r#"{{"op":"unmark","id":"{id}","at":"{at}","by":"orch-a","kind":"{kind}"}}"#)
}

fn row_close_met(id: &str, at: &str) -> String {
    format!(r#"{{"op":"close","id":"{id}","at":"{at}","by":"orch-a","status":"met","ref":"pr:owner/repo#9","reason":""}}"#)
}

/// Three open goals, g-b and g-c paused (the store of criteria 1 to 3).
fn rows_bc_paused() -> Vec<String> {
    let p = ago(5 * 60 * MIN);
    vec![row_add("g-a"), row_add("g-b"), row_add("g-c"), row_pause("g-b", &p), row_pause("g-c", &p)]
}

/// Three open goals, g-c paused and g-b not (the store of criterion 4).
fn rows_c_paused() -> Vec<String> {
    vec![row_add("g-a"), row_add("g-b"), row_add("g-c"), row_pause("g-c", &ago(5 * 60 * MIN))]
}

/// The rows of `base` and a closed goal g-x.
fn with_closed_x(base: Vec<String>) -> Vec<String> {
    let mut v = base;
    v.push(row_add("g-x"));
    v.push(row_close_met("g-x", "2026-12-04T03:00:00Z"));
    v
}

/// The criterion 4 store.
fn store4(f: &mut Fx) {
    f.set_store(&rows_c_paused());
}

// ---------------------------------------------------------------- the fixture

struct Fx {
    root: PathBuf,
    store: PathBuf,
    lanes: PathBuf,
    tickets: PathBuf,
    done: PathBuf,
    groups: PathBuf,
    /// The evidence folder of g-a, g-b and g-c.
    ev: Vec<PathBuf>,
    /// The prep folder of g-a, g-b and g-c.
    prep: Vec<PathBuf>,
    /// Paths set to mode 000, put back before the folder is removed.
    locked: Vec<(PathBuf, u32)>,
}

fn ticket_body(id: &str, goal: Option<&str>) -> String {
    let mut fields: Vec<String> = [
        format!("\"id\":\"{id}\""),
        "\"repo_id\":\"synthetic-repo\"".to_string(),
        "\"title\":\"t\"".to_string(),
        "\"group\":\"g\"".to_string(),
        "\"size\":\"S\"".to_string(),
        "\"objective\":\"o\"".to_string(),
        "\"acceptance_criteria\":[\"a\"]".to_string(),
        "\"dependencies\":[]".to_string(),
        "\"risk\":\"normal\"".to_string(),
        "\"owner_role\":\"execution_verification\"".to_string(),
        "\"evidence_links\":[]".to_string(),
    ]
    .to_vec();
    if let Some(g) = goal {
        fields.push(format!("\"goal\":\"{g}\""));
    }
    format!("{{{}}}\n", fields.join(","))
}

fn lane_body(ticket: &str) -> String {
    format!("lane-record v1\nticket={ticket}\nrepo_id=synthetic-repo\nscope=src/a.rs\n")
}

/// A done record body: the ticket line first, then the given extra lines.
fn done_body(ticket: &str, extra: &[String]) -> String {
    let mut s = format!("ticket={ticket}\nrepo=r\n");
    for l in extra {
        s.push_str(l);
        s.push('\n');
    }
    s
}

impl Fx {
    fn new() -> Fx {
        let p = std::env::temp_dir().join(format!("goalstatus-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::SeqCst)));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        let root = p.canonicalize().unwrap();
        let mut f = Fx {
            store: root.join("goal.jsonl"),
            lanes: root.join("lanes"),
            tickets: root.join("tickets"),
            done: root.join("done"),
            groups: root.join("groups.txt"),
            ev: Vec::new(),
            prep: Vec::new(),
            locked: Vec::new(),
            root,
        };
        fs::create_dir_all(&f.lanes).unwrap();
        fs::create_dir_all(&f.tickets).unwrap();
        fs::create_dir_all(&f.done).unwrap();
        for i in 0..3 {
            f.ev.push(f.root.join(format!("ev-{i}")));
            f.prep.push(f.root.join(format!("prep-{i}")));
        }
        // Each folder holds one stale file, so the folder is there and gives no proof.
        for d in f.ev.iter().chain(f.prep.iter()) {
            let p = d.join("old.txt");
            fs::create_dir_all(d).unwrap();
            fs::write(&p, "x\n").unwrap();
            set_time(&p, STALE);
        }
        f.set_store(&rows_bc_paused());
        f.set_groups(f.default_groups().join("\n"));
        f
    }

    /// The store file, written whole.
    fn set_store(&self, rows: &[String]) {
        let mut s = rows.join("\n");
        s.push('\n');
        fs::write(&self.store, s).unwrap();
    }

    /// Rows added at the end of the store.
    fn add_rows(&self, rows: &[String]) {
        let mut s = fs::read_to_string(&self.store).unwrap();
        for r in rows {
            s.push_str(r);
            s.push('\n');
        }
        fs::write(&self.store, s).unwrap();
    }

    /// The groups file: one block per goal, the evidence path before the prep path.
    fn default_groups(&self) -> Vec<String> {
        let mut v = Vec::new();
        for i in 0..3 {
            v.push(format!("goal g-{}", ["a", "b", "c"][i]));
            v.push(format!("evidence={}", self.ev[i].display()));
            v.push(format!("prep={}", self.prep[i].display()));
        }
        v
    }

    fn set_groups(&self, text: impl AsRef<[u8]>) {
        fs::write(&self.groups, text).unwrap();
    }

    fn set_groups_lines(&self, lines: &[String]) {
        let mut s = lines.join("\n");
        s.push('\n');
        self.set_groups(s);
    }

    /// A ticket file `<id>.json` under the tickets dir.
    fn ticket(&self, id: &str, goal: Option<&str>) {
        fs::write(self.tickets.join(format!("{id}.json")), ticket_body(id, goal)).unwrap();
    }

    /// A ticket file whose JSON id differs from its file name.
    fn ticket_with_other_id(&self, file_stem: &str, json_id: &str) {
        fs::write(self.tickets.join(format!("{file_stem}.json")), ticket_body(json_id, Some("g-a"))).unwrap();
    }

    /// A live lane record for `ticket`.
    fn lane(&self, n: u32, ticket: &str) {
        fs::write(self.lanes.join(format!("lane-{n}")), lane_body(ticket)).unwrap();
    }

    fn lane_raw(&self, name: &str, body: &str) {
        fs::write(self.lanes.join(name), body).unwrap();
    }

    /// A parked record for `ticket`.
    fn parked(&self, ticket: &str) {
        fs::write(self.lanes.join(format!("parked-{ticket}")), lane_body(ticket)).unwrap();
    }

    /// A done record `<id>.done` whose one `finalized_at=` line is `age` seconds before `AT` (none with `None`).
    fn done(&self, id: &str, age: Option<i64>) -> PathBuf {
        let extra: Vec<String> = age.map(|a| vec![stamp(a)]).unwrap_or_default();
        self.done_raw(&format!("{id}.done"), &done_body(id, &extra))
    }

    fn done_raw(&self, name: &str, body: &str) -> PathBuf {
        let p = self.done.join(name);
        fs::write(&p, body).unwrap();
        p
    }

    /// A file under the evidence folder `i`, modified `age` seconds before `AT`.
    fn ev_file(&self, i: usize, rel: &str, age: i64) -> PathBuf {
        let p = self.ev[i].join(rel);
        self.touch(&p, age);
        p
    }

    /// A file under the prep folder `i`, modified `age` seconds before `AT`.
    fn prep_file(&self, i: usize, rel: &str, age: i64) -> PathBuf {
        let p = self.prep[i].join(rel);
        self.touch(&p, age);
        p
    }

    /// A file with one line, modified `age` seconds before `AT`.
    fn touch(&self, p: &Path, age: i64) -> PathBuf {
        if let Some(d) = p.parent() {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(p, "x\n").unwrap();
        set_time(p, age);
        p.to_path_buf()
    }

    /// A path set to mode 000 until the fixture is dropped.
    fn lock(&mut self, p: &Path) {
        let old = fs::metadata(p).map(|m| m.permissions().mode() & 0o777).unwrap_or(0o755);
        fs::set_permissions(p, fs::Permissions::from_mode(0o000)).unwrap();
        self.locked.push((p.to_path_buf(), old));
    }

    /// A file of mode 000 holding `body` (written first, locked after).
    fn locked_file(&mut self, p: &Path, body: &str) {
        fs::write(p, body).unwrap();
        self.lock(p);
    }

    /// A folder replaced by a link to a real folder (`dir` is a copy of the fixture's path).
    fn dir_to_link(&mut self, dir: PathBuf, target_name: &str) {
        let target = self.root.join(target_name);
        fs::create_dir_all(&target).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        symlink(&target, &dir).unwrap();
    }
}

impl Drop for Fx {
    fn drop(&mut self) {
        for (p, mode) in &self.locked {
            let _ = fs::set_permissions(p, fs::Permissions::from_mode(*mode));
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

// ---------------------------------------------------------------- running the verb

type Pair = (&'static str, String);

fn ss(p: &Path) -> String {
    p.to_str().unwrap().to_string()
}

/// Every flag with its good value for the fixture.
fn pairs(f: &Fx) -> Vec<Pair> {
    vec![
        ("store", ss(&f.store)),
        ("lanes-dir", ss(&f.lanes)),
        ("config", EXAMPLE.to_string()),
        ("tickets-dir", ss(&f.tickets)),
        ("done-dir", ss(&f.done)),
        ("groups", ss(&f.groups)),
        ("at", AT.to_string()),
    ]
}

fn set_flag(p: &mut [Pair], flag: &str, v: &str) {
    let x = p.iter_mut().find(|x| x.0 == flag).unwrap();
    x.1 = v.to_string();
}

fn drop_flag(p: &mut Vec<Pair>, flag: &str) {
    p.retain(|x| x.0 != flag);
}

fn run_pairs(p: &[Pair], with_list: bool) -> Output {
    let mut c = Command::new(BIN);
    c.args(["goal", "status"]);
    for (k, v) in p {
        c.arg(format!("--{k}")).arg(v);
    }
    c.env_remove("HARNESS_CONFIG").env_remove("HARNESS_PRIVACY_LIST").env_remove("HARNESS_PRIVACY_OLD_LIST").env_remove("HARNESS_PRIVACY_LIST_SECRET");
    if with_list {
        c.env("HARNESS_PRIVACY_LIST_SECRET", DENY);
    }
    c.stdin(Stdio::null()).output().unwrap()
}

/// The verb on the fixture with the synthetic deny list.
fn run(f: &Fx) -> Output {
    run_pairs(&pairs(f), true)
}

fn run_raw(args: &[&str]) -> Output {
    let mut c = Command::new(BIN);
    c.args(args).env_remove("HARNESS_CONFIG").env_remove("HARNESS_PRIVACY_LIST").env_remove("HARNESS_PRIVACY_OLD_LIST").env_remove("HARNESS_PRIVACY_LIST_SECRET");
    c.stdin(Stdio::null()).output().unwrap()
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

// ---------------------------------------------------------------- expected lines

fn running(goal: &str, proof: &str, age: i64) -> String {
    format!("goal id={goal} state=RUNNING proof={proof} age_min={age}")
}

fn blocked(id: &str, waiting: &str, until: &str) -> String {
    format!("goal id={id} state=BLOCKED proof=block waits_on={waiting} until={until}")
}

fn groups(s: &str) -> String {
    format!("GROUPS: {s}")
}

/// Exit 0 or exit 1: the whole stdout line by line, and an empty stderr. A wrong exit code is reported with
/// the stdout, since that is where a RUNNING line stands where IDLE was due (or the other way round).
fn expect(name: &str, o: &Output, want: i32, lines: &[String]) {
    assert_eq!(code(o), want, "{name}: unexpected exit code; stdout: {}stderr: {}", out(o), err(o));
    assert_eq!(err(o), "", "{name}: stderr must be empty");
    assert_eq!(out(o), format!("{}\n", lines.join("\n")), "{name}: stdout differs");
    assert!(lines.last().map(String::as_str).is_some_and(|l| l.starts_with("GROUPS: ")), "{name}: the last line must be the GROUPS line");
}

/// Exit 2: an empty stdout and one exact stderr line.
fn expect_fail(name: &str, o: &Output, reason: &str) {
    assert_eq!(code(o), 2, "{name}: unexpected exit code; stdout: {}", out(o));
    assert!(out(o).is_empty(), "{name}: stdout must be empty on exit 2: {}", out(o));
    assert_eq!(err(o), format!("{ERR}{reason}\n"), "{name}: stderr must be one exact line");
}

/// One test per case: the setup, then the verb on the fixture, then the whole stdout and the exit code.
macro_rules! cases {
    ($code:expr; $($name:ident: $setup:expr => [$($line:expr),* $(,)?];)*) => {
        $(#[test]
        fn $name() {
            let mut fx = Fx::new();
            let setup: fn(&mut Fx) = $setup;
            setup(&mut fx);
            let o = run(&fx);
            expect(stringify!($name), &o, $code, &[$(String::from($line)),*]);
        })*
    };
}

/// The exit 1 cases of criterion 2: g-a IDLE, g-b and g-c paused.
macro_rules! idle_cases {
    ($($name:ident: $setup:expr;)*) => {
        cases!(1; $($name: $setup => [GA_IDLE, GB_PAUSED, GC_PAUSED, GROUPS_IDLE_BC_PAUSED];)*);
    };
}

/// One test per exit 2 case: the setup (it may change the flags), then one exact stderr line.
macro_rules! fail_cases {
    ($($name:ident: $setup:expr => $reason:expr;)*) => {
        $(#[test]
        fn $name() {
            let mut fx = Fx::new();
            let mut p = pairs(&fx);
            let setup: fn(&mut Fx, &mut Vec<Pair>) = $setup;
            setup(&mut fx, &mut p);
            let o = run_pairs(&p, true);
            expect_fail(stringify!($name), &o, $reason);
        })*
    };
}

// ---------------------------------------------------------------- 1. RUNNING, BLOCKED and PAUSED

cases!(0;
    c1_running_by_lane: |f| { f.ticket("t-a", Some("g-a")); f.lane(1, "t-a"); } =>
        [running("g-a", "lane-1", 0), GB_PAUSED, GC_PAUSED, groups("g-a=RUNNING g-b=PAUSED g-c=PAUSED")];

    c1_running_by_done_30_min_exactly: |f| { f.ticket("t-done", Some("g-a")); f.done("t-done", Some(30 * MIN)); } =>
        [running("g-a", "done", 30), GB_PAUSED, GC_PAUSED, groups("g-a=RUNNING g-b=PAUSED g-c=PAUSED")];

    c1_running_by_evidence_30_min_exactly: |f| { f.ev_file(0, "new.txt", 30 * MIN); } =>
        [running("g-a", "evidence", 30), GB_PAUSED, GC_PAUSED, groups("g-a=RUNNING g-b=PAUSED g-c=PAUSED")];

    c1_running_by_launch_record: |f| { f.ev_file(0, "launch/h1.start", MIN); } =>
        [running("g-a", "launch", 1), GB_PAUSED, GC_PAUSED, groups("g-a=RUNNING g-b=PAUSED g-c=PAUSED")];

    c1_running_by_prep_2_h_exactly: |f| { for i in 0..=12i64 { f.prep_file(0, &format!("p{i}.txt"), i * 10 * MIN); } } =>
        [running("g-a", "prep", 0), GB_PAUSED, GC_PAUSED, groups("g-a=RUNNING g-b=PAUSED g-c=PAUSED")];

    c1_blocked_by_a_block_mark: |f| { f.add_rows(&[row_block("g-a", &ago(60 * MIN), "WAITING-337", &ahead(60 * MIN))]); } =>
        [blocked("g-a", "WAITING-337", &ahead(60 * MIN)), GB_PAUSED, GC_PAUSED, groups("g-a=BLOCKED g-b=PAUSED g-c=PAUSED")];

    c1_paused_by_a_pause_mark: |f| {
        f.set_store(&[row_add("g-a"), row_add("g-b"), row_add("g-c"), row_pause("g-a", &ago(60 * MIN))]);
        f.ticket("t-b", Some("g-b"));
        f.lane(1, "t-b");
        f.ticket("t-c", Some("g-c"));
        f.lane(2, "t-c");
    } =>
        ["goal id=g-a state=PAUSED proof=pause", running("g-b", "lane-1", 0), running("g-c", "lane-2", 0), groups("g-a=PAUSED g-b=RUNNING g-c=RUNNING")];

    c1_block_whose_unmark_is_after_at: |f| { f.add_rows(&[row_block("g-a", &ago(60 * MIN), "WAITING-337", &ahead(60 * MIN)), row_unmark("g-a", &ahead(1), "block")]); } =>
        [blocked("g-a", "WAITING-337", &ahead(60 * MIN)), GB_PAUSED, GC_PAUSED, groups("g-a=BLOCKED g-b=PAUSED g-c=PAUSED")];

    c1_pause_whose_unmark_is_after_at: |f| { f.add_rows(&[row_pause("g-a", &ago(60 * MIN)), row_unmark("g-a", &ahead(1), "pause")]); } =>
        ["goal id=g-a state=PAUSED proof=pause", GB_PAUSED, GC_PAUSED, groups("g-a=PAUSED g-b=PAUSED g-c=PAUSED")];

    c1_renewed_block_shows_the_newer_mark: |f| {
        f.add_rows(&[row_block("g-a", &ago(3 * 60 * MIN), "WAITING-335", &ago(2 * 60 * MIN)), row_block("g-a", &ago(60 * MIN), "WAITING-336", &ahead(60 * MIN))]);
    } =>
        [blocked("g-a", "WAITING-336", &ahead(60 * MIN)), GB_PAUSED, GC_PAUSED, groups("g-a=BLOCKED g-b=PAUSED g-c=PAUSED")];

    c1_pause_wins_over_block_and_lane: |f| {
        f.add_rows(&[row_block("g-a", &ago(60 * MIN), "WAITING-337", &ahead(60 * MIN)), row_pause("g-a", &ago(30 * MIN))]);
        f.ticket("t-a", Some("g-a"));
        f.lane(1, "t-a");
    } =>
        ["goal id=g-a state=PAUSED proof=pause", GB_PAUSED, GC_PAUSED, groups("g-a=PAUSED g-b=PAUSED g-c=PAUSED")];

    c1_block_wins_over_lane: |f| {
        f.add_rows(&[row_block("g-a", &ago(60 * MIN), "WAITING-337", &ahead(60 * MIN))]);
        f.ticket("t-a", Some("g-a"));
        f.lane(1, "t-a");
    } =>
        [blocked("g-a", "WAITING-337", &ahead(60 * MIN)), GB_PAUSED, GC_PAUSED, groups("g-a=BLOCKED g-b=PAUSED g-c=PAUSED")];
);

// ---------------------------------------------------------------- 2. IDLE and stale proof

idle_cases!(
    c2_no_proof_at_all: |_f| {};
    c2_parked_record_is_no_lane: |f| { f.ticket("t-a", Some("g-a")); f.parked("t-a"); };
    c2_done_30_min_1_s_old: |f| { f.ticket("t-done", Some("g-a")); f.done("t-done", Some(30 * MIN + 1)); };
    c2_done_finalized_after_at: |f| { f.ticket("t-done", Some("g-a")); f.done("t-done", Some(-60)); };
    c2_done_no_finalized_line_takes_no_file_time: |f| {
        f.ticket("t-done", Some("g-a"));
        let p = f.done("t-done", None).to_path_buf();
        set_time(&p, MIN);
    };
    c2_done_finalized_not_a_number: |f| {
        f.ticket("t-done", Some("g-a"));
        let p = f.done_raw("t-done.done", &done_body("t-done", &["finalized_at=12x".to_string()]));
        set_time(&p, MIN);
    };
    c2_done_two_finalized_lines: |f| {
        f.ticket("t-done", Some("g-a"));
        let p = f.done_raw("t-done.done", &done_body("t-done", &[stamp(5 * MIN), stamp(5 * MIN)]));
        set_time(&p, 5 * MIN);
    };
    c2_done_part_file_is_no_record: |f| { f.ticket("t-done", Some("g-a")); f.done_raw("t-done.done.part", &done_body("t-done", &[stamp(5 * MIN)])); };
    c2_evidence_30_min_1_s_old: |f| { f.ev_file(0, "new.txt", 30 * MIN + 1); };
    c2_evidence_file_after_at: |f| { f.ev_file(0, "new.txt", -60); };
    c2_launch_file_after_at: |f| { f.ev_file(0, "launch/h1.start", -60); };
    c2_prep_file_after_at: |f| { f.prep_file(0, "p.txt", -60); };
    c2_launch_31_min_old_nothing_after: |f| { f.ev_file(0, "launch/h1.start", 31 * MIN); };
    c2_block_mark_at_equal_to_its_until: |f| { f.add_rows(&[row_block("g-a", &ago(60 * MIN), "WAITING-337", AT)]); };
    c2_block_mark_set_after_at: |f| { f.add_rows(&[row_block("g-a", &ahead(10 * MIN), "WAITING-337", &ahead(20 * MIN))]); };
    c2_pause_mark_set_after_at: |f| { f.add_rows(&[row_pause("g-a", &ahead(10 * MIN))]); };
    c2_block_ended_by_unmark_at_at_exactly: |f| {
        f.add_rows(&[row_block("g-a", &ago(2 * 60 * MIN), "WAITING-337", &ahead(60 * MIN)), row_unmark("g-a", AT, "block")]);
    };
    c2_pause_ended_by_unmark_at_at_exactly: |f| { f.add_rows(&[row_pause("g-a", &ago(2 * 60 * MIN)), row_unmark("g-a", AT, "pause")]); };
    c2_prep_run_over_2_h: |f| { for i in 0..=13i64 { f.prep_file(0, &format!("p{i}.txt"), i * 10 * MIN); } };
    c2_evidence_path_missing: |f| { fs::remove_dir_all(&f.ev[0]).unwrap(); };
    c2_prep_path_missing: |f| { fs::remove_dir_all(&f.prep[0]).unwrap(); };
    c2_no_launch_folder: |_f| {};
    c2_launch_record_that_is_a_link: |f| {
        let outside = f.touch(&f.root.join("outside.txt"), MIN);
        fs::create_dir_all(f.ev[0].join("launch")).unwrap();
        symlink(&outside, f.ev[0].join("launch/h1.start")).unwrap();
    };
    c2_link_in_the_evidence_folder: |f| {
        let outside = f.touch(&f.root.join("outside.txt"), MIN);
        symlink(&outside, f.ev[0].join("link.txt")).unwrap();
    };
    // A written time is judged like a file time, whatever its size: 20243208573 is a day of 2611, and 999999999999
    // one of 33658. In i64 nanoseconds the first wrapped to 301 seconds before AT and read RUNNING age_min=5.
    c2_done_finalized_11_digits_after_at_is_no_proof: |f| {
        f.ticket("t-done", Some("g-a"));
        f.done_raw("t-done.done", &done_body("t-done", &["finalized_at=20243208573".to_string()]));
    };
    c2_done_finalized_12_digits_is_no_proof: |f| {
        f.ticket("t-done", Some("g-a"));
        f.done_raw("t-done.done", &done_body("t-done", &["finalized_at=999999999999".to_string()]));
    };
    // The digit count is the count as written, leading zeros included: the rule is 1 to 12 digits, so a value
    // of 13 digits is no proof even where, read as a number, it names 5 minutes before AT. The record is
    // planted as proof of g-a, and its file time is stale, so no fallback reads it. The bound of 12 read as
    // 13 makes this record fresh: RUNNING proof=done age_min=5.
    c2_done_finalized_13_digits_is_no_proof: |f| {
        f.ticket("t-done", Some("g-a"));
        let v = format!("000{}", at_epoch() - 5 * MIN);
        assert_eq!(v.len(), 13);
        let p = f.done_raw("t-done.done", &done_body("t-done", &[format!("finalized_at={v}")]));
        set_time(&p, STALE);
    };
    // The stamp line ends with a carriage return and a newline: the value is `<digits>\r`, another value.
    c2_done_finalized_with_a_carriage_return_is_no_proof: |f| {
        f.ticket("t-done", Some("g-a"));
        f.done_raw("t-done.done", &format!("ticket=t-done\nrepo=r\n{}\r\n", stamp(5 * MIN)));
    };
    // The launch folder counts in the first evidence path of a goal only.
    c2_launch_record_in_a_second_evidence_path_is_no_proof: |f| {
        let second = f.root.join("ev-a2");
        f.touch(&second.join("launch/h1.start"), MIN);
        let mut l = f.default_groups();
        l.insert(2, format!("evidence={}", second.display()));
        f.set_groups_lines(&l);
    };
    // The top launch folder is left to the launch reader, which counts `*.start` records alone.
    c2_top_launch_file_that_is_not_a_start_record_is_no_evidence: |f| { f.ev_file(0, "launch/note.txt", MIN); };
);

cases!(0;
    c2_good_done_300_bytes_finalized_last_line: |f| {
        f.ticket("t-done", Some("g-a"));
        // head, the note text, the newline, the stamp line and its newline: 300 bytes in all
        let head = "ticket=t-done\nrepo=r\nnote=".to_string();
        let tail = format!("\n{}\n", stamp(5 * MIN));
        let body = format!("{head}{}{tail}", "a".repeat(300 - head.len() - tail.len()));
        assert_eq!(body.len(), 300);
        f.done_raw("t-done.done", &body);
    } =>
        [running("g-a", "done", 5), GB_PAUSED, GC_PAUSED, groups("g-a=RUNNING g-b=PAUSED g-c=PAUSED")];

    // A record of unknown shape counts for no goal, and the state of the goal is left to its other proofs: a
    // file of the evidence folder 5 minutes old reads RUNNING. Under switch-off P (a record without one
    // usable finalized_at takes its file time, 1 minute here) the line reads proof=done age_min=1.
    c2_good_done_of_unknown_shape_leaves_the_goal_to_its_evidence: |f| {
        f.ticket("t-done", Some("g-a"));
        let p = f.done_raw("t-done.done", &done_body("t-done", &["finalized_at=12x".to_string()]));
        set_time(&p, MIN);
        f.ev_file(0, "new.txt", 5 * MIN);
    } =>
        [running("g-a", "evidence", 5), GB_PAUSED, GC_PAUSED, groups("g-a=RUNNING g-b=PAUSED g-c=PAUSED")];

    // Only the top launch folder is skipped: a folder of that name further down is evidence.
    c2_good_file_in_a_nested_launch_folder_is_evidence: |f| { f.ev_file(0, "sub/launch/note.txt", 5 * MIN); } =>
        [running("g-a", "evidence", 5), GB_PAUSED, GC_PAUSED, groups("g-a=RUNNING g-b=PAUSED g-c=PAUSED")];

    c2_good_prep_gap_of_31_min_breaks_a_long_run: |f| {
        for m in (40..=170).step_by(10) {
            f.prep_file(0, &format!("p{m}.txt"), m * MIN);
        }
        f.prep_file(0, "last.txt", 9 * MIN);
    } =>
        [running("g-a", "prep", 9), GB_PAUSED, GC_PAUSED, groups("g-a=RUNNING g-b=PAUSED g-c=PAUSED")];
);

// Of several fresh proofs of one kind the newest counts, and its age is printed. Each case plants two, 5
// and 20 minutes old. Read as the oldest (`.max()` to `.min()`: on the done times of `verdict`, or on the
// fresh time of `fresh()` for launch and evidence) the line reads `age_min=20` and the case is red. Done
// records are read in byte order of the name, and the newer one has the name that sorts first, so `.last()`
// is red there too; the order of a folder walk is not defined, and nothing leans on it.
cases!(0;
    c2_good_two_fresh_done_records_the_newest_counts: |f| {
        f.ticket("t-done-a", Some("g-a"));
        f.ticket("t-done-b", Some("g-a"));
        f.done("t-done-a", Some(5 * MIN));
        f.done("t-done-b", Some(20 * MIN));
    } =>
        [running("g-a", "done", 5), GB_PAUSED, GC_PAUSED, groups("g-a=RUNNING g-b=PAUSED g-c=PAUSED")];

    c2_good_two_fresh_launch_records_the_newest_counts: |f| {
        f.ev_file(0, "launch/h-new.start", 5 * MIN);
        f.ev_file(0, "launch/h-old.start", 20 * MIN);
    } =>
        [running("g-a", "launch", 5), GB_PAUSED, GC_PAUSED, groups("g-a=RUNNING g-b=PAUSED g-c=PAUSED")];

    c2_good_two_fresh_evidence_files_the_newest_counts: |f| {
        f.ev_file(0, "newer.txt", 5 * MIN);
        f.ev_file(0, "older.txt", 20 * MIN);
    } =>
        [running("g-a", "evidence", 5), GB_PAUSED, GC_PAUSED, groups("g-a=RUNNING g-b=PAUSED g-c=PAUSED")];
);

cases!(1;
    c2_prep_gap_of_exactly_30_min_joins_and_makes_the_run_over_2_h: |f| {
        for m in (40..=140).step_by(10) {
            f.prep_file(0, &format!("p{m}.txt"), m * MIN);
        }
        f.prep_file(0, "p10.txt", 10 * MIN);
        f.prep_file(0, "p0.txt", 0);
    } =>
        [GA_IDLE, GB_PAUSED, GC_PAUSED, GROUPS_IDLE_BC_PAUSED];
);

/// Prep with one gap of exactly 30 minutes inside a run of 1 hour reads RUNNING. A join can only make a run
/// longer, and only the 2-hour limit can see the length, so that first run alone cannot tell the join from a
/// break (it reads the same either way). The second run adds a part 70 to 130 minutes old: the whole is one
/// run of 130 minutes when the gap joins, and the goal reads IDLE. With the gap test of `prep_run` read as
/// a strict `<` the gap breaks, the newest part alone is a run of 1 minute and the second run is red.
#[test]
fn c2_good_prep_gap_of_exactly_30_min_inside_a_1_h_run() {
    let fx = Fx::new();
    for m in [60, 50, 40, 30, 0] {
        fx.prep_file(0, &format!("p{m}.txt"), m * MIN);
    }
    let o = run(&fx);
    expect(
        "c2_good_prep_gap_of_exactly_30_min_inside_a_1_h_run",
        &o,
        0,
        &[running("g-a", "prep", 0), GB_PAUSED.to_string(), GC_PAUSED.to_string(), groups("g-a=RUNNING g-b=PAUSED g-c=PAUSED")],
    );
    for m in [130, 120, 110, 100, 90, 80, 70] {
        fx.prep_file(0, &format!("q{m}.txt"), m * MIN);
    }
    let o = run(&fx);
    expect(
        "c2_good_prep_gap_of_exactly_30_min_inside_a_1_h_run, the same gap joined to an older part",
        &o,
        1,
        &[GA_IDLE.to_string(), GB_PAUSED.to_string(), GC_PAUSED.to_string(), GROUPS_IDLE_BC_PAUSED.to_string()],
    );
}

// ---------------------------------------------------------------- 2. a far --at

/// The idle lines at a far `--at`: nothing written in 2026 is fresh then, and g-b and g-c stay paused.
fn far_idle(name: &str, at: &str) {
    let fx = Fx::new();
    let mut p = pairs(&fx);
    set_flag(&mut p, "at", at);
    let o = run_pairs(&p, true);
    expect(name, &o, 1, &[GA_IDLE.to_string(), GB_PAUSED.to_string(), GC_PAUSED.to_string(), GROUPS_IDLE_BC_PAUSED.to_string()]);
}

/// `--at` is judged at any real instant of the form. The first whole second whose nanoseconds do not fit an
/// `i64` is 2262-04-11T23:47:17Z: there the `i64` multiply of the first build overflowed (exit 101 in a
/// debug build; a wrapped time in a release build).
#[test]
fn c2_at_at_the_first_second_beyond_i64_nanoseconds_is_judged() {
    far_idle("c2_at_at_the_first_second_beyond_i64_nanoseconds_is_judged", &utc(i64::MAX / 1_000_000_000 + 1));
}

/// The last instant the form can write.
#[test]
fn c2_at_in_year_9999_is_judged() {
    far_idle("c2_at_in_year_9999_is_judged", "9999-12-31T23:59:59Z");
}

/// A far `--at` is judged, not refused: a done record finished 5 minutes before 2500-01-01 reads RUNNING.
#[test]
fn c2_good_done_record_at_a_far_at() {
    let fx = Fx::new();
    fx.ticket("t-done", Some("g-a"));
    let at = days_from_civil(2500, 1, 1) * 86400;
    fx.done_raw("t-done.done", &done_body("t-done", &[format!("finalized_at={}", at - 5 * MIN)]));
    let mut p = pairs(&fx);
    set_flag(&mut p, "at", &utc(at));
    let o = run_pairs(&p, true);
    expect(
        "c2_good_done_record_at_a_far_at",
        &o,
        0,
        &[running("g-a", "done", 5), GB_PAUSED.to_string(), GC_PAUSED.to_string(), groups("g-a=RUNNING g-b=PAUSED g-c=PAUSED")],
    );
}

/// A far `--at` is judged by the rules of any other time, and a live lane has no time: g-a's ticket on lane-1
/// reads RUNNING at the last instant the form can write, when the file written 5 minutes before `AT` is
/// stale. Read as a case apart, where every goal is IDLE, the lane is lost and this case is red.
#[test]
fn c2_good_lane_at_a_far_at() {
    let fx = Fx::new();
    fx.ticket("t-a", Some("g-a"));
    fx.lane(1, "t-a");
    fx.ev_file(0, "new.txt", 5 * MIN);
    let mut p = pairs(&fx);
    set_flag(&mut p, "at", "9999-12-31T23:59:59Z");
    let o = run_pairs(&p, true);
    expect(
        "c2_good_lane_at_a_far_at",
        &o,
        0,
        &[running("g-a", "lane-1", 0), GB_PAUSED.to_string(), GC_PAUSED.to_string(), groups("g-a=RUNNING g-b=PAUSED g-c=PAUSED")],
    );
}

/// A file time is judged against a far `--at` by the same 30 minutes: a file written 5 minutes before `AT`,
/// fresh there, is stale in the year 2500 and gives no proof. With the age test gone (switch-off H) the file
/// counts and this case is red.
#[test]
fn c2_evidence_fresh_in_2026_is_stale_at_a_far_at() {
    let fx = Fx::new();
    fx.ev_file(0, "new.txt", 5 * MIN);
    let mut p = pairs(&fx);
    set_flag(&mut p, "at", &utc(days_from_civil(2500, 1, 1) * 86400));
    let o = run_pairs(&p, true);
    expect(
        "c2_evidence_fresh_in_2026_is_stale_at_a_far_at",
        &o,
        1,
        &[GA_IDLE.to_string(), GB_PAUSED.to_string(), GC_PAUSED.to_string(), GROUPS_IDLE_BC_PAUSED.to_string()],
    );
}

// ---------------------------------------------------------------- 3. fail closed

fail_cases!(
    c3_at_missing: |_, p| { drop_flag(p, "at"); } => "--at is required";
    c3_at_given_twice: |_, p| p.push(("at", AT.to_string())) => "a flag was given twice";
    c3_at_short_form: |_, p| set_flag(p, "at", "2026-12-05T10:00Z") => "at must be a UTC time written YYYY-MM-DDTHH:MM:SSZ";
    c3_unknown_flag_group: |_, p| p.push(("group", "x".to_string())) => "unknown option";
    c3_store_relative: |_, p| set_flag(p, "store", "goal.jsonl") => "--store must be an absolute path";
    c3_lanes_dir_relative: |_, p| set_flag(p, "lanes-dir", "lanes") => "--lanes-dir must be an absolute path";
    c3_tickets_dir_relative: |_, p| set_flag(p, "tickets-dir", "tickets") => "--tickets-dir must be an absolute path";
    c3_done_dir_relative: |_, p| set_flag(p, "done-dir", "done") => "--done-dir must be an absolute path";
    c3_groups_relative: |_, p| set_flag(p, "groups", "groups.txt") => "--groups must be an absolute path";
    c3_lanes_dir_trailing_slash: |f, p| set_flag(p, "lanes-dir", &format!("{}/", ss(&f.lanes))) =>
        "--lanes-dir must not end with a slash or hold a . or .. part";
    c3_done_dir_dot_dot_part: |f, p| set_flag(p, "done-dir", &format!("{}/../{}", ss(&f.done), "done")) =>
        "--done-dir must not end with a slash or hold a . or .. part";

    c3_store_missing: |f, _| { fs::remove_file(&f.store).unwrap(); } => "the goal store does not exist";
    c3_store_is_a_link: |f, _| {
        let real = f.root.join("real.jsonl");
        fs::rename(&f.store, &real).unwrap();
        symlink(&real, &f.store).unwrap();
    } => "the goal store is not a regular file";
    c3_store_line_2_not_json: |f, _| {
        let mut r = rows_bc_paused();
        r[1] = "not json".to_string();
        f.set_store(&r);
    } => "the goal store has a bad row at line 2: not one JSON object of strings";
    c3_store_line_3_block_until_5_h_after_at: |f, _| {
        let mut r = rows_bc_paused();
        r[2] = row_block("g-a", &ago(60 * MIN), "WAITING-337", &ahead(4 * 60 * MIN));
        f.set_store(&r);
    } => "the goal store has a bad row at line 3: until must be later than at and at most 4 hours after it";

    c3_config_absent: |_, p| drop_flag(p, "config") => "--config is required";
    c3_config_empty_value: |_, p| set_flag(p, "config", "") => "the config source is empty";
    c3_config_missing_file: |f, p| set_flag(p, "config", &ss(&f.root.join("nope.yaml"))) => "config: file missing or unreadable";
    c3_config_mode_000: |f, p| {
        let c = f.root.join("cfg.yaml");
        f.locked_file(&c, &fs::read_to_string(EXAMPLE).unwrap());
        set_flag(p, "config", &ss(&c));
    } => "config: file unreadable";
    c3_config_empty_file: |f, p| {
        let c = f.root.join("empty.yaml");
        fs::write(&c, "").unwrap();
        set_flag(p, "config", &ss(&c));
    } => "config: file is empty";

    c3_lanes_dir_is_a_link: |f, _| f.dir_to_link(f.lanes.clone(), "lanes-real") => "the lanes dir must be a real directory, not a link";
    c3_lanes_dir_mode_000: |f, _| f.lock(&f.lanes.clone()) => "the lanes dir cannot be opened";
    c3_lane_record_bad_header: |f, _| { let b = lane_body("t-a").replacen("lane-record v1", "lane-record v0", 1); f.lane_raw("lane-1", &b); } =>
        "a lane record has an unknown header";
    c3_lane_9_under_count_4: |f, _| f.lane(9, "t-a") => "a lane record has a name that is not lane-<n> with n from 1 to the config lanes.count";
    c3_lane_1_is_a_link: |f, _| {
        f.lane_raw("rec.txt", &lane_body("t-a"));
        symlink("rec.txt", f.lanes.join("lane-1")).unwrap();
    } => "a lane record is not a regular file";
    c3_parked_record_is_a_link: |f, _| {
        f.lane_raw("rec.txt", &lane_body("t-a"));
        symlink("rec.txt", f.lanes.join("parked-t-a")).unwrap();
    } => "a parked record is not a regular file";

    c3_tickets_dir_missing: |f, _| { fs::remove_dir(&f.tickets).unwrap(); } => "the tickets folder is missing or cannot be read";
    c3_tickets_dir_mode_000: |f, _| f.lock(&f.tickets.clone()) => "the tickets folder is missing or cannot be read";
    c3_tickets_dir_is_a_link: |f, _| f.dir_to_link(f.tickets.clone(), "tickets-real") => "the tickets folder must be a real directory, not a link";
    c3_done_dir_missing: |f, _| { fs::remove_dir(&f.done).unwrap(); } => "the done folder is missing or cannot be read";
    c3_done_dir_mode_000: |f, _| f.lock(&f.done.clone()) => "the done folder is missing or cannot be read";
    c3_done_dir_is_a_link: |f, _| f.dir_to_link(f.done.clone(), "done-real") => "the done folder must be a real directory, not a link";

    c3_live_lane_ticket_file_missing: |f, _| f.lane(1, "t-a") => "ticket t-a: the ticket file is missing";
    c3_live_lane_ticket_file_is_a_link: |f, _| {
        fs::write(f.tickets.join("good.json"), ticket_body("t-a", Some("g-a"))).unwrap();
        symlink("good.json", f.tickets.join("t-a.json")).unwrap();
        f.lane(1, "t-a");
    } => "ticket t-a: is not a regular file";
    c3_live_lane_ticket_file_mode_000: |f, _| {
        f.locked_file(&f.tickets.join("t-a.json"), &ticket_body("t-a", Some("g-a")));
        f.lane(1, "t-a");
    } => "ticket t-a: cannot be read";
    c3_fresh_done_ticket_file_mode_000: |f, _| {
        f.locked_file(&f.tickets.join("t-done.json"), &ticket_body("t-done", Some("g-a")));
        f.done("t-done", Some(5 * MIN));
    } => "ticket t-done: cannot be read";
    c3_ticket_id_differs_from_file_name: |f, _| {
        f.ticket_with_other_id("t-a", "t-other");
        f.lane(1, "t-a");
    } => "ticket t-a: its id differs from its file name";
    c3_ticket_does_not_parse: |f, _| {
        fs::write(f.tickets.join("t-a.json"), "{\n").unwrap();
        f.lane(1, "t-a");
    } => "ticket t-a: does not parse";
    c3_fresh_done_ticket_file_gone: |f, _| { f.done("t-done", Some(5 * MIN)); } => "ticket t-done: the ticket file is missing";

    c3_done_mode_000_5_min_old: |f, _| {
        f.done("t-done", Some(5 * MIN));
        f.lock(&f.done.join("t-done.done"));
    } => "done record t-done: cannot be read";
    c3_done_mode_000_2_days_old: |f, _| {
        f.done("t-done", Some(2 * 24 * 60 * MIN));
        f.lock(&f.done.join("t-done.done"));
    } => "done record t-done: cannot be read";
    c3_done_is_a_link: |f, _| {
        fs::write(f.done.join("good.txt"), done_body("t-done", &[stamp(5 * MIN)])).unwrap();
        symlink("good.txt", f.done.join("t-done.done")).unwrap();
    } => "done record t-done: is not a regular file";
    c3_done_over_64_kib: |f, _| {
        let mut body = "ticket=t-done\n".to_string();
        while body.len() <= 64 * 1024 {
            body.push_str(&format!("x={}{}\n", "a".repeat(60), body.len()));
        }
        f.done_raw("t-done.done", &body);
    } => "done record t-done: is over 64 KiB";
    c3_done_name_outside_the_id_rule: |f, _| { f.done_raw("a..b.done", &done_body("a..b", &[])); } => "a done record file name is outside the id rule";
    c3_old_done_first_line_names_another_ticket: |f, _| {
        f.done_raw("x.done", &done_body("y", &[stamp(2 * 24 * 60 * MIN)]));
    } => "done record x: its first line is not ticket=<id>";
    // The first line is compared byte for byte: a carriage return is not part of `ticket=<id>`.
    c3_done_first_line_with_a_carriage_return: |f, _| {
        f.done_raw("t-done.done", &format!("ticket=t-done\r\nrepo=r\n{}\n", stamp(5 * MIN)));
    } => "done record t-done: its first line is not ticket=<id>";
    // A record that is not utf-8 is not read lossily: a fresh one would count, so it is exit 2 instead.
    c3_done_record_not_utf8: |f, _| {
        f.ticket("t-done", Some("g-a"));
        let mut body = done_body("t-done", &[]).into_bytes();
        body.extend_from_slice(b"note=\xff\n");
        body.extend_from_slice(format!("{}\n", stamp(5 * MIN)).as_bytes());
        fs::write(f.done.join("t-done.done"), &body).unwrap();
    } => "done record t-done: cannot be read";

    c3_groups_file_missing: |f, _| { fs::remove_file(&f.groups).unwrap(); } => "the groups file is missing or cannot be read";
    c3_groups_file_mode_000: |f, _| f.lock(&f.groups.clone()) => "the groups file is missing or cannot be read";
    c3_groups_file_is_a_link: |f, _| {
        let real = f.root.join("groups-real.txt");
        fs::rename(&f.groups, &real).unwrap();
        symlink(&real, &f.groups).unwrap();
    } => "the groups file must be a regular file, not a link";
    c3_groups_flag_is_a_folder: |f, p| set_flag(p, "groups", &ss(&f.ev[0])) => "the groups file must be a regular file, not a link";
    c3_groups_file_not_utf8: |f, _| f.set_groups(b"goal g-a\n\xff\n") => "the groups file is not utf-8";
    c3_groups_file_empty: |f, _| f.set_groups("") => "the groups file is empty";
    c3_groups_file_over_64_kib: |f, _| {
        let mut t = f.default_groups().join("\n");
        t.push_str(&format!("\n# {}\n", "a".repeat(70 * 1024)));
        f.set_groups(t);
    } => "the groups file is over 64 KiB";
    c3_groups_repo_line_at_line_3: |f, _| {
        let mut l = f.default_groups();
        l[2] = "repo=x".to_string();
        f.set_groups_lines(&l);
    } => "the groups file has a bad line at line 3";
    c3_groups_second_goal_g_a_at_line_5: |f, _| {
        let mut l = f.default_groups();
        l[4] = "goal g-a".to_string();
        f.set_groups_lines(&l);
    } => "the groups file has a bad line at line 5";
    c3_groups_relative_evidence_at_line_2: |f, _| {
        let mut l = f.default_groups();
        l[1] = "evidence=ev-a".to_string();
        f.set_groups_lines(&l);
    } => "the groups file has a bad line at line 2";
    // Absolute, and refused all the same: a `..` part can resolve through a link.
    c3_groups_path_with_a_dot_dot_part_at_line_2: |f, _| {
        let mut l = f.default_groups();
        l[1] = format!("evidence={}/../ev-0", f.root.display());
        f.set_groups_lines(&l);
    } => "the groups file has a bad line at line 2";
    // A `goal` line holds a goal id and nothing else: an id outside the rule is a bad line, not a block for
    // a goal that is not in the store.
    c3_groups_goal_id_outside_the_rule_at_line_1: |f, _| {
        let mut l = vec!["goal G-A".to_string(), format!("evidence={}", f.root.join("ev-cap").display())];
        l.extend(f.default_groups());
        f.set_groups_lines(&l);
    } => "the groups file has a bad line at line 1";
    c3_groups_prep_path_named_again_at_line_6: |f, _| {
        let mut l = f.default_groups();
        l[5] = l[2].clone();
        f.set_groups_lines(&l);
    } => "the groups file has a bad line at line 6";
    // The repeat check holds for an `evidence=` line too, and against any earlier line of any block: a path
    // is refused whether an earlier `evidence=` line or an earlier `prep=` line names its text. Without the
    // check on the evidence line both lines are taken, and one folder counts for two goals.
    c3_groups_evidence_path_named_again_at_line_8: |f, _| {
        let mut l = f.default_groups();
        l[7] = l[1].clone();
        f.set_groups_lines(&l);
    } => "the groups file has a bad line at line 8";
    c3_groups_evidence_path_naming_an_earlier_prep_path_at_line_8: |f, _| {
        let mut l = f.default_groups();
        l[7] = format!("evidence={}", f.prep[0].display());
        f.set_groups_lines(&l);
    } => "the groups file has a bad line at line 8";
    c3_groups_relative_path_in_a_closed_goal_block_at_line_2: |f, _| {
        f.set_store(&with_closed_x(rows_bc_paused()));
        let mut l = vec!["goal g-x".to_string(), "evidence=ev-x".to_string()];
        l.extend(f.default_groups());
        f.set_groups_lines(&l);
    } => "the groups file has a bad line at line 2";
    c3_groups_block_for_a_goal_not_in_the_store_at_line_1: |f, _| {
        let mut l = vec!["goal g-q".to_string(), format!("evidence={}", f.root.join("ev-q").display())];
        l.extend(f.default_groups());
        f.set_groups_lines(&l);
    } => "the groups file names a goal not in the store at line 1";

    c3_evidence_path_is_a_link_to_a_folder: |f, _| f.dir_to_link(f.ev[0].clone(), "ev-real") => "an evidence path is not a real folder";
    c3_evidence_path_is_a_regular_file: |f, _| {
        fs::remove_dir_all(&f.ev[0]).unwrap();
        fs::write(&f.ev[0], "x").unwrap();
    } => "an evidence path is not a real folder";
    c3_prep_path_is_a_link_to_a_folder: |f, _| f.dir_to_link(f.prep[0].clone(), "prep-real") => "a prep path is not a real folder";
    c3_prep_path_is_a_regular_file: |f, _| {
        fs::remove_dir_all(&f.prep[0]).unwrap();
        fs::write(&f.prep[0], "x").unwrap();
    } => "a prep path is not a real folder";
    c3_launch_folder_is_a_link_to_a_folder: |f, _| {
        let target = f.root.join("launch-real");
        fs::create_dir_all(&target).unwrap();
        symlink(&target, f.ev[0].join("launch")).unwrap();
    } => "a launch folder is not a real folder";
    c3_launch_folder_mode_000: |f, _| {
        let d = f.ev[0].join("launch");
        fs::create_dir_all(&d).unwrap();
        f.lock(&d);
    } => "a launch folder cannot be read";
    c3_evidence_path_inside_a_mode_000_folder: |f, _| {
        let held = f.root.join("held-a");
        let ev = held.join("ev");
        fs::create_dir_all(&ev).unwrap();
        f.lock(&held);
        let mut l = f.default_groups();
        l[1] = format!("evidence={}", ev.display());
        f.set_groups_lines(&l);
    } => "an evidence path cannot be inspected";
    c3_prep_path_inside_a_mode_000_folder: |f, _| {
        let held = f.root.join("held-b");
        let prep = held.join("prep");
        fs::create_dir_all(&prep).unwrap();
        f.lock(&held);
        let mut l = f.default_groups();
        l[2] = format!("prep={}", prep.display());
        f.set_groups_lines(&l);
    } => "a prep path cannot be inspected";
    c3_evidence_folder_mode_000: |f, _| f.lock(&f.ev[0].clone()) => "an evidence folder cannot be read";
    c3_prep_folder_mode_000: |f, _| f.lock(&f.prep[0].clone()) => "a prep folder cannot be read";
    c3_mode_000_sub_folder_in_the_evidence_folder: |f, _| {
        let d = f.ev[0].join("sub");
        fs::create_dir_all(&d).unwrap();
        f.lock(&d);
    } => "an evidence folder cannot be read";
    c3_mode_000_sub_folder_in_the_prep_folder: |f, _| {
        let d = f.prep[0].join("sub");
        fs::create_dir_all(&d).unwrap();
        f.lock(&d);
    } => "a prep folder cannot be read";
);

/// The privacy list: without it the store is never read.
#[test]
fn c3_no_privacy_list() {
    let fx = Fx::new();
    let o = run_pairs(&pairs(&fx), false);
    expect_fail("c3_no_privacy_list", &o, "no privacy list configured: an unscanned store is never read");
}

/// A `.done` whose name is not utf-8 is refused, never skipped (`plan check` refuses the same name in the
/// same folder). It is planted as fresh proof of g-a, so a reader that skips the name prints IDLE and exits 1
/// instead. A file system that refuses such a name (APFS: EILSEQ) cannot plant it: the case is skipped
/// there, by name, and runs on ext4, the Linux CI; the listing of the name on raw bytes is pinned in
/// `goal_status.rs` (`a_done_name_that_is_not_utf8_is_listed_and_fails_the_id_rule`), which runs everywhere.
#[test]
fn c3_done_name_not_utf8_is_refused_not_skipped() {
    let fx = Fx::new();
    fx.ticket("t-done", Some("g-a"));
    let name = OsString::from_vec(b"t-\xff.done".to_vec());
    match fs::write(fx.done.join(&name), done_body("t-done", &[stamp(5 * MIN)])) {
        Ok(()) => {}
        Err(e) if e.raw_os_error() == Some(92) => {
            eprintln!("skipped: c3_done_name_not_utf8_is_refused_not_skipped, this file system refuses a name that is not utf-8 (EILSEQ)");
            return;
        }
        Err(e) => panic!("fixture: {e}"),
    }
    let o = run(&fx);
    expect_fail("c3_done_name_not_utf8_is_refused_not_skipped", &o, "a done record file name is outside the id rule");
}

cases!(1;
    c3_good_missing_lanes_dir_is_no_lane: |f| { fs::remove_dir(&f.lanes).unwrap(); } =>
        [GA_IDLE, GB_PAUSED, GC_PAUSED, GROUPS_IDLE_BC_PAUSED];
);

cases!(0;
    c3_good_old_done_ticket_gone_evidence_is_proof: |f| {
        f.done("t-done", Some(2 * 24 * 60 * MIN));
        f.ev_file(0, "new.txt", 5 * MIN);
    } =>
        [running("g-a", "evidence", 5), GB_PAUSED, GC_PAUSED, groups("g-a=RUNNING g-b=PAUSED g-c=PAUSED")];

    c3_good_closed_goal_block_with_a_link_evidence_path: |f| {
        f.set_store(&with_closed_x(rows_bc_paused()));
        let mut l = vec!["goal g-x".to_string(), format!("evidence={}", f.root.join("ev-link").display())];
        l.extend(f.default_groups());
        f.set_groups_lines(&l);
        symlink(&f.ev[1], f.root.join("ev-link")).unwrap();
        f.ev_file(0, "new.txt", 5 * MIN);
    } =>
        [running("g-a", "evidence", 5), GB_PAUSED, GC_PAUSED, groups("g-a=RUNNING g-b=PAUSED g-c=PAUSED")];
);

/// Fail closed whatever the state: a paused goal's evidence folder is still read.
#[test]
fn c3_paused_goal_with_an_unreadable_evidence_folder_fails_closed() {
    let mut fx = Fx::new();
    let p = ago(30 * MIN);
    fx.add_rows(&[row_pause("g-a", &p)]);
    fx.lock(&fx.ev[0].clone());
    let o = run(&fx);
    expect_fail("c3_paused_goal_with_an_unreadable_evidence_folder_fails_closed", &o, "an evidence folder cannot be read");
}

// ---------------------------------------------------------------- 4. goal match and old tickets

/// The GROUPS line of the wrong-goal and goal-link cases: `groups` adds the `GROUPS: ` head.
const GROUPS_4: &str = "g-a=IDLE g-b=RUNNING g-c=PAUSED";

cases!(1;
    c4_lane_of_another_goal: |f| { store4(f); f.ticket("t-b", Some("g-b")); f.lane(1, "t-b"); } =>
        [GA_IDLE, running("g-b", "lane-1", 0), GC_PAUSED, groups(GROUPS_4)];
    c4_done_record_of_another_goal: |f| { store4(f); f.ticket("t-done", Some("g-b")); f.done("t-done", Some(5 * MIN)); } =>
        [GA_IDLE, running("g-b", "done", 5), GC_PAUSED, groups(GROUPS_4)];
    c4_evidence_of_another_goal: |f| { store4(f); f.ev_file(1, "new.txt", 5 * MIN); } =>
        [GA_IDLE, running("g-b", "evidence", 5), GC_PAUSED, groups(GROUPS_4)];
    c4_launch_record_of_another_goal: |f| { store4(f); f.ev_file(1, "launch/h1.start", MIN); } =>
        [GA_IDLE, running("g-b", "launch", 1), GC_PAUSED, groups(GROUPS_4)];
    c4_prep_of_another_goal: |f| {
        store4(f);
        for i in 0..=3i64 {
            f.prep_file(1, &format!("p{i}.txt"), (30 - i * 10) * MIN);
        }
    } =>
        [GA_IDLE, running("g-b", "prep", 0), GC_PAUSED, groups(GROUPS_4)];

    c4_lane_ticket_with_no_goal_key: |f| {
        store4(f);
        f.ticket("t-b", Some("g-b"));
        f.lane(2, "t-b");
        f.ticket("t-n", None);
        f.lane(1, "t-n");
    } =>
        [GA_IDLE, running("g-b", "lane-2", 0), GC_PAUSED, "lane=1 goal=none", groups(GROUPS_4)];
    c4_lane_ticket_naming_a_closed_goal: |f| {
        f.set_store(&with_closed_x(rows_c_paused()));
        f.ticket("t-b", Some("g-b"));
        f.lane(2, "t-b");
        f.ticket("t-x", Some("g-x"));
        f.lane(1, "t-x");
    } =>
        [GA_IDLE, running("g-b", "lane-2", 0), GC_PAUSED, "lane=1 goal=g-x counted=no reason=closed", groups(GROUPS_4)];
    c4_lane_ticket_naming_a_goal_not_in_the_store: |f| {
        store4(f);
        f.ticket("t-b", Some("g-b"));
        f.lane(2, "t-b");
        f.ticket("t-q", Some("g-q"));
        f.lane(1, "t-q");
    } =>
        [GA_IDLE, running("g-b", "lane-2", 0), GC_PAUSED, "lane=1 counted=no reason=not-in-store", groups(GROUPS_4)];
    c4_done_ticket_with_no_goal_key: |f| {
        store4(f);
        f.ticket("t-b", Some("g-b"));
        f.lane(2, "t-b");
        f.ticket("t-done", None);
        f.done("t-done", Some(5 * MIN));
    } =>
        [GA_IDLE, running("g-b", "lane-2", 0), GC_PAUSED, groups(GROUPS_4)];
);

cases!(0;
    c4_goal_added_after_at_is_printed: |f| {
        let mut r = rows_c_paused();
        r.push(row_add("g-d").replace(&format!("\"at\":\"{TA}\""), &format!("\"at\":\"{}\"", ahead(60 * MIN))));
        f.set_store(&r);
        f.ticket("t-a", Some("g-a"));
        f.lane(1, "t-a");
        f.ticket("t-b", Some("g-b"));
        f.lane(2, "t-b");
        f.ticket("t-d", Some("g-d"));
        f.lane(3, "t-d");
    } =>
        [
            running("g-a", "lane-1", 0),
            running("g-b", "lane-2", 0),
            GC_PAUSED,
            running("g-d", "lane-3", 0),
            groups("g-a=RUNNING g-b=RUNNING g-c=PAUSED g-d=RUNNING")
        ];
    c4_goal_closed_after_at_is_not_printed: |f| {
        let mut r = rows_c_paused();
        r.push(row_close_met("g-b", &ahead(60 * MIN)));
        f.set_store(&r);
        f.ticket("t-a", Some("g-a"));
        f.lane(1, "t-a");
    } =>
        [running("g-a", "lane-1", 0), GC_PAUSED, groups("g-a=RUNNING g-c=PAUSED")];
    c4_live_and_parked_at_once: |f| {
        store4(f);
        f.ticket("t-a", Some("g-a"));
        f.lane(1, "t-a");
        f.parked("t-a");
        f.ticket("t-b", Some("g-b"));
        f.lane(2, "t-b");
    } =>
        [running("g-a", "lane-1", 0), running("g-b", "lane-2", 0), GC_PAUSED, groups("g-a=RUNNING g-b=RUNNING g-c=PAUSED")];
    c4_block_of_a_closed_goal_changes_nothing: |f| {
        f.set_store(&with_closed_x(rows_c_paused()));
        let mut l = vec!["goal g-x".to_string(), format!("evidence={}", f.root.join("ev-x").display())];
        l.extend(f.default_groups());
        f.set_groups_lines(&l);
        f.ticket("t-a", Some("g-a"));
        f.lane(1, "t-a");
        f.ticket("t-b", Some("g-b"));
        f.lane(2, "t-b");
    } =>
        [running("g-a", "lane-1", 0), running("g-b", "lane-2", 0), GC_PAUSED, groups("g-a=RUNNING g-b=RUNNING g-c=PAUSED")];
    c4_goal_with_no_groups_block: |f| {
        store4(f);
        let l: Vec<String> = f.default_groups().into_iter().enumerate().filter(|(i, _)| !(3..6).contains(i)).map(|(_, l)| l).collect();
        f.set_groups_lines(&l);
        f.ticket("t-a", Some("g-a"));
        f.lane(1, "t-a");
        f.ticket("t-b", Some("g-b"));
        f.lane(2, "t-b");
    } =>
        [running("g-a", "lane-1", 0), running("g-b", "lane-2", 0), GC_PAUSED, groups("g-a=RUNNING g-b=RUNNING g-c=PAUSED")];
    c4_four_active_goals_are_all_printed: |f| {
        f.set_store(&[row_add("g-a"), row_add("g-b"), row_add("g-c"), row_add("g-d")]);
        for (n, id) in ["a", "b", "c", "d"].iter().enumerate() {
            let ticket = format!("t-{id}");
            let goal = format!("g-{id}");
            f.ticket(&ticket, Some(&goal));
            f.lane(n as u32 + 1, &ticket);
        }
    } =>
        [
            running("g-a", "lane-1", 0),
            running("g-b", "lane-2", 0),
            running("g-c", "lane-3", 0),
            running("g-d", "lane-4", 0),
            groups("g-a=RUNNING g-b=RUNNING g-c=RUNNING g-d=RUNNING")
        ];
);

/// A store with no open goal and no lane in use: no goal is IDLE, so exit 0, and the `GROUPS:` line stands
/// alone.
#[test]
fn c4_no_open_goal_prints_the_groups_line_alone() {
    let fx = Fx::new();
    fx.set_store(&with_closed_x(Vec::new()));
    fx.set_groups("# no open goal\n");
    let o = run(&fx);
    assert_eq!(code(&o), 0, "stderr: {}", err(&o));
    assert_eq!(err(&o), "");
    assert_eq!(out(&o), "GROUPS:\n");
}

/// A store with no open goal and lanes in use: no `goal` line, then the `lane=` line of each lane in use
/// (none can count for a goal: a ticket with no `goal` key, and one naming a closed goal), by lane
/// number, then `GROUPS:`, and exit 0, since no goal is IDLE. The lane lines are printed whatever the
/// store holds: with them skipped when no goal is open this case is red.
#[test]
fn c4_no_open_goal_prints_the_lane_lines_then_the_groups_line() {
    let fx = Fx::new();
    fx.set_store(&with_closed_x(Vec::new()));
    fx.set_groups("# no open goal\n");
    fx.ticket("t-x", Some("g-x"));
    fx.lane(2, "t-x");
    fx.ticket("t-n", None);
    fx.lane(1, "t-n");
    let o = run(&fx);
    assert_eq!(code(&o), 0, "stdout: {}stderr: {}", out(&o), err(&o));
    assert_eq!(err(&o), "");
    assert_eq!(out(&o), "lane=1 goal=none\nlane=2 goal=g-x counted=no reason=closed\nGROUPS:\n");
}

// ---------------------------------------------------------------- 6. usage

/// `harness` with no args names the verb in the top-level usage line.
#[test]
fn c6_top_level_usage_names_status() {
    let o = run_raw(&[]);
    assert_eq!(code(&o), 2);
    assert!(out(&o).is_empty());
    assert!(err(&o).contains("goal add|list|show|close|reword|check|mark|unmark|status ..."), "stderr: {}", err(&o));
}

/// `harness goal` with no args prints the goal usage, which holds the status line.
#[test]
fn c6_goal_usage_names_status() {
    let o = run_raw(&["goal"]);
    assert_eq!(code(&o), 2);
    assert!(out(&o).is_empty());
    let e = err(&o);
    assert!(e.starts_with("usage: harness goal add --store <absolute-file>"), "stderr: {e}");
    assert!(e.contains(" | goal status --store <absolute-file> --lanes-dir <absolute-dir> --config <file> --tickets-dir <absolute-dir> --done-dir <absolute-dir> --groups <absolute-file> --at <YYYY-MM-DDTHH:MM:SSZ>"), "stderr: {e}");
}
