//! `harness recover <ticket>` (P2-rest c): real binary, real files, real `sleep` processes the tests start
//! themselves. The verb reads the manifest, the lanes dir, the event log and the pid liveness after a
//! crash and prints one state line. Every wait for a `sleep` to start or die is a bounded poll; every `sleep`
//! a test hands to a guard is signalled when the guard drops.
#![cfg(unix)]
use harness::manifest::{self, Op};
use harness::recover;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_harness");
static SEQ: AtomicUsize = AtomicUsize::new(0);

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("recover-{}-{}-{}", tag, std::process::id(), SEQ.fetch_add(1, Ordering::SeqCst)));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d.canonicalize().unwrap()
}

/// A full valid config whose `lanes.count` is `count` (placeholders only, like the example config).
fn config(dir: &Path, count: u32) -> PathBuf {
    let text = format!(
        "repos:\nbudgets:\n  s_wall_seconds: 1\n  s_tokens: 1\n  m_wall_seconds: 1\n  m_tokens: 1\n  l_wall_seconds: 1\n  l_tokens: 1\nshadow:\n  p1a_cap: 1\n  p4a_cap: 1\n  d2a_cap: 1\n  p7_cap: 1\n  p1a_token_budget: 1\n  p4a_token_budget: 1\n  d2a_token_budget: 1\n  p7_token_budget: 1\nlanes:\n  count: {count}\nfriction:\n  inbox: /placeholder/friction-inbox.jsonl\nfactory:\n  design_tier: T3\n"
    );
    let p = dir.join(format!("config-{count}-{}.yaml", SEQ.fetch_add(1, Ordering::SeqCst)));
    fs::write(&p, text).unwrap();
    p
}

/// One scratch layout: `R` a folder a manifest may name as root, `M` the manifest dir, `L` the lanes dir
/// (empty), `K` the log folder holding an EMPTY log file.
struct Seat {
    d: PathBuf,
    root: PathBuf,
    md: PathBuf,
    lanes: PathBuf,
    logs: PathBuf,
    log: PathBuf,
    cfg: PathBuf,
}

impl Drop for Seat {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.d);
    }
}

fn seat(tag: &str, lanes: u32) -> Seat {
    let d = tmp(tag);
    let s = Seat {
        root: d.join("R"),
        md: d.join("M"),
        lanes: d.join("L"),
        logs: d.join("K"),
        log: d.join("K").join("events.jsonl"),
        cfg: config(&d, lanes),
        d,
    };
    for p in [&s.root, &s.md, &s.lanes, &s.logs] {
        fs::create_dir_all(p).unwrap();
    }
    fs::write(&s.log, b"").unwrap();
    s
}

fn run(args: &[&str]) -> Output {
    Command::new(BIN).args(args).stdin(Stdio::null()).output().unwrap()
}

/// The same call for arguments the test built as owned strings.
fn run_strings(args: &[String]) -> Output {
    Command::new(BIN).args(args).stdin(Stdio::null()).output().unwrap()
}

fn code(o: &Output) -> i32 {
    o.status.code().unwrap_or(-1)
}

fn is_root() -> bool {
    Command::new("id").arg("-u").output().map(|o| String::from_utf8_lossy(&o.stdout).trim() == "0").unwrap_or(false)
}

/// The mode bits of a file's permissions.
fn mode(p: &Path) -> u32 {
    fs::metadata(p).unwrap().permissions().mode() & 0o777
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).to_string()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).to_string()
}

fn path_text(p: &Path) -> String {
    p.to_str().unwrap().to_string()
}

fn recover(seat: &Seat, ticket: &str) -> Output {
    run(&["recover", ticket, "--manifest-dir", &path_text(&seat.md), "--lanes-dir", &path_text(&seat.lanes), "--config", &path_text(&seat.cfg), "--log", &path_text(&seat.log)])
}

/// The one stdout line of a `recover` run as `key -> value`.
fn fields(line: &str) -> BTreeMap<String, String> {
    assert!(line.starts_with("recover ticket="), "line: {line}");
    line.split_whitespace().skip(1).map(|kv| (kv[..kv.find('=').unwrap()].to_string(), kv[kv.find('=').unwrap() + 1..].to_string())).collect()
}

/// The fields of a binary run that printed its line.
fn fields_of(o: &Output) -> BTreeMap<String, String> {
    let text = out(o);
    assert_eq!(text.lines().count(), 1, "stdout must hold one line: {text:?}");
    assert!(text.ends_with('\n') && !text.ends_with("\n\n"), "one line ended by one newline: {text:?}");
    fields(text.trim_end())
}

/// `harness manifest init <ticket>` with the root `R`.
fn init(seat: &Seat, ticket: &str) {
    let o = run(&["manifest", "init", ticket, "--dir", &path_text(&seat.md), "--root", &path_text(&seat.root)]);
    assert_eq!(code(&o), 0, "init: {}", err(&o));
}

/// One live `process` entry on the manifest of `ticket`, written through the library writer (the writer
/// reads no start time itself: the test names it, as a crashed run's sheet would hold it).
fn add_process(seat: &Seat, ticket: &str, id: &str, pid: u64, pid_start_ms: u64) {
    manifest::apply(&seat.md, ticket, &Op::AddProcess { id, pid, pid_start_ms }, 9).unwrap();
}

/// A ticket file of repo `r` for `harness lane claim`.
fn ticket_file(dir: &Path, id: &str) -> PathBuf {
    let body = format!(
        "{{\"id\":\"{id}\",\"repo_id\":\"r\",\"title\":\"t\",\"group\":\"g\",\"size\":\"S\",\"objective\":\"o\",\"acceptance_criteria\":[\"a\"],\"dependencies\":[],\"risk\":\"normal\",\"owner_role\":\"execution_verification\",\"evidence_links\":[]}}"
    );
    let p = dir.join(format!("{id}.json"));
    fs::write(&p, body).unwrap();
    p
}

fn claim(seat: &Seat, id: &str) {
    let t = ticket_file(&seat.d, id);
    let scope = seat.d.join(format!("scope-{id}.txt"));
    fs::write(&scope, format!("src/{id}.rs\n")).unwrap();
    let o = run(&["lane", "claim", &path_text(&t), "--lanes-dir", &path_text(&seat.lanes), "--config", &path_text(&seat.cfg), "--scope-file", &path_text(&scope)]);
    assert_eq!(code(&o), 0, "claim {id}: {}", err(&o));
}

/// Is a process alive at this pid? Asked through the system `kill -0 <pid>`.
fn alive(pid: u32) -> bool {
    Command::new("kill")
        .arg("-0")
        .arg(pid.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Call `f` every 25 ms until it answers true or `ms` runs out; the answer when the budget ran out.
fn poll(ms: u64, f: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_millis(ms);
    let mut f = f;
    while Instant::now() < deadline {
        if f() {
            return true;
        }
        thread::sleep(Duration::from_millis(25));
    }
    f()
}

/// Sends TERM then KILL to the process group of every pid it holds, when dropped, and reaps (bounded, 5 s)
/// each one it holds a `Child` for: a `Child` the test spawned itself, or (not reaped here, not the test's
/// child) the pid of one `harness process start` spawned in its own group.
#[derive(Default)]
struct Guard {
    children: Vec<Child>,
    pids: Vec<u32>,
}

impl Guard {
    /// A pid the test holds no `Child` for (it must be a process-group leader of its own).
    fn add(&mut self, pid: u32) {
        self.pids.push(pid);
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let signal = |pid: u32| {
            for sig in ["TERM", "KILL"] {
                let _ = Command::new("kill").arg(format!("-{sig}")).arg("--").arg(format!("-{pid}")).stdin(Stdio::null()).output();
            }
        };
        for pid in self.pids.drain(..) {
            signal(pid);
        }
        for child in self.children.drain(..) {
            signal(child.id());
            // Reap it, bounded: a killed child answers at once; one that survived the KILL is not waited on forever.
            let mut child = child;
            let _ = poll(5_000, || child.try_wait().map(|s| s.is_some()).unwrap_or(true));
        }
    }
}

/// A test-spawned `sleep 300` in its own process group (so a buggy group signal can never hit the test itself).
fn spawn_sleep(g: &mut Guard) -> u32 {
    let child: Child = Command::new("/bin/sleep").arg("300").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn().unwrap();
    let pid = child.id();
    g.children.push(child);
    assert!(poll(5_000, || alive(pid)), "the sleep did not start");
    pid
}

// ---------------------------------------------------------------- sha256 and the before/after snapshot

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// sha256 of `data`, lowercase hex.
fn sha256(data: &[u8]) -> String {
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for block in msg.chunks(64) {
        let mut w = [0u32; 64];
        for (i, word) in w.iter_mut().take(16).enumerate() {
            *word = u32::from_be_bytes(block[4 * i..4 * i + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) = (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (x, v) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *x = x.wrapping_add(v);
        }
    }
    let mut hex = String::with_capacity(64);
    for v in h {
        hex.push_str(&format!("{v:08x}"));
    }
    hex
}

#[test]
fn sha256_of_the_known_vectors() {
    assert_eq!(sha256(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    assert_eq!(sha256(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    assert_eq!(sha256(&vec![b'a'; 1_000]), "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3");
}

/// Every file under `dir` (a link to a file is listed with its own length and the sha256 of the file it points to; a dangling link or a link to a folder panics the walk): its path from `base`, its length, the sha256 of its bytes.
fn walk(dir: &Path, base: &Path, out: &mut Vec<(String, u64, String)>) {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    paths.sort();
    for p in paths {
        let md = fs::symlink_metadata(&p).unwrap();
        if md.is_dir() {
            walk(&p, base, out);
        } else {
            out.push((p.strip_prefix(base).unwrap().to_string_lossy().into_owned(), md.len(), sha256(&fs::read(&p).unwrap())));
        }
    }
}

/// The file list and the sha256 of the files in the manifest dir, the lanes dir and the log folder.
fn snapshot(seat: &Seat) -> Vec<(String, u64, String)> {
    let mut v = Vec::new();
    for d in [&seat.md, &seat.lanes, &seat.logs] {
        walk(d, &seat.d, &mut v);
    }
    v
}

/// A refused run: exit 2, nothing on stdout, and on stderr one `harness: error: ` line, optionally led by
/// the one usage line of the verb.
fn refused(o: &Output, what: &str) {
    assert_eq!(code(o), 2, "{what}: exit {} with stdout {:?} and stderr {}", code(o), out(o), err(o));
    assert_eq!(out(o), "", "{what}: stdout is not empty");
    let text = err(o);
    let lines: Vec<&str> = text.trim_end().lines().collect();
    let usage = if lines.first().is_some_and(|l| l.starts_with("usage: harness recover ")) { 1 } else { 0 };
    assert!(lines.len() == usage + 1 && lines[usage].starts_with("harness: error: "), "{what}: stderr: {text}");
}

// ---------------------------------------------------------------- AC 1: crash then restart

/// One git call in a scratch repo: no hooks, GIT_DIR, GIT_WORK_TREE, GIT_INDEX_FILE and GIT_COMMON_DIR not inherited, no stdin, fixed identity.
fn git(dir: &Path, args: &[&str]) -> String {
    let mut c = Command::new("git");
    let contact = format!("user.email=t{}scratch", '@');
    c.arg("-C").arg(dir).args(["-c", "core.hooksPath=/dev/null", "-c", "user.name=t", "-c", contact.as_str()]).args(args);
    for k in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR"] {
        c.env_remove(k);
    }
    let o = c.stdin(Stdio::null()).output().unwrap();
    assert!(o.status.success(), "scratch git call failed: {:?} {:?}", args, String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// A scratch repo with one tracked file and one commit, upkeep off.
fn repo(d: &Path) -> (PathBuf, String) {
    let r = d.join("R");
    fs::create_dir_all(&r).unwrap();
    git(&r, &["init", "-q"]);
    for (k, v) in [("maintenance.auto", "false"), ("gc.auto", "0"), ("gc.autoDetach", "false")] {
        git(&r, &["config", k, v]);
    }
    fs::write(r.join("f.txt"), "one").unwrap();
    git(&r, &["add", "f.txt"]);
    git(&r, &["commit", "-q", "-m", "one"]);
    let head = git(&r, &["rev-parse", "HEAD"]);
    (r, head)
}

/// The `workspace create` line for one ticket; `w` and `md` are created empty first.
fn workspace(d: &Path, r: &Path, head: &str, id: &str) {
    let t = ticket_file(d, id);
    let (w, md) = (d.join("W"), d.join("M"));
    fs::create_dir_all(&w).unwrap();
    fs::create_dir_all(&md).unwrap();
    let o = run(&["workspace", "create", &path_text(&t), "--repo-map", &format!("r={}", r.display()), "--base", head, "--workspace-root", &path_text(&w), "--manifest-dir", &path_text(&md)]);
    assert_eq!(code(&o), 0, "create: {}", err(&o));
    assert!(out(&o).starts_with(&format!("workspace=created ticket={id} ")), "{}", out(&o));
}

#[test]
fn recover_after_kill9() {
    let d = tmp("kill9");
    let (r, head) = repo(&d);
    workspace(&d, &r, &head, "t1");
    let seat = Seat {
        d: d.clone(),
        root: r,
        md: d.join("M"),
        lanes: d.join("L"),
        logs: d.join("K"),
        log: d.join("K").join("t1.events.jsonl"),
        cfg: config(&d, 1),
    };
    fs::create_dir_all(&seat.lanes).unwrap();
    fs::create_dir_all(&seat.logs).unwrap();
    fs::write(&seat.log, b"").unwrap();
    claim(&seat, "t1");
    let mut g = Guard::default();
    // `harness process start` of `sleep 300` in the ticket's worktree; tab-separated `<id>`, `<pid>`, `<start_ms>`.
    let cwd = d.join("W").join("t1").join("tree");
    let o = run(&["process", "start", "t1", "--id", "sleep-1", "--cwd", &path_text(&cwd), "--dir", &path_text(&seat.md), "--", "/bin/sleep", "300"]);
    assert_eq!(code(&o), 0, "process start: {}", err(&o));
    let first = out(&o).lines().next().expect("start printed a line").to_string();
    let pid: u32 = first.split('\t').nth(1).expect("the start line names the pid").parse().unwrap();
    g.add(pid);
    assert!(poll(5_000, || alive(pid)), "the started sleep is not alive");
    // The crash: `kill -9` of that pid. The supervisor's waiter reaps the program once it dies; a
    // zombie would still answer `kill -0`, so the test waits (bounded) for the pid to be provably gone.
    let k = Command::new("kill").arg("-9").arg("--").arg(pid.to_string()).stdin(Stdio::null()).output().unwrap();
    assert!(k.status.success(), "kill -9 of {pid}: {}", String::from_utf8_lossy(&k.stderr));
    assert!(poll(20_000, || !alive(pid)), "the killed pid still answers kill -0 after 20 s (not reaped)");
    // The bytes taken just after the kill.
    let before = snapshot(&seat);
    assert!(before.iter().any(|(p, _, _)| p == "M/t1.jsonl"), "{before:?}");

    let o = recover(&seat, "t1");
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(err(&o), "", "a state of held prints nothing on stderr");
    assert_eq!(out(&o).trim_end(), "recover ticket=t1 lane=1 manifest=clean frag=none log=clean logfrag=none live=0 dead=1 unknown=0 state=held");
    let f = fields_of(&o);
    assert_eq!(f["lane"], "1");
    assert_eq!(f["manifest"], "clean");
    assert_eq!(f["live"], "0");
    assert_eq!(f["dead"], "1");
    assert_eq!(f["unknown"], "0");
    assert_eq!(f["state"], "held");
    // A second run answers the same line: the verb writes nothing, so it changes nothing it reads.
    let again = recover(&seat, "t1");
    assert_eq!(out(&again), out(&o));
    assert_eq!(snapshot(&seat), before, "recover changed the manifest dir, the lanes dir or the log folder");

    let rel = run(&["lane", "release", "t1", "--lanes-dir", &path_text(&seat.lanes), "--config", &path_text(&seat.cfg)]);
    assert_eq!(code(&rel), 0, "release: {}", err(&rel));
    let o = recover(&seat, "t1");
    assert_eq!(code(&o), 0, "{}", err(&o));
    let f = fields_of(&o);
    assert_eq!(f["lane"], "none");
    assert_eq!(f["state"], "inactive");
    assert_eq!(f["dead"], "1");
    // The release alone removed the lane file; the manifest and the log are still the bytes taken after the kill.
    let after = snapshot(&seat);
    let keep: Vec<_> = after.iter().filter(|(p, _, _)| !p.starts_with("L/")).cloned().collect();
    let want: Vec<_> = before.iter().filter(|(p, _, _)| !p.starts_with("L/")).cloned().collect();
    assert_eq!(keep, want);
    assert!(after.iter().filter(|(p, _, _)| p.starts_with("L/")).count() == before.iter().filter(|(p, _, _)| p.starts_with("L/")).count() - 1);
}

// ---------------------------------------------------------------- AC 2: liveness and the state rule

#[test]
fn recover_live_pid_is_active() {
    let seat = seat("live", 4);
    init(&seat, "t");
    let mut g = Guard::default();
    let pid = spawn_sleep(&mut g) as u64;
    let start = manifest::process_start_ms(pid).unwrap();
    add_process(&seat, "t", "w", pid, start);
    let o = recover(&seat, "t");
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(out(&o).trim_end(), "recover ticket=t lane=none manifest=clean frag=none log=clean logfrag=none live=1 dead=0 unknown=0 state=active");
    assert!(alive(pid as u32), "recover signalled a live process");
    drop(g);
}

/// A seat with one live `sleep` entry, and the guard that kills it.
fn live_seat(tag: &str) -> (Seat, Guard, u64) {
    let seat = seat(tag, 4);
    init(&seat, "t");
    let mut g = Guard::default();
    let pid = spawn_sleep(&mut g) as u64;
    let start = manifest::process_start_ms(pid).unwrap();
    add_process(&seat, "t", "w", pid, start);
    (seat, g, pid)
}

#[test]
fn recover_unknown_probe_is_exit_3() {
    let (seat, g, pid) = live_seat("unknown-probe");
    let missing_helper = seat.d.join("no-such-kill-helper");
    assert!(!missing_helper.exists());
    // No flag and no env var: the library door takes the probe helper path, here a file that is not there.
    let v = recover::recover_at("t", &seat.md, &seat.lanes, &path_text(&seat.cfg), &seat.log, &missing_helper).unwrap();
    assert_eq!(v.code, 3);
    let f = fields(&v.line);
    assert_eq!(f["live"], "0");
    assert_eq!(f["dead"], "0");
    assert_eq!(f["unknown"], "1");
    assert_eq!(f["state"], "unknown");
    assert_eq!(v.reason.as_deref().map(|r| r.contains("could not be classified")), Some(true));
    // The twin: the same entry through the real helper is live.
    let o = recover(&seat, "t");
    assert_eq!(code(&o), 0);
    assert_eq!(fields_of(&o)["live"], "1");
    assert!(alive(pid as u32));
    drop(g);
}

/// The lowest pid from 2 to 1024 whose `kill -0` probe answers "not permitted" (a process of another user).
/// `None` when no pid in that range answers that, e.g. when the test runs as root.
fn denied_pid() -> Option<u32> {
    (2..=1024).find(|pid| {
        let o = Command::new("/bin/kill").arg("-0").arg(pid.to_string()).stdin(Stdio::null()).output().unwrap();
        let say = String::from_utf8_lossy(&o.stderr).to_ascii_lowercase();
        !o.status.success() && (say.contains("not permitted") || say.contains("permission"))
    })
}

#[test]
fn recover_denied_pid_is_unknown() {
    // A pid of ANOTHER user: the probe answers "not permitted", which proves neither that the pid is the
    // recorded process nor that it is gone, so the entry is unknown (never live, never dead).
    let Some(pid) = denied_pid() else {
        eprintln!("recover_denied_pid_is_unknown: skipped, no pid from 2 to 1024 answers 'not permitted' (for example when the test runs as root)");
        return;
    };
    let seat = seat("denied", 4);
    init(&seat, "t");
    add_process(&seat, "t", "w", pid as u64, 1);
    let o = recover(&seat, "t");
    assert_eq!(code(&o), 3, "{}", err(&o));
    let f = fields_of(&o);
    assert_eq!(f["live"], "0");
    assert_eq!(f["dead"], "0");
    assert_eq!(f["unknown"], "1");
    assert_eq!(f["state"], "unknown");
    assert_eq!(recover::count_pid(Path::new("/bin/kill"), pid as u64, 1), recover::Counts { live: 0, dead: 0, unknown: 1 });
}

#[test]
fn recover_pid_one_is_not_an_entry() {
    // The manifest reader refuses a pid of 1 on a line ("pid must be an integer > 1": signalling it would hit
    // init), so pid 1 can never be a process entry: the writer refuses it, and a line planted with it is
    // corruption. The Denied case above is built instead on the lowest pid from 2 to 1024 whose `kill -0`
    // probe answers "not permitted" (a process of another user).
    let seat = seat("pid-one", 4);
    init(&seat, "t");
    let e = manifest::apply(&seat.md, "t", &Op::AddProcess { id: "w", pid: 1, pid_start_ms: 1 }, 9).unwrap_err();
    assert!(e.to_string().contains("pid must be an integer > 1"), "{e}");
    let file = seat.md.join("t.jsonl");
    let mut bytes = fs::read(&file).unwrap();
    bytes.extend_from_slice(b"{\"v\":1,\"op\":\"add\",\"ticket\":\"t\",\"id\":\"w\",\"class\":\"process\",\"pid\":1,\"pid_start_ms\":1,\"ts_ms\":9}\n");
    fs::write(&file, &bytes).unwrap();
    let o = recover(&seat, "t");
    assert_eq!(code(&o), 2, "{}", err(&o));
    let f = fields_of(&o);
    assert_eq!((f["manifest"].as_str(), f["state"].as_str()), ("corrupt", "unknown"));
}

#[test]
fn recover_corrupt_files_are_unknown_exit_2() {
    let root_line = || manifest::Line::Root { ticket: "t".to_string(), path: "/placeholder/root".to_string(), ts_ms: 1 }.encode().unwrap();
    let cases: Vec<(&str, bool, Vec<u8>, &str, &str)> = vec![
        ("a bad complete line", true, [root_line().as_bytes(), b"{\"v\":1,\"op\":\"nope\"}\n"].concat(), "corrupt", "none"),
        ("invalid utf-8 on a complete line", true, [root_line().as_bytes(), b"\xff\n"].concat(), "corrupt", "none"),
        ("an add before init", true, b"{\"v\":1,\"op\":\"add\",\"ticket\":\"t\",\"id\":\"n\",\"class\":\"port\",\"port\":8080,\"ts_ms\":2}\n".to_vec(), "corrupt", "none"),
        ("a line of another ticket", true, [root_line().as_bytes(), b"{\"v\":1,\"op\":\"add\",\"ticket\":\"other\",\"id\":\"n\",\"class\":\"port\",\"port\":8080,\"ts_ms\":2}\n"].concat(), "corrupt", "none"),
        ("a repeated live id", true, [root_line().as_bytes(), b"{\"v\":1,\"op\":\"add\",\"ticket\":\"t\",\"id\":\"n\",\"class\":\"port\",\"port\":8080,\"ts_ms\":2}\n".as_slice(), b"{\"v\":1,\"op\":\"add\",\"ticket\":\"t\",\"id\":\"n\",\"class\":\"port\",\"port\":8081,\"ts_ms\":3}\n"].concat(), "corrupt", "none"),
        ("a 0-byte manifest (an init that did not land)", true, Vec::new(), "corrupt", "none"),
        ("corruption wins over a torn tail", true, [b"{\"v\":1,\"op\":\"nope\"}\n", root_line().trim_end().as_bytes()].concat(), "corrupt", "none"),
        ("a bad complete line on the log", false, b"{\"v\":2,\"kind\":\"nope\"}\n".to_vec(), "corrupt", "none"),
        ("a whole valid line of another version on the log", false, b"{\"v\":1,\"kind\":\"escalation\",\"ts_ms\":9,\"run_id\":\"r\",\"ticket\":\"t\",\"repo\":\"r\",\"reason\":\"x\",\"role\":\"builder\",\"model\":\"m\"}\n".to_vec(), "corrupt", "none"),
    ];
    for (what, on_manifest, plant, want, frag) in cases {
        let seat = seat("corrupt", 4);
        init(&seat, "t");
        let target = if on_manifest { seat.md.join("t.jsonl") } else { seat.log.clone() };
        fs::write(&target, &plant).unwrap();
        let before = snapshot(&seat);
        let o = recover(&seat, "t");
        assert_eq!(code(&o), 2, "{what}: {}", err(&o));
        let text = out(&o);
        assert!(text.lines().count() == 1, "{what}: {text:?}");
        let f = fields(text.trim_end());
        let field = if on_manifest { &f["manifest"] } else { &f["log"] };
        assert_eq!((field.as_str(), f["state"].as_str(), f["frag"].as_str(), f["logfrag"].as_str()), (want, "unknown", if on_manifest { frag } else { "none" }, if on_manifest { "none" } else { frag }), "{what}: {text}");
        assert_eq!((f["live"].as_str(), f["dead"].as_str(), f["unknown"].as_str()), ("0", "0", "0"), "{what}: a damaged read carries no entry");
        assert!(err(&o).contains("corrupt"), "{what}: stderr names the corruption: {}", err(&o));
        assert_eq!(snapshot(&seat), before, "{what}: recover changed a file");
    }
}

// ---------------------------------------------------------------- AC 3: lanes read back

#[test]
fn recover_parked_ticket() {
    let seat = seat("parked", 4);
    init(&seat, "t");
    claim(&seat, "t");
    let p = run(&["lane", "park", "t", "--lanes-dir", &path_text(&seat.lanes), "--config", &path_text(&seat.cfg)]);
    assert_eq!(code(&p), 0, "park: {}", err(&p));
    assert!(out(&p).contains("ticket=t parked lane=1"));
    let o = recover(&seat, "t");
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(out(&o).trim_end(), "recover ticket=t lane=parked manifest=clean frag=none log=clean logfrag=none live=0 dead=0 unknown=0 state=parked");
}

#[test]
fn recover_live_and_parked_prints_live_lane() {
    let seat = seat("live-and-parked", 4);
    init(&seat, "t");
    claim(&seat, "t");
    let p = run(&["lane", "park", "t", "--lanes-dir", &path_text(&seat.lanes), "--config", &path_text(&seat.cfg)]);
    assert_eq!(code(&p), 0, "park: {}", err(&p));
    let parked_path = seat.lanes.join("parked-t");
    let parked_bytes = fs::read(&parked_path).unwrap();
    // Claim again, then restore the parked file (simulating a claim whose parked-file removal failed).
    claim(&seat, "t");
    fs::write(&parked_path, &parked_bytes).unwrap();
    let o = recover(&seat, "t");
    assert_eq!(code(&o), 0, "{}", err(&o));
    let f = fields_of(&o);
    assert_eq!((f["lane"].as_str(), f["state"].as_str()), ("1", "held"));
}

#[test]
fn recover_other_ticket_lane_ignored() {
    let seat = seat("other-lane", 4);
    init(&seat, "ticket-a");
    init(&seat, "ticket-b");
    claim(&seat, "ticket-b");
    let o = recover(&seat, "ticket-a");
    assert_eq!(code(&o), 0, "{}", err(&o));
    let f = fields_of(&o);
    assert_eq!(f["ticket"], "ticket-a");
    assert_eq!(f["lane"], "none");
    assert_eq!(f["state"], "inactive");
    // The twin: the ticket that holds the lane prints it.
    let f = fields_of(&recover(&seat, "ticket-b"));
    assert_eq!((f["lane"].as_str(), f["state"].as_str()), ("1", "held"));
}

#[test]
fn recover_bad_lanes_dir_exit_2() {
    let seat = seat("bad-lanes", 4);
    init(&seat, "t");
    fs::write(seat.lanes.join("lane-9"), "lane-record v1\nticket=t\nrepo_id=r\nscope=a\n").unwrap();
    let before = snapshot(&seat);
    let o = recover(&seat, "t");
    assert_eq!(code(&o), 2, "{}", err(&o));
    assert_eq!(out(&o), "");
    assert_eq!(snapshot(&seat), before);
    // A damaged record under a legal name is refused the same way.
    fs::write(seat.lanes.join("lane-1"), "lane-record v1\nticket=t\nrepo_id=r\nsco").unwrap();
    let _ = fs::remove_file(seat.lanes.join("lane-9"));
    let o = recover(&seat, "t");
    assert_eq!(code(&o), 2);
    assert_eq!(out(&o), "");
}

// ---------------------------------------------------------------- the library door: the state field

/// `recover_at` through the kill helper the command passes: `state` is the expected variant and the `state=`
/// field of the line; the code is the one of that row.
fn verdict_is(seat: &Seat, want: recover::State, code: i32, what: &str) -> recover::Verdict {
    let helper = Path::new(recover::KILL_HELPER);
    let v = recover::recover_at("t", &seat.md, &seat.lanes, &path_text(&seat.cfg), &seat.log, helper).unwrap();
    assert_eq!(v.state, want, "{what}: {}", v.line);
    assert_eq!(fields(&v.line)["state"], v.state.as_str(), "{what}: {}", v.line);
    assert_eq!(v.code, code, "{what}: {}", v.line);
    v
}

#[test]
fn recover_verdict_carries_state() {
    assert_eq!(recover::KILL_HELPER, "/bin/kill");
    let fresh = |tag: &str| {
        let s = seat(tag, 4);
        init(&s, "t");
        s
    };

    let s = fresh("state-inactive");
    verdict_is(&s, recover::State::Inactive, 0, "no lane");

    let s = fresh("state-no-log");
    fs::remove_file(&s.log).unwrap();
    let v = verdict_is(&s, recover::State::Inactive, 0, "no lane and no log file");
    assert_eq!(fields(&v.line)["log"], "missing", "{}", v.line);

    let s = fresh("state-held");
    claim(&s, "t");
    verdict_is(&s, recover::State::Held, 0, "claimed");

    let s = fresh("state-parked");
    claim(&s, "t");
    let p = run(&["lane", "park", "t", "--lanes-dir", &path_text(&s.lanes), "--config", &path_text(&s.cfg)]);
    assert_eq!(code(&p), 0, "park: {}", err(&p));
    verdict_is(&s, recover::State::Parked, 0, "parked");

    let (s, g, _) = live_seat("state-active");
    verdict_is(&s, recover::State::Active, 0, "a live pid");
    drop(g);

    let s = fresh("state-torn");
    plant(&s, true, RAW_MANIFEST);
    verdict_is(&s, recover::State::Unknown, 3, "a torn manifest tail");

    let s = fresh("state-corrupt");
    plant(&s, true, b"{not json}\n");
    verdict_is(&s, recover::State::Unknown, 2, "a corrupt manifest line");
}

// ---------------------------------------------------------------- AC 4: pid reuse and empty files

#[test]
fn recover_reused_pid_is_dead() {
    let seat = seat("reused", 4);
    init(&seat, "t");
    let mut g = Guard::default();
    let pid = spawn_sleep(&mut g) as u64;
    let start = manifest::process_start_ms(pid).unwrap();
    // 10 000 ms off the real start time: past the start-time compare's tolerance (exact on Linux, 2000 ms elsewhere).
    add_process(&seat, "t", "w", pid, start + 10_000);
    let o = recover(&seat, "t");
    assert_eq!(code(&o), 0, "{}", err(&o));
    let f = fields_of(&o);
    assert_eq!((f["live"].as_str(), f["dead"].as_str(), f["unknown"].as_str()), ("0", "1", "0"));
    assert_eq!(f["state"], "inactive");
    assert!(alive(pid as u32), "the sleep did not keep running");
    drop(g);
}

#[test]
fn recover_empty_files_clean() {
    let seat = seat("empty", 4);
    init(&seat, "t");
    assert_eq!(fs::read(&seat.log).unwrap(), Vec::<u8>::new());
    let o = recover(&seat, "t");
    assert_eq!(code(&o), 0, "{}", err(&o));
    let text = out(&o).trim_end().to_string();
    assert!(text.contains(" manifest=clean frag=none log=clean logfrag=none live=0 dead=0 unknown=0 "), "{text}");
    assert!(text.ends_with("state=inactive"), "{text}");
}

// ---------------------------------------------------------------- AC 5: torn tails reported, nothing written

#[test]
fn recover_torn_tail_kinds() {
    // 17 bytes, none a newline: the start of a manifest `add` line and of a log record whose write was cut.
    let raw_manifest: &[u8] = b"{\"v\":1,\"op\":\"add\"";
    let raw_log: &[u8] = b"{\"v\":2,\"kind\":\"ch";
    assert_eq!((raw_manifest.len(), raw_log.len()), (17, 17));
    // A whole valid line whose newline did not land.
    let whole_manifest = manifest::Line::Remove { ticket: "t".to_string(), id: "n".to_string(), ts_ms: 9 }.encode().unwrap();
    let whole_log = "{\"v\":2,\"kind\":\"escalation\",\"ts_ms\":9,\"run_id\":\"r\",\"ticket\":\"t\",\"repo\":\"r\",\"reason\":\"x\",\"role\":\"builder\",\"model\":\"m\"}\n";
    /// One torn-tail plant: the fragment appended to the manifest or to the log, and the four fields it must print.
    struct Torn {
        what: &'static str,
        on_manifest: bool,
        tail: Vec<u8>,
        manifest: &'static str,
        frag: &'static str,
        log: &'static str,
        logfrag: &'static str,
    }
    let cases: Vec<Torn> = vec![
        Torn { what: "raw tail on the manifest", on_manifest: true, tail: raw_manifest.to_vec(), manifest: "torn", frag: "raw", log: "clean", logfrag: "none" },
        Torn { what: "parsable tail on the manifest", on_manifest: true, tail: whole_manifest.trim_end().as_bytes().to_vec(), manifest: "torn", frag: "parsable", log: "clean", logfrag: "none" },
        Torn { what: "whole line of another ticket on the manifest", on_manifest: true, tail: manifest::Line::Remove { ticket: "other".to_string(), id: "n".to_string(), ts_ms: 9 }.encode().unwrap().trim_end().as_bytes().to_vec(), manifest: "torn", frag: "raw", log: "clean", logfrag: "none" },
        Torn { what: "raw tail on the log", on_manifest: false, tail: raw_log.to_vec(), manifest: "clean", frag: "none", log: "torn", logfrag: "raw" },
        Torn { what: "parsable tail on the log", on_manifest: false, tail: whole_log.trim_end().as_bytes().to_vec(), manifest: "clean", frag: "none", log: "torn", logfrag: "parsable" },
    ];
    for case in cases {
        let Torn { what, on_manifest, tail, manifest: m, frag, log: l, logfrag } = case;
        let seat = seat("torn", 4);
        init(&seat, "t");
        manifest::apply(&seat.md, "t", &Op::AddPort { id: "n", port: 8080 }, 5).unwrap();
        let target = if on_manifest { seat.md.join("t.jsonl") } else { seat.log.clone() };
        let mut bytes = fs::read(&target).unwrap();
        bytes.extend_from_slice(&tail);
        fs::write(&target, &bytes).unwrap();
        let before = snapshot(&seat);
        let o = recover(&seat, "t");
        assert_eq!(code(&o), 3, "{what}: {}", err(&o));
        let text = out(&o).trim_end().to_string();
        assert!(text.starts_with("recover ticket=t lane=none "), "{what}: {text}");
        assert_eq!(
            (fields(&text)["manifest"].as_str(), fields(&text)["frag"].as_str(), fields(&text)["log"].as_str(), fields(&text)["logfrag"].as_str(), fields(&text)["state"].as_str()),
            (m, frag, l, logfrag, "unknown"),
            "{what}: {text}"
        );
        assert!(err(&o).contains("torn tail"), "{what}: {}", err(&o));
        // A second run on the same files answers the same line and still writes nothing.
        assert_eq!(out(&recover(&seat, "t")), out(&o));
        assert_eq!(snapshot(&seat), before, "{what}: the file list or a sha256 changed");
    }
}

// ---------------------------------------------------------------- --apply: the cut of a raw torn tail

/// The 17 raw bytes of a manifest `add` line whose write was cut, and the 9 raw bytes of a log record.
const RAW_MANIFEST: &[u8] = b"{\"v\":1,\"op\":\"add\"";
const RAW_LOG: &[u8] = b"{\"v\":2,\"k";

/// The quarantine folder `Q` of a seat, made empty.
fn quarantine(seat: &Seat) -> PathBuf {
    let q = seat.d.join("Q");
    let _ = fs::create_dir(&q);
    q
}

/// `harness recover <ticket> --quarantine-dir <q> --apply [--ts-ms <n>]`.
fn apply(seat: &Seat, q: &Path, ts_ms: u64) -> Output {
    run(&["recover", "t", "--manifest-dir", &path_text(&seat.md), "--lanes-dir", &path_text(&seat.lanes), "--config", &path_text(&seat.cfg), "--log", &path_text(&seat.log), "--quarantine-dir", &path_text(q), "--apply", "--ts-ms", &ts_ms.to_string()])
}

/// Append `tail` to the manifest or to the log; gives the bytes the file held ahead of the tail.
fn plant(seat: &Seat, on_manifest: bool, tail: &[u8]) -> Vec<u8> {
    let target = if on_manifest { seat.md.join("t.jsonl") } else { seat.log.clone() };
    let ahead = fs::read(&target).unwrap();
    let mut bytes = ahead.clone();
    bytes.extend_from_slice(tail);
    fs::write(&target, &bytes).unwrap();
    ahead
}

/// The file names under a folder, sorted; an empty list when the folder is not there.
fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir).map(|rd| rd.map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    v.sort();
    v
}

/// The park folder `<q>/@recover/t`.
fn park(q: &Path) -> PathBuf {
    q.join("@recover").join("t")
}

/// The file list and the sha256 of the manifest dir, the lanes dir, the log folder and the quarantine folder.
fn snapshot_with_q(seat: &Seat, q: &Path) -> Vec<(String, u64, String)> {
    let mut v = snapshot(seat);
    walk(q, &seat.d, &mut v);
    v
}

#[test]
fn recover_apply_cuts_manifest_tail() {
    let seat = seat("apply-manifest", 4);
    init(&seat, "t");
    let q = quarantine(&seat);
    let ahead = plant(&seat, true, RAW_MANIFEST);
    let o = apply(&seat, &q, 1000);
    assert_eq!(code(&o), 0, "{}", err(&o));
    let frag = park(&q).join("manifest-1000.frag");
    assert_eq!(fs::read(&frag).unwrap(), RAW_MANIFEST, "the park file holds the planted bytes");
    assert_eq!(mode(&frag), 0o600);
    assert_eq!(names(&park(&q)), vec!["manifest-1000.frag".to_string()], "one park file");
    assert_eq!(fs::read(seat.md.join("t.jsonl")).unwrap(), ahead, "the manifest is its bytes from ahead of the plant");
    // The line is the state read after the cut: a run with no --apply answers the same line.
    let f = fields_of(&o);
    assert_eq!((f["manifest"].as_str(), f["frag"].as_str(), f["state"].as_str()), ("clean", "none", "inactive"));
    assert_eq!(out(&recover(&seat, "t")), out(&o));
    assert_eq!(err(&o), "");
    // Writes work again.
    let v = run(&["manifest", "verify", "t", "--dir", &path_text(&seat.md)]);
    assert_eq!(code(&v), 0, "verify: {}", err(&v));
    let a = run(&["manifest", "add", "t", "--port", "8081", "--class", "port", "--id", "n2", "--dir", &path_text(&seat.md)]);
    assert_eq!(code(&a), 0, "add: {}", err(&a));
    assert_eq!(code(&run(&["manifest", "verify", "t", "--dir", &path_text(&seat.md)])), 0);
}

#[test]
fn recover_apply_cuts_log_tail() {
    let seat = seat("apply-log", 4);
    init(&seat, "t");
    let q = quarantine(&seat);
    let ahead = plant(&seat, false, RAW_LOG);
    assert_eq!(RAW_LOG.len(), 9);
    let mfile = fs::read(seat.md.join("t.jsonl")).unwrap();
    let o = apply(&seat, &q, 1000);
    assert_eq!(code(&o), 0, "{}", err(&o));
    let frag = park(&q).join("log-1000.frag");
    assert_eq!(fs::read(&frag).unwrap(), RAW_LOG, "the park file holds the planted bytes");
    assert_eq!(mode(&frag), 0o600);
    assert_eq!(fs::read(&seat.log).unwrap(), ahead, "the log is its bytes from ahead of the plant");
    assert_eq!(fs::read(seat.md.join("t.jsonl")).unwrap(), mfile, "the manifest is not touched");
    let f = fields_of(&o);
    assert_eq!((f["log"].as_str(), f["logfrag"].as_str()), ("clean", "none"));
    assert_eq!(out(&recover(&seat, "t")), out(&o));
    // Writes work again.
    let v = run(&["events", "verify", "--log", &path_text(&seat.log)]);
    assert_eq!(code(&v), 0, "verify: {}", err(&v));
    let a = run(&["events", "append", "--log", &path_text(&seat.log), "--kind", "escalation", "--ticket", "t", "--repo", "r", "--reason", "x", "--role", "builder", "--model", "m"]);
    assert_eq!(code(&a), 0, "append: {}", err(&a));
}

/// A manifest that holds nothing but a fragment is refused: a cut would leave no root line.
#[test]
fn recover_apply_refuses_fragment_only_manifest() {
    let seat = seat("apply-fragment", 4);
    init(&seat, "t");
    let q = quarantine(&seat);
    fs::write(seat.md.join("t.jsonl"), RAW_MANIFEST).unwrap();
    let o = apply(&seat, &q, 1000);
    assert_eq!(code(&o), 2, "{}", err(&o));
    assert_eq!(out(&o), "");
    assert_eq!(err(&o), "recover: the manifest holds nothing but a fragment; not cut\n");
    assert_eq!(fs::read(seat.md.join("t.jsonl")).unwrap(), RAW_MANIFEST);
    assert_eq!(names(&q), Vec::<String>::new(), "no park file, no park folder");
}

#[test]
fn recover_quarantine_dir_without_apply_writes_nothing() {
    let seat = seat("apply-off", 4);
    init(&seat, "t");
    let q = quarantine(&seat);
    plant(&seat, true, RAW_MANIFEST);
    plant(&seat, false, RAW_LOG);
    let before = snapshot_with_q(&seat, &q);
    let o = run(&["recover", "t", "--manifest-dir", &path_text(&seat.md), "--lanes-dir", &path_text(&seat.lanes), "--config", &path_text(&seat.cfg), "--log", &path_text(&seat.log), "--quarantine-dir", &path_text(&q)]);
    assert_eq!(code(&o), 3, "{}", err(&o));
    assert_eq!(snapshot_with_q(&seat, &q), before, "the file list or a sha256 changed");
    // `--ts-ms` without `--apply` (with or without `--quarantine-dir`) cuts nothing too.
    let o = run(&["recover", "t", "--manifest-dir", &path_text(&seat.md), "--lanes-dir", &path_text(&seat.lanes), "--config", &path_text(&seat.cfg), "--log", &path_text(&seat.log), "--quarantine-dir", &path_text(&q), "--ts-ms", "1000"]);
    assert_eq!(code(&o), 3, "{}", err(&o));
    assert_eq!(snapshot_with_q(&seat, &q), before, "the file list or a sha256 changed");
    let o = run(&["recover", "t", "--manifest-dir", &path_text(&seat.md), "--lanes-dir", &path_text(&seat.lanes), "--config", &path_text(&seat.cfg), "--log", &path_text(&seat.log), "--ts-ms", "1000"]);
    assert_eq!(code(&o), 3, "{}", err(&o));
    assert_eq!(snapshot_with_q(&seat, &q), before, "the file list or a sha256 changed");
}

/// Clean files with `--apply`: the line and its code, and no park folder, no file changed.
#[test]
fn recover_apply_on_clean_files_writes_nothing() {
    let seat = seat("apply-clean", 4);
    init(&seat, "t");
    let q = quarantine(&seat);
    let before = snapshot_with_q(&seat, &q);
    let o = apply(&seat, &q, 1000);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(out(&o), out(&recover(&seat, "t")));
    assert_eq!(snapshot_with_q(&seat, &q), before, "the file list or a sha256 changed");
}

#[test]
fn recover_apply_readonly_quarantine_cuts_nothing() {
    if is_root() {
        eprintln!("skipped: running as root, mode 0500 does not stop the park folder from being made");
        return;
    }
    let seat = seat("apply-readonly", 4);
    init(&seat, "t");
    let q = quarantine(&seat);
    plant(&seat, true, RAW_MANIFEST);
    plant(&seat, false, RAW_LOG);
    let (mfile, log) = (fs::read(seat.md.join("t.jsonl")).unwrap(), fs::read(&seat.log).unwrap());
    fs::set_permissions(&q, fs::Permissions::from_mode(0o500)).unwrap();
    let o = apply(&seat, &q, 1000);
    fs::set_permissions(&q, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(code(&o), 2, "{}", err(&o));
    assert_eq!(out(&o), "");
    assert_eq!(err(&o), "recover: manifest not cut: @recover could not be made (permission denied)\n");
    assert_eq!((fs::read(seat.md.join("t.jsonl")).unwrap(), fs::read(&seat.log).unwrap()), (mfile, log), "a byte changed");
    assert_eq!(names(&q), Vec::<String>::new(), "no park folder");
}

#[test]
fn recover_apply_refuses_quarantine_link() {
    let seat = seat("apply-link", 4);
    init(&seat, "t");
    let q = quarantine(&seat);
    let elsewhere = seat.d.join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    plant(&seat, true, RAW_MANIFEST);
    let (mfile, log) = (fs::read(seat.md.join("t.jsonl")).unwrap(), fs::read(&seat.log).unwrap());
    let whole = || (fs::read(seat.md.join("t.jsonl")).unwrap(), fs::read(&seat.log).unwrap());

    // A link as --quarantine-dir.
    let link_q = seat.d.join("Q-link");
    symlink(&q, &link_q).unwrap();
    refused(&apply(&seat, &link_q, 1000), "a link as the quarantine dir");
    assert_eq!(refusal_reason(&err(&apply(&seat, &link_q, 1000))), Some("--quarantine-dir must be a real directory (a link is refused)"));

    // A link at @recover.
    symlink(&elsewhere, q.join("@recover")).unwrap();
    let o = apply(&seat, &q, 1000);
    assert_eq!(code(&o), 2, "{}", err(&o));
    assert_eq!(out(&o), "");
    assert_eq!(err(&o), "recover: manifest not cut: @recover is a link\n");

    // A link at @recover/t.
    let _ = fs::remove_file(q.join("@recover"));
    fs::create_dir(q.join("@recover")).unwrap();
    symlink(&elsewhere, park(&q)).unwrap();
    let o = apply(&seat, &q, 1000);
    assert_eq!(code(&o), 2, "{}", err(&o));
    assert_eq!(out(&o), "");
    assert_eq!(err(&o), "recover: manifest not cut: @recover/<ticket> is a link\n");

    // The two runs that reached the park made no park file in the link target; nothing was cut.
    assert_eq!(names(&elsewhere), Vec::<String>::new(), "no .frag behind the link");
    assert_eq!(whole(), (mfile, log), "a byte changed");
    assert!(!park(&q).join("manifest-1000.frag").exists());
    // The twin: a real ticket folder lets the same run cut.
    let _ = fs::remove_file(park(&q));
    let o = apply(&seat, &q, 1000);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(fs::read(park(&q).join("manifest-1000.frag")).unwrap(), RAW_MANIFEST);
}

#[test]
fn recover_apply_keeps_existing_frag() {
    let seat = seat("apply-taken", 4);
    init(&seat, "t");
    let q = quarantine(&seat);
    let ahead = plant(&seat, true, RAW_MANIFEST);
    let planted = fs::read(seat.md.join("t.jsonl")).unwrap();
    fs::create_dir_all(park(&q)).unwrap();
    fs::write(park(&q).join("manifest-1000.frag"), b"planted-by-hand").unwrap();
    let o = apply(&seat, &q, 1000);
    assert_eq!(code(&o), 2, "{}", err(&o));
    assert_eq!(out(&o), "");
    assert_eq!(err(&o), "recover: manifest not cut: a park file of that name is there and is not overwritten\n");
    assert_eq!(fs::read(park(&q).join("manifest-1000.frag")).unwrap(), b"planted-by-hand", "the planted park file keeps its bytes");
    assert_eq!(fs::read(seat.md.join("t.jsonl")).unwrap(), planted, "the tail was not cut");
    assert_eq!(planted.len(), ahead.len() + RAW_MANIFEST.len());
    // The twin: another stamp parks and cuts.
    let o = apply(&seat, &q, 1001);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(names(&park(&q)), vec!["manifest-1000.frag".to_string(), "manifest-1001.frag".to_string()]);
    assert_eq!(fs::read(seat.md.join("t.jsonl")).unwrap(), ahead);
}

#[test]
fn recover_apply_log_step_fails_after_manifest_cut() {
    let seat = seat("apply-log-fails", 4);
    init(&seat, "t");
    let q = quarantine(&seat);
    let m_ahead = plant(&seat, true, RAW_MANIFEST);
    let m_tail = fs::read(seat.md.join("t.jsonl")).unwrap()[m_ahead.len()..].to_vec();
    plant(&seat, false, RAW_LOG);
    let log_planted = fs::read(&seat.log).unwrap();
    fs::create_dir_all(park(&q)).unwrap();
    fs::write(park(&q).join("log-1000.frag"), b"planted-by-hand").unwrap();
    let o = apply(&seat, &q, 1000);
    assert_eq!(code(&o), 2, "{}", err(&o));
    assert_eq!(out(&o), "");
    assert!(err(&o).starts_with("recover: log not cut:"), "{}", err(&o));
    assert_eq!(fs::read(park(&q).join("manifest-1000.frag")).unwrap(), m_tail, "the manifest tail is parked");
    assert_eq!(fs::read(seat.md.join("t.jsonl")).unwrap(), m_ahead, "the manifest is cut");
    assert_eq!(code(&run(&["manifest", "verify", "t", "--dir", &path_text(&seat.md)])), 0, "the manifest reads clean");
    assert_eq!(fs::read(park(&q).join("log-1000.frag")).unwrap(), b"planted-by-hand", "the planted park file keeps its bytes");
    assert_eq!(fs::read(&seat.log).unwrap(), log_planted, "the log is not cut");
    // The run that cut the manifest left no line on stdout; a read answers the state now: the log is still torn.
    let o = recover(&seat, "t");
    assert_eq!(code(&o), 3);
    let f = fields_of(&o);
    assert_eq!((f["manifest"].as_str(), f["log"].as_str()), ("clean", "torn"));
}

/// The stderr line of a whole-record tail.
const WHOLE_RECORD_LINE: &str = "recover: a whole-record tail is not cut; see docs/recover.md\n";

/// Both tails raw, and the test holds the log's writer lock while `--apply` runs. When the manifest is cut,
/// `change` gets the log's bytes ahead of its tail and rewrites the log; the lock is then dropped, or with
/// `keep_held` held until the run ends. Checks the manifest stays cut with its park file as the one file in
/// the park folder; gives the run and the log's bytes ahead of its tail.
fn apply_with_log_held(seat: &Seat, q: &Path, keep_held: bool, change: impl FnOnce(&Path, &[u8])) -> (Output, Vec<u8>) {
    let m_ahead = plant(seat, true, RAW_MANIFEST);
    let l_ahead = plant(seat, false, RAW_LOG);
    let held = fs::OpenOptions::new().read(true).write(true).open(&seat.log).unwrap();
    held.lock().unwrap();
    let child = Command::new(BIN)
        .args(["recover", "t", "--manifest-dir", &path_text(&seat.md), "--lanes-dir", &path_text(&seat.lanes), "--config", &path_text(&seat.cfg), "--log", &path_text(&seat.log), "--quarantine-dir", &path_text(q), "--apply", "--ts-ms", "1000"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mfile = seat.md.join("t.jsonl");
    assert!(poll(8000, || fs::read(&mfile).unwrap() == m_ahead), "the manifest was not cut while the log was held");
    change(&seat.log, &l_ahead);
    let held = keep_held.then_some(held);
    let o = child.wait_with_output().unwrap();
    drop(held);
    assert_eq!(fs::read(&mfile).unwrap(), m_ahead, "the manifest stays cut");
    assert_eq!(names(&park(q)), vec!["manifest-1000.frag".to_string()], "the manifest's park file, and no log park file");
    assert_eq!(fs::read(park(q).join("manifest-1000.frag")).unwrap(), RAW_MANIFEST);
    (o, l_ahead)
}

/// A writer holds the log past the 10 s wait after the manifest was cut: code 2 and `log not cut:`, not
/// "nothing cut". This test takes those 10 s.
#[test]
fn recover_apply_busy_log_after_manifest_cut() {
    let seat = seat("apply-busy-log", 4);
    init(&seat, "t");
    let q = quarantine(&seat);
    let (o, l_ahead) = apply_with_log_held(&seat, &q, true, |_, _| {});
    assert_eq!(code(&o), 2, "{}", err(&o));
    assert_eq!(out(&o), "");
    assert_eq!(err(&o), "recover: log not cut: a writer holds the lock\n");
    assert_eq!(fs::read(&seat.log).unwrap(), [l_ahead.as_slice(), RAW_LOG].concat(), "the log is not cut");
}

#[test]
fn recover_apply_log_whole_record_under_lock_after_manifest_cut() {
    let seat = seat("apply-late-whole", 4);
    init(&seat, "t");
    let q = quarantine(&seat);
    let whole = b"{\"v\":2,\"kind\":\"escalation\",\"ts_ms\":9,\"run_id\":\"r\",\"ticket\":\"t\",\"repo\":\"r\",\"reason\":\"x\",\"role\":\"builder\",\"model\":\"m\"}";
    let (o, l_ahead) = apply_with_log_held(&seat, &q, false, |log, ahead| fs::write(log, [ahead, whole].concat()).unwrap());
    assert_eq!(code(&o), 3, "{}", err(&o));
    let f = fields_of(&o);
    assert_eq!((f["manifest"].as_str(), f["log"].as_str(), f["logfrag"].as_str()), ("clean", "torn", "parsable"));
    assert_eq!(err(&o), WHOLE_RECORD_LINE);
    assert_eq!(fs::read(&seat.log).unwrap(), [l_ahead.as_slice(), whole].concat(), "the log is not cut");
}

#[test]
fn recover_apply_log_corrupt_under_lock_after_manifest_cut() {
    let seat = seat("apply-late-corrupt", 4);
    init(&seat, "t");
    let q = quarantine(&seat);
    let (o, l_ahead) = apply_with_log_held(&seat, &q, false, |log, ahead| fs::write(log, [ahead, b"{not json}\n"].concat()).unwrap());
    assert_eq!(code(&o), 2, "{}", err(&o));
    let f = fields_of(&o);
    assert_eq!((f["manifest"].as_str(), f["log"].as_str()), ("clean", "corrupt"));
    assert!(err(&o).starts_with("recover: log is corrupt at line "), "{}", err(&o));
    assert_eq!(fs::read(&seat.log).unwrap(), [l_ahead.as_slice(), b"{not json}\n"].concat(), "the log is not cut");
}

/// The log reads clean under the lock: no log cut, and the line read then.
#[test]
fn recover_apply_log_clean_under_lock_after_manifest_cut() {
    let seat = seat("apply-late-clean", 4);
    init(&seat, "t");
    let q = quarantine(&seat);
    let (o, l_ahead) = apply_with_log_held(&seat, &q, false, |log, ahead| fs::write(log, ahead).unwrap());
    assert_eq!(code(&o), 0, "{}", err(&o));
    let f = fields_of(&o);
    assert_eq!((f["manifest"].as_str(), f["log"].as_str()), ("clean", "clean"));
    assert_eq!(err(&o), "");
    assert_eq!(fs::read(&seat.log).unwrap(), l_ahead);
}

/// The log grows past its read cap under the lock: the cut step answers corrupt and the read that follows
/// refuses the log, so the run says `log not cut:` with the reader's reason.
#[test]
fn recover_apply_log_over_cap_under_lock_after_manifest_cut() {
    let seat = seat("apply-late-cap", 4);
    init(&seat, "t");
    let q = quarantine(&seat);
    let cap = harness::events::LOG_READ_CAP;
    let (o, _) = apply_with_log_held(&seat, &q, false, |log, _| fs::OpenOptions::new().write(true).open(log).unwrap().set_len(cap + 1).unwrap());
    assert_eq!(code(&o), 2, "{}", err(&o));
    assert_eq!(out(&o), "");
    assert!(err(&o).starts_with("recover: log not cut: "), "{}", err(&o));
    assert_eq!(err(&o).lines().count(), 1, "{}", err(&o));
    assert_eq!(fs::metadata(&seat.log).unwrap().len(), cap + 1, "the log is not cut");
}

/// A log the user may read and not write: the manifest is cut, then the log step cannot open the log.
#[test]
fn recover_apply_log_not_writable_after_manifest_cut() {
    if is_root() {
        eprintln!("skipped: running as root, mode 0400 does not stop the log from being opened");
        return;
    }
    let seat = seat("apply-log-mode", 4);
    init(&seat, "t");
    let q = quarantine(&seat);
    let m_ahead = plant(&seat, true, RAW_MANIFEST);
    plant(&seat, false, RAW_LOG);
    let log_planted = fs::read(&seat.log).unwrap();
    fs::set_permissions(&seat.log, fs::Permissions::from_mode(0o400)).unwrap();
    let o = apply(&seat, &q, 1000);
    fs::set_permissions(&seat.log, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(code(&o), 2, "{}", err(&o));
    assert_eq!(out(&o), "");
    assert_eq!(err(&o), "recover: log not cut: the log file cannot be opened for the cut\n");
    assert_eq!(fs::read(seat.md.join("t.jsonl")).unwrap(), m_ahead, "the manifest stays cut");
    assert_eq!(names(&park(&q)), vec!["manifest-1000.frag".to_string()]);
    assert_eq!(fs::read(&seat.log).unwrap(), log_planted, "the log is not cut");
}

#[test]
fn recover_apply_twice() {
    let seat = seat("apply-twice", 4);
    init(&seat, "t");
    let q = quarantine(&seat);
    let m_ahead = plant(&seat, true, RAW_MANIFEST);
    let l_ahead = plant(&seat, false, RAW_LOG);
    let first = apply(&seat, &q, 1000);
    assert_eq!(code(&first), 0, "{}", err(&first));
    assert_eq!(fs::read(park(&q).join("manifest-1000.frag")).unwrap(), RAW_MANIFEST);
    assert_eq!(fs::read(park(&q).join("log-1000.frag")).unwrap(), RAW_LOG);
    assert_eq!((fs::read(seat.md.join("t.jsonl")).unwrap(), fs::read(&seat.log).unwrap()), (m_ahead, l_ahead), "both files are their bytes from ahead of the plants");
    let f = fields_of(&first);
    assert_eq!((f["manifest"].as_str(), f["log"].as_str()), ("clean", "clean"));
    let listed = names(&park(&q));
    assert_eq!(listed, vec!["log-1000.frag".to_string(), "manifest-1000.frag".to_string()]);
    let after = snapshot_with_q(&seat, &q);
    let second = apply(&seat, &q, 1000);
    assert_eq!(code(&second), 0, "{}", err(&second));
    let f = fields_of(&second);
    assert_eq!((f["manifest"].as_str(), f["frag"].as_str(), f["log"].as_str(), f["logfrag"].as_str()), ("clean", "none", "clean", "none"));
    assert_eq!(names(&park(&q)), listed, "the second run adds no park file");
    assert_eq!(snapshot_with_q(&seat, &q), after, "the second run changed nothing");
}

#[test]
fn recover_apply_refuses_corrupt() {
    // A complete manifest line that is not valid JSON, plus a raw log tail: the line of the plain read, exit 2, nothing cut.
    let first = seat("apply-corrupt", 4);
    init(&first, "t");
    let q = quarantine(&first);
    plant(&first, false, RAW_LOG);
    let mfile = first.md.join("t.jsonl");
    let mut bytes = fs::read(&mfile).unwrap();
    bytes.extend_from_slice(b"{not json}\n");
    fs::write(&mfile, &bytes).unwrap();
    let (m_planted, l_planted) = (fs::read(&mfile).unwrap(), fs::read(&first.log).unwrap());
    let o = apply(&first, &q, 1000);
    assert_eq!(code(&o), 2, "{}", err(&o));
    let f = fields_of(&o);
    assert_eq!((f["manifest"].as_str(), f["state"].as_str()), ("corrupt", "unknown"));
    assert_eq!(names(&q), Vec::<String>::new(), "no park folder");
    assert_eq!((fs::read(&mfile).unwrap(), fs::read(&first.log).unwrap()), (m_planted, l_planted));
    // The twin shape: a raw manifest tail under a corrupt log is not cut either.
    let second = seat("apply-corrupt-log", 4);
    init(&second, "t");
    let q = quarantine(&second);
    plant(&second, true, RAW_MANIFEST);
    let log = second.log.clone();
    let mut bytes = fs::read(&log).unwrap();
    bytes.extend_from_slice(b"{\"v\":2,\"kind\":\"nope\"}\n");
    fs::write(&log, &bytes).unwrap();
    let (m_planted, l_planted) = (fs::read(second.md.join("t.jsonl")).unwrap(), fs::read(&log).unwrap());
    let o = apply(&second, &q, 1000);
    assert_eq!(code(&o), 2, "{}", err(&o));
    assert_eq!(fields_of(&o)["log"], "corrupt");
    assert_eq!(names(&q), Vec::<String>::new(), "no park folder");
    assert_eq!((fs::read(second.md.join("t.jsonl")).unwrap(), fs::read(&log).unwrap()), (m_planted, l_planted));
}

#[test]
fn recover_apply_keeps_parsable_tail() {
    const WHOLE_RECORD: &str = "recover: a whole-record tail is not cut; see docs/recover.md\n";
    let whole_manifest = manifest::Line::Remove { ticket: "t".to_string(), id: "n".to_string(), ts_ms: 9 }.encode().unwrap();
    let whole_log = "{\"v\":2,\"kind\":\"escalation\",\"ts_ms\":9,\"run_id\":\"r\",\"ticket\":\"t\",\"repo\":\"r\",\"reason\":\"x\",\"role\":\"builder\",\"model\":\"m\"}\n";
    struct Case {
        what: &'static str,
        manifest_tail: Option<Vec<u8>>,
        log_tail: Option<Vec<u8>>,
        field: &'static str,
    }
    let cases = [
        Case { what: "a whole-record tail on the manifest", manifest_tail: Some(whole_manifest.trim_end().as_bytes().to_vec()), log_tail: None, field: "frag" },
        Case { what: "a whole-record tail on the log", manifest_tail: None, log_tail: Some(whole_log.trim_end().as_bytes().to_vec()), field: "logfrag" },
        Case { what: "a raw manifest tail under a whole-record tail on the log", manifest_tail: Some(RAW_MANIFEST.to_vec()), log_tail: Some(whole_log.trim_end().as_bytes().to_vec()), field: "logfrag" },
    ];
    for case in cases {
        let seat = seat("apply-parsable", 4);
        init(&seat, "t");
        let q = quarantine(&seat);
        if let Some(t) = &case.manifest_tail {
            plant(&seat, true, t);
        }
        if let Some(t) = &case.log_tail {
            plant(&seat, false, t);
        }
        let before = snapshot_with_q(&seat, &q);
        let o = apply(&seat, &q, 1000);
        assert_eq!(code(&o), 3, "{}: {}", case.what, err(&o));
        assert_eq!(err(&o), WHOLE_RECORD, "{}", case.what);
        let f = fields_of(&o);
        assert_eq!(f[case.field], "parsable", "{}: {}", case.what, out(&o));
        assert_eq!(names(&q), Vec::<String>::new(), "{}: no park folder", case.what);
        assert_eq!(snapshot_with_q(&seat, &q), before, "{}: the file list or a sha256 changed", case.what);
    }
}

// ---------------------------------------------------------------- refusals: no stdout line, nothing touched

#[test]
fn recover_refuses_bad_input_with_no_line() {
    let other = seat("link-target", 4);
    init(&other, "t");
    let seat = seat("refuse", 4);
    init(&seat, "t");
    claim(&seat, "t");
    manifest::apply(&seat.md, "t", &Op::AddPort { id: "n", port: 8080 }, 5).unwrap();
    let good = recover(&seat, "t");
    assert_eq!(code(&good), 0);
    assert_eq!(fields_of(&good)["state"], "held");

    // No manifest for the ticket: exit 2 with no stdout line.
    refused(&recover(&seat, "no-such-ticket"), "a missing manifest");

    // The command line: each bad spelling is exit 2 with no stdout line (the path and empty-value cases before
    // any file is read, the two config cases when the config is loaded). The tail holds the four
    // options in order, flag then value, so index 1, 3, 5 and 7 are the values of --manifest-dir,
    // --lanes-dir, --config and --log.
    let base = |tail: Vec<String>| {
        let mut v = vec!["recover".to_string(), "t".to_string()];
        v.extend(tail);
        run_strings(&v)
    };
    let tail_of = || vec!["--manifest-dir".into(), path_text(&seat.md), "--lanes-dir".into(), path_text(&seat.lanes), "--config".into(), path_text(&seat.cfg), "--log".into(), path_text(&seat.log)];
    assert_eq!(code(&base(tail_of())), 0);
    let d = path_text(&seat.d);
    let cases: Vec<(&str, usize, String)> = vec![
        ("a relative manifest dir", 1, "M".to_string()),
        ("a manifest dir ending with a slash", 1, format!("{}/", path_text(&seat.md))),
        ("a manifest dir with a dot part", 1, format!("{d}/./M")),
        ("a manifest dir with a parent part", 1, format!("{d}/M/../M")),
        ("a relative lanes dir", 3, "L".to_string()),
        ("a lanes dir ending with a slash", 3, format!("{}/", path_text(&seat.lanes))),
        ("a relative log", 7, "events.jsonl".to_string()),
        ("a log with a parent part", 7, format!("{d}/K/../K/events.jsonl")),
        ("an empty option value", 1, String::new()),
        ("an empty config value", 5, String::new()),
        ("a config that does not load", 5, path_text(&seat.log)),
        ("a config file that is not there", 5, format!("{d}/nope.yaml")),
    ];
    for (what, i, value) in cases {
        let mut tail = tail_of();
        tail[i] = value;
        refused(&base(tail), what);
    }
    for (what, edit) in [
        ("an option given twice", 0),
        ("an unknown option", 1),
        ("an option without its value", 2),
        ("no --log", 3),
        ("no --config", 4),
        ("--apply with no --quarantine-dir", 5),
    ] {
        let mut tail = tail_of();
        match edit {
            0 => tail.extend(["--manifest-dir".into(), path_text(&seat.md)]),
            1 => tail.extend(["--cut".into(), "yes".into()]),
            2 => {
                tail.pop();
            }
            3 => {
                tail.truncate(6);
            }
            4 => {
                tail.drain(4..6);
            }
            _ => {
                tail.extend(["--apply".into()]);
            }
        }
        refused(&base(tail), what);
    }
    // The three options of the cut. A path option follows the path rule; `--ts-ms` is digits; `--apply` takes no
    // value, is given once and needs `--quarantine-dir`; `--quarantine-dir` is an existing real folder.
    let q = quarantine(&seat);
    let link_q = seat.d.join("Q-link");
    symlink(&q, &link_q).unwrap();
    let file_q = seat.d.join("Q-file");
    fs::write(&file_q, b"").unwrap();
    let qt = path_text(&q);
    for (what, extra) in [
        ("--apply given twice", vec!["--quarantine-dir", &qt, "--apply", "--apply"]),
        ("a relative quarantine dir", vec!["--quarantine-dir", "Q", "--apply"]),
        ("an empty quarantine dir", vec!["--quarantine-dir", "", "--apply"]),
        ("a quarantine dir ending with a slash", vec!["--quarantine-dir", &format!("{qt}/"), "--apply"]),
        ("a quarantine dir with a parent part", vec!["--quarantine-dir", &format!("{d}/Q/../Q"), "--apply"]),
        ("a missing quarantine dir", vec!["--quarantine-dir", &format!("{d}/nope"), "--apply"]),
        ("a quarantine dir that is a file", vec!["--quarantine-dir", &path_text(&file_q), "--apply"]),
        ("a quarantine dir that is a link", vec!["--quarantine-dir", &path_text(&link_q), "--apply"]),
        ("--ts-ms that is not a number", vec!["--quarantine-dir", &qt, "--apply", "--ts-ms", "soon"]),
        ("--ts-ms that is negative", vec!["--quarantine-dir", &qt, "--apply", "--ts-ms", "-1"]),
        ("an empty --ts-ms", vec!["--quarantine-dir", &qt, "--apply", "--ts-ms", ""]),
        ("--ts-ms given twice", vec!["--quarantine-dir", &qt, "--apply", "--ts-ms", "1", "--ts-ms", "2"]),
        ("--ts-ms without --apply", vec!["--quarantine-dir", &qt, "--ts-ms", "soon"]),
        ("an option named like --apply", vec!["--quarantine-dir", &qt, "--applied"]),
    ] {
        let mut tail = tail_of();
        tail.extend(extra.into_iter().map(ToString::to_string));
        refused(&base(tail), what);
    }
    for (what, args) in [
        ("no argument", vec![]),
        ("no ticket", vec!["--manifest-dir", &path_text(&seat.md), "--lanes-dir", &path_text(&seat.lanes), "--config", &path_text(&seat.cfg), "--log", &path_text(&seat.log)]),
        ("two tickets", vec!["t", "t", "--manifest-dir", &path_text(&seat.md), "--lanes-dir", &path_text(&seat.lanes), "--config", &path_text(&seat.cfg), "--log", &path_text(&seat.log)]),
        ("a ticket with a path part", vec!["../t", "--manifest-dir", &path_text(&seat.md), "--lanes-dir", &path_text(&seat.lanes), "--config", &path_text(&seat.cfg), "--log", &path_text(&seat.log)]),
        ("a ticket that starts with a dot", vec![".t", "--manifest-dir", &path_text(&seat.md), "--lanes-dir", &path_text(&seat.lanes), "--config", &path_text(&seat.cfg), "--log", &path_text(&seat.log)]),
        ("an empty ticket", vec!["", "--manifest-dir", &path_text(&seat.md), "--lanes-dir", &path_text(&seat.lanes), "--config", &path_text(&seat.cfg), "--log", &path_text(&seat.log)]),
    ] {
        let mut v = vec!["recover".to_string()];
        v.extend(args.iter().map(ToString::to_string));
        refused(&run_strings(&v), what);
    }

    // Where a file is expected: a link (to a good file of another seat), a dangling link, a folder. Each is
    // exit 2, and the link's target is not changed and a dangling target is not created.
    let real = other.md.join("t.jsonl");
    let want = fs::read(&real).unwrap();
    let mfile = seat.md.join("t.jsonl");
    fs::remove_file(&mfile).unwrap();
    symlink(&real, &mfile).unwrap();
    refused(&recover(&seat, "t"), "a manifest that is a link");
    assert_eq!(fs::read(&real).unwrap(), want);
    let _ = fs::remove_file(&mfile);
    symlink(seat.d.join("nowhere-manifest"), &mfile).unwrap();
    refused(&recover(&seat, "t"), "a dangling manifest link");
    assert!(!seat.d.join("nowhere-manifest").exists());
    let _ = fs::remove_file(&mfile);
    fs::create_dir(&mfile).unwrap();
    refused(&recover(&seat, "t"), "a folder named like the manifest");
    let _ = fs::remove_dir(&mfile);
    init(&seat, "t");

    fs::remove_file(&seat.log).unwrap();
    symlink(&real, &seat.log).unwrap();
    refused(&recover(&seat, "t"), "a log that is a link");
    assert_eq!(fs::read(&real).unwrap(), want);
    let _ = fs::remove_file(&seat.log);
    symlink(seat.d.join("nowhere-log"), &seat.log).unwrap();
    refused(&recover(&seat, "t"), "a dangling log link");
    assert!(!seat.d.join("nowhere-log").exists());
    let _ = fs::remove_file(&seat.log);
    fs::create_dir(&seat.log).unwrap();
    refused(&recover(&seat, "t"), "a folder named like the log");
    let _ = fs::remove_dir(&seat.log);
    fs::write(&seat.log, b"").unwrap();

    // The other seat's lanes dir (empty) is replaced by a link to this seat's lanes dir (one record), then by a file.
    fs::remove_dir(&other.lanes).unwrap();
    symlink(&seat.lanes, &other.lanes).unwrap();
    refused(&recover(&other, "t"), "a lanes dir that is a link");
    assert_eq!(fs::read_dir(&seat.lanes).map(|c| c.count()).ok(), Some(1), "the link target still holds its one lane record");
    let _ = fs::remove_file(&other.lanes);
    fs::write(&other.lanes, b"").unwrap();
    refused(&recover(&other, "t"), "a lanes dir that is a file");
    let _ = fs::remove_file(&other.lanes);
    // With every path whole again the same command answers the line it answered before.
    assert_eq!(out(&recover(&seat, "t")), out(&good));
}

#[test]
fn recover_missing_log_and_missing_lanes_dir_change_nothing() {
    let seat = seat("missing", 4);
    init(&seat, "t");
    let _ = fs::remove_file(&seat.log);
    let _ = fs::remove_dir(&seat.lanes);
    let o = recover(&seat, "t");
    assert_eq!(code(&o), 0, "{}", err(&o));
    let f = fields_of(&o);
    assert_eq!((f["log"].as_str(), f["logfrag"].as_str(), f["lane"].as_str(), f["state"].as_str()), ("missing", "none", "none", "inactive"));
    // Nothing was created: the log and the lanes dir are still missing, the manifest dir still holds its one file.
    assert!(!seat.log.exists() && !seat.lanes.exists());
    assert_eq!(fs::read_dir(&seat.md).map(|d| d.count()).ok(), Some(1));
    // A missing log does not change the state of a ticket with a live process.
    let mut g = Guard::default();
    let pid = spawn_sleep(&mut g) as u64;
    add_process(&seat, "t", "w", pid, manifest::process_start_ms(pid).unwrap());
    let f = fields_of(&recover(&seat, "t"));
    assert_eq!((f["log"].as_str(), f["live"].as_str(), f["state"].as_str()), ("missing", "1", "active"));
    drop(g);
    // A missing log over a torn manifest is still the torn state (3).
    let file = seat.md.join("t.jsonl");
    let mut bytes = fs::read(&file).unwrap();
    bytes.extend_from_slice(b"{\"v\":1,\"op\":\"add\"");
    fs::write(&file, &bytes).unwrap();
    let o = recover(&seat, "t");
    assert_eq!(code(&o), 3);
    let f = fields_of(&o);
    assert_eq!((f["log"].as_str(), f["manifest"].as_str(), f["frag"].as_str(), f["state"].as_str()), ("missing", "torn", "raw", "unknown"));
    assert!(!seat.log.exists());
}

#[test]
fn recover_usage_names_the_options() {
    // No argument at all: the one usage line of the verb, then the error, exit 2.
    let o = run(&["recover"]);
    assert_eq!(code(&o), 2);
    assert_eq!(out(&o), "");
    let e = err(&o);
    assert!(e.starts_with("usage: harness recover <ticket> --manifest-dir <absolute-dir> --lanes-dir <absolute-dir> --config <file> --log <absolute-file> [--quarantine-dir <absolute-dir> [--apply]] [--ts-ms <n>]\n"), "{e}");
    assert_eq!(e.trim_end().lines().count(), 2, "{e}");
    assert!(e.trim_end().lines().last().unwrap() == "harness: error: a ticket is required", "{e}");
    // A second word after the ticket is a second ticket, not a sub-command; missing --manifest-dir and --lanes-dir are named.
    let m = [
        ("more than one ticket given", vec!["recover", "status", "t", "--manifest-dir", "/placeholder/m", "--lanes-dir", "/placeholder/l", "--config", "/placeholder/c.yaml", "--log", "/placeholder/e.jsonl"]),
        ("--manifest-dir is required", vec!["recover", "t", "--lanes-dir", "/placeholder/l", "--config", "/placeholder/c.yaml", "--log", "/placeholder/e.jsonl"]),
        ("--lanes-dir is required", vec!["recover", "t", "--manifest-dir", "/placeholder/m", "--config", "/placeholder/c.yaml", "--log", "/placeholder/e.jsonl"]),
    ];
    for (reason, args) in m {
        let e = err(&run(&args));
        assert!(refusal_reason(&e) == Some(reason), "{reason}: {e}");
    }
}

/// The message after `harness: error: ` on the last stderr line of a refused run.
fn refusal_reason(e: &str) -> Option<&str> {
    e.trim_end().lines().last()?.strip_prefix("harness: error: ")
}
