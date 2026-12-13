//! `harness quarantine reap` (P2-rest part (c), ticket p2c-reap-b1): real binary, real git work trees under the
//! system temp folder, real `sleep` processes the tests start themselves. The seam tests call the library
//! (`reap_with_step`, `reap_with_device_probe`, `reap_with_halt`). A `sleep` a test starts is killed by a guard when the test
//! ends, so a failed run leaves nothing running. No folder path may appear on either stream.
#![cfg(unix)]
use harness::quarantine::reap::{self, Point, ReapArgs};
use harness::quarantine::Stop;
use std::cell::Cell;
use std::fs;
use std::net::TcpListener;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_harness");
static SEQ: AtomicUsize = AtomicUsize::new(0);
const T1: &str = "t1";
const T2: &str = "t2";
/// The `--ts-ms` of the reap runs: a batch is named `r-1731000000123-<pid>-<seq>`.
const TS: u64 = 1731000000123;
const CHANGED: &str = "harness: error: reap state changed to held; stopped";

/// One scratch folder, removed on drop (the repo, the work trees and the state folders sit inside it).
struct Tmp {
    raw: PathBuf,
}

impl Tmp {
    fn new() -> Tmp {
        let raw = std::env::temp_dir().join(format!("qreap-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::SeqCst)));
        let _ = fs::remove_dir_all(&raw);
        fs::create_dir_all(&raw).unwrap();
        Tmp { raw }
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.raw);
    }
}

/// One ticket's layout, canonical spellings: the primary repo `R` (with a `node_modules` folder when asked for),
/// the workspace root `W` holding the ticket root `W/t1`, the manifest dir `M`, the quarantine dir `Q`, the
/// lanes dir `L`, the log folder `K` holding an EMPTY log, the config, and `O`, a folder outside the roots.
struct Fix {
    /// The scratch folder, held so it is removed when the fixture drops.
    _t: Tmp,
    d: PathBuf,
    repo: PathBuf,
    head: String,
    ws: PathBuf,
    md: PathBuf,
    q: PathBuf,
    lanes: PathBuf,
    logs: PathBuf,
    log: PathBuf,
    cfg: PathBuf,
    outside: PathBuf,
}

/// A full valid config whose `lanes.count` is 4 (placeholders, as the recover tests use).
const CONFIG: &str = "repos:\nbudgets:\n  s_wall_seconds: 1\n  s_tokens: 1\n  m_wall_seconds: 1\n  m_tokens: 1\n  l_wall_seconds: 1\n  l_tokens: 1\nshadow:\n  p1a_cap: 1\n  p4a_cap: 1\n  d2a_cap: 1\n  p7_cap: 1\n  p1a_token_budget: 1\n  p4a_token_budget: 1\n  d2a_token_budget: 1\n  p7_token_budget: 1\nlanes:\n  count: 4\nfriction:\n  inbox: /placeholder/friction-inbox.jsonl\nfactory:\n  design_tier: T3\n";

fn s(p: &Path) -> String {
    p.to_str().unwrap().to_string()
}

/// One git call in a scratch repo: no hooks, GIT_DIR, GIT_WORK_TREE, GIT_INDEX_FILE and GIT_COMMON_DIR not
/// inherited, no stdin, fixed identity.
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

fn run(args: &[&str]) -> Output {
    let mut c = Command::new(BIN);
    c.args(args).stdin(Stdio::null());
    for k in ["HARNESS_RUN_ID", "HARNESS_ROLE", "HARNESS_MODEL", "HARNESS_CONFIG"] {
        c.env_remove(k);
    }
    c.output().unwrap()
}

fn run_vec(v: &[String]) -> Output {
    let refs: Vec<&str> = v.iter().map(|x| x.as_str()).collect();
    run(&refs)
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

impl Fix {
    /// The layout with the workspace of `t1` made by `harness workspace create`.
    fn new(with_node_modules: bool) -> Fix {
        let t = Tmp::new();
        let d = t.raw.canonicalize().unwrap();
        let repo = d.join("R");
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        for (k, v) in [("maintenance.auto", "false"), ("gc.auto", "0"), ("gc.autoDetach", "false")] {
            git(&repo, &["config", k, v]);
        }
        fs::write(repo.join("f.txt"), "one").unwrap();
        git(&repo, &["add", "f.txt"]);
        git(&repo, &["commit", "-q", "-m", "one"]);
        if with_node_modules {
            fs::create_dir_all(repo.join("node_modules/pkg")).unwrap();
            fs::write(repo.join("node_modules/pkg/f.txt"), "pkg file").unwrap();
        }
        let (ws, md, q, lanes, logs, outside) = (d.join("W"), d.join("M"), d.join("Q"), d.join("L"), d.join("K"), d.join("O"));
        for p in [&ws, &md, &q, &lanes, &logs, &outside] {
            fs::create_dir_all(p).unwrap();
        }
        fs::write(logs.join("events.jsonl"), b"").unwrap();
        let cfg = d.join("config.yaml");
        fs::write(&cfg, CONFIG).unwrap();
        let head = git(&repo, &["rev-parse", "HEAD"]);
        let log = logs.join("events.jsonl");
        let f = Fix { _t: t, d, repo, head, ws, md, q, lanes, logs, log, cfg, outside };
        f.workspace(T1);
        f
    }

    /// A ticket file of repo `r` for the workspace and the lane verbs.
    fn ticket_file(&self, id: &str) -> PathBuf {
        let body = format!(
            "{{\"id\":\"{id}\",\"repo_id\":\"r\",\"title\":\"A title\",\"group\":\"grp\",\"size\":\"M\",\"objective\":\"An objective\",\"acceptance_criteria\":[\"one\"],\"dependencies\":[],\"risk\":\"normal\",\"owner_role\":\"execution_verification\",\"evidence_links\":[]}}"
        );
        let p = self.d.join(format!("{id}.json"));
        fs::write(&p, body).unwrap();
        p
    }

    fn workspace(&self, id: &str) {
        let tf = self.ticket_file(id);
        let o = run(&[
            "workspace", "create", &s(&tf), "--repo-map", &format!("r={}", self.repo.display()), "--base", &self.head,
            "--workspace-root", &s(&self.ws), "--manifest-dir", &s(&self.md),
        ]);
        assert_eq!(code(&o), 0, "create {id}: {}", err(&o));
    }

    fn root(&self) -> PathBuf {
        self.ws.join(T1)
    }
    fn tree(&self) -> PathBuf {
        self.root().join("tree")
    }
    fn tmp(&self) -> PathBuf {
        self.root().join("tmp")
    }

    /// One `quarantine reap <id>` command line; `over` replaces a base flag's value (a repeat is refused by the
    /// parser, so one occurrence is replaced and a second is not appended) or adds a flag.
    fn cmd(&self, id: &str, over: &[(&str, String)]) -> Vec<String> {
        let mut pairs: Vec<(String, String)> = vec![
            ("--manifest-dir".into(), s(&self.md)),
            ("--lanes-dir".into(), s(&self.lanes)),
            ("--config".into(), s(&self.cfg)),
            ("--log".into(), s(&self.log)),
            ("--quarantine-dir".into(), s(&self.q)),
            ("--workspace-root".into(), s(&self.ws)),
            ("--repo".into(), "r-1".into()),
            ("--ts-ms".into(), TS.to_string()),
        ];
        for (k, v) in over {
            match pairs.iter_mut().find(|p| p.0 == *k) {
                Some(p) => p.1 = v.clone(),
                None => pairs.push((k.to_string(), v.clone())),
            }
        }
        let mut v: Vec<String> = vec!["quarantine".into(), "reap".into(), id.into()];
        for (k, val) in pairs {
            v.push(k);
            v.push(val);
        }
        v
    }

    fn reap(&self) -> Output {
        run_vec(&self.cmd(T1, &[]))
    }

    fn reap_over(&self, over: &[(&str, String)]) -> Output {
        run_vec(&self.cmd(T1, over))
    }

    /// One `quarantine sweep <id>` command line: the same manifest dir, workspace root, quarantine dir and log
    /// as the reap command line.
    fn sweep(&self, id: &str) -> Output {
        let mut v: Vec<String> = vec!["quarantine".into(), "sweep".into(), id.into()];
        for (k, val) in [("--manifest-dir", &self.md), ("--workspace-root", &self.ws), ("--quarantine-dir", &self.q), ("--log", &self.log)] {
            v.push(k.to_string());
            v.push(s(val));
        }
        v.extend(["--repo".into(), "r-1".into(), "--role".into(), "builder".into(), "--model".into(), "m-1".into(), "--ts-ms".into(), TS.to_string()]);
        run_vec(&v)
    }

    /// The arguments of `reap`, as the parser reads them, for an in-process seam run.
    fn args(&self) -> ReapArgs {
        ReapArgs {
            ticket: T1.to_string(),
            manifest_dir: self.md.clone(),
            lanes_dir: self.lanes.clone(),
            config: s(&self.cfg),
            log: self.log.clone(),
            quarantine_dir: self.q.clone(),
            workspace_root: self.ws.clone(),
            repo: "r-1".to_string(),
            ts_ms: TS,
        }
    }

    /// `harness manifest add` of one path entry of `t1`.
    fn add(&self, id: &str, class: &str, path: &Path) {
        let o = run(&["manifest", "add", T1, "--class", class, "--id", id, "--path", &s(path), "--dir", &s(&self.md)]);
        assert_eq!(code(&o), 0, "add {id}: {}", err(&o));
    }

    /// The `harness manifest list` lines of `id`.
    fn list(&self, id: &str) -> Vec<String> {
        let o = run(&["manifest", "list", id, "--dir", &s(&self.md)]);
        assert_eq!(code(&o), 0, "list: {}", err(&o));
        out(&o).lines().map(|l| l.to_string()).collect()
    }

    fn worktrees(&self) -> String {
        git(&self.repo, &["worktree", "list", "--porcelain"])
    }

    fn claim_output(&self, id: &str) -> Output {
        let tf = self.ticket_file(id);
        let scope = self.d.join(format!("scope-{id}.txt"));
        fs::write(&scope, format!("src/{id}.rs\n")).unwrap();
        run(&["lane", "claim", &s(&tf), "--lanes-dir", &s(&self.lanes), "--config", &s(&self.cfg), "--scope-file", &s(&scope)])
    }

    fn claim(&self, id: &str) {
        let o = self.claim_output(id);
        assert_eq!(code(&o), 0, "claim {id}: {}", err(&o));
    }

    fn release(&self, id: &str) {
        let o = run(&["lane", "release", id, "--lanes-dir", &s(&self.lanes), "--config", &s(&self.cfg)]);
        assert_eq!(code(&o), 0, "release {id}: {}", err(&o));
    }

    fn park(&self, id: &str) {
        let o = run(&["lane", "park", id, "--lanes-dir", &s(&self.lanes), "--config", &s(&self.cfg)]);
        assert_eq!(code(&o), 0, "park {id}: {}", err(&o));
    }

    /// The `quarantined` lines of the log, through the real `events list`.
    fn quarantined(&self) -> Vec<String> {
        let o = run(&["events", "list", "--log", &s(&self.log)]);
        assert_eq!(code(&o), 0, "events list: {}", err(&o));
        out(&o).lines().filter(|l| l.contains("\"kind\":\"quarantined\"")).map(|l| l.to_string()).collect()
    }

    /// The `r-` batch folders of `id`'s shelf, sorted by name.
    fn batches(&self, id: &str) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = fs::read_dir(self.q.join(id))
            .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.file_name().map(|n| n.to_string_lossy().starts_with("r-")).unwrap_or(false)).collect())
            .unwrap_or_default();
        v.sort();
        v
    }

    fn no_batch(&self) -> bool {
        self.batches(T1).is_empty()
    }

    /// The file list and the sha256 of the files under the given folders (a folder that is not there is empty;
    /// a link is listed with the sha256 of its text).
    fn snapshot(&self, dirs: &[&Path]) -> Vec<(String, u64, String)> {
        let mut v = Vec::new();
        for dir in dirs {
            if dir.exists() {
                walk(dir, &self.d, &mut v);
            }
        }
        v
    }
}

// ---------------------------------------------------------------- snapshots

fn sha256(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19c4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x6826ff3d,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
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
    h.iter().map(|v| format!("{v:08x}")).collect()
}

/// The files under `dir`: the path from `base`, the length, the sha256 of the bytes. A path that is no regular
/// file, link or folder (a fifo, a socket, a device) is listed by its name with length 0 and is not read.
fn walk(dir: &Path, base: &Path, v: &mut Vec<(String, u64, String)>) {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    paths.sort();
    for p in paths {
        let md = fs::symlink_metadata(&p).unwrap();
        let rel = p.strip_prefix(base).unwrap().to_string_lossy().into_owned();
        if md.file_type().is_symlink() {
            let text = fs::read_link(&p).unwrap();
            let bytes = text.as_os_str().as_encoded_bytes();
            v.push((rel, bytes.len() as u64, sha256(bytes)));
        } else if md.is_dir() {
            walk(&p, base, v);
        } else if md.is_file() {
            let bytes = fs::read(&p).unwrap();
            v.push((rel, bytes.len() as u64, sha256(&bytes)));
        } else {
            // not read: a read of a fifo with no writer does not return
            v.push((rel, 0, sha256(&[])));
        }
    }
}

/// The names (paths from the folder) of what sits under `dir`; an empty list when the folder is not there.
fn names(dir: &Path) -> Vec<String> {
    let mut v = Vec::new();
    if dir.exists() {
        walk(dir, dir, &mut v);
    }
    v.into_iter().map(|(rel, _, _)| rel).collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------- small helpers

/// The string value of `key` on one printed event line.
fn field(line: &str, key: &str) -> String {
    let rest = line.split(&format!("\"{key}\":\"")).nth(1).unwrap_or_else(|| panic!("{key} is on the line: {line}"));
    rest.split('"').next().unwrap().to_string()
}

fn fields(lines: &[String], key: &str) -> Vec<String> {
    lines.iter().map(|l| field(l, key)).collect()
}

/// A refused run: the exit code, nothing on stdout, and one `harness: error: ` line on stderr (no usage text).
fn refused(o: &Output, want: i32, what: &str) -> String {
    assert_eq!(code(o), want, "{what}: exit {} with stdout {:?} and stderr {}", code(o), out(o), err(o));
    assert_eq!(out(o), "", "{what}: stdout is not empty");
    let text = err(o);
    assert!(text.starts_with("harness: error: ") && text.trim_end().lines().count() == 1, "{what}: stderr: {text}");
    text
}

/// Neither stream holds the scratch folder path.
fn no_folder(d: &Path, o: &Output) {
    let text = format!("{}{}", out(o), err(o));
    assert!(!text.contains(&d.to_string_lossy().to_string()), "a folder path leaked: {text}");
}

/// Hand-append one raw line (newline added) to `id`'s manifest: a line this module's writer would refuse.
fn append_line(md: &Path, id: &str, line: &str) {
    use std::io::Write;
    let mut file = fs::OpenOptions::new().append(true).open(md.join(format!("{id}.jsonl"))).unwrap();
    file.write_all(format!("{line}\n").as_bytes()).unwrap();
}

/// The real device of a path, for the in-process seam runs.
fn dev_of(p: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    fs::symlink_metadata(p).ok().map(|m| m.dev())
}

fn alive(pid: u32) -> bool {
    Command::new("kill").arg("-0").arg(pid.to_string()).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false)
}

/// Call `f` in a 25 ms loop until it answers true or `ms` runs out; the answer when the budget ran out.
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

/// Kills the process group of the started program when dropped.
struct Kill(u32);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = Command::new("kill").args(["-KILL", "--", &format!("-{}", self.0)]).stdin(Stdio::null()).stderr(Stdio::null()).status();
    }
}

fn free_port() -> u64 {
    TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port() as u64
}

/// `harness process start` of `sleep 300` in the ticket's tmp folder, with a port when asked; the pid and the guard.
fn start_sleep(f: &Fix, port: Option<u64>) -> (u32, Kill) {
    let mut v: Vec<String> = vec!["process".into(), "start".into(), T1.into(), "--id".into(), "sleep-1".into(), "--cwd".into(), s(&f.tmp())];
    if let Some(p) = port {
        v.push("--port".into());
        v.push(p.to_string());
    }
    v.extend(["--dir".into(), s(&f.md), "--".into(), "/bin/sleep".into(), "300".into()]);
    let o = run_vec(&v);
    assert_eq!(code(&o), 0, "process start: {}", err(&o));
    let pid = out(&o).split('\t').nth(1).and_then(|s| s.parse::<u32>().ok()).expect("the start line names the pid");
    assert!(poll(5_000, || alive(pid)), "the started sleep is not alive");
    (pid, Kill(pid))
}

/// `kill -9` of `pid`, then a bounded wait until the pid no longer answers `kill -0` (the waiter reaps it).
fn kill_9(pid: u32) {
    let k = Command::new("kill").arg("-9").arg("--").arg(pid.to_string()).stdin(Stdio::null()).output().unwrap();
    assert!(k.status.success(), "kill -9 of {pid}: {}", String::from_utf8_lossy(&k.stderr));
    assert!(poll(20_000, || !alive(pid)), "the killed pid still answers kill -0 after 20 s (not reaped)");
}

/// The listed path of the `exit` evidence entry of the started program (the id is `sleep-1.<ts>.exit`).
fn exit_file(f: &Fix) -> PathBuf {
    let line = f.list(T1).into_iter().find(|l| l.split('\t').next().is_some_and(|id| id.starts_with("sleep-1.") && id.ends_with(".exit"))).expect("the exit evidence entry is listed");
    PathBuf::from(line.split('\t').nth(2).unwrap())
}

// ---------------------------------------------------------------- ac01: the moves

/// ac01: the listed `temp_dir`, `log` and `evidence` entries and the listed work tree move to one `r-` batch in
/// the fixed order (the tree last, by `git worktree move`). Deepest listed path ahead, ties in byte order of the
/// path: the evidence folder, the `node_modules` link, `Tmp Dir`, the log file, `tmp`, the tree.
#[test]
fn reap_moves_manifest_entries() {
    let f = Fix::new(true);
    let root = f.root();
    fs::write(f.tree().join("work.txt"), b"uncommitted work").unwrap();
    fs::write(f.tmp().join("scratch.txt"), b"scratch bytes").unwrap();
    let log_file = root.join("run.log");
    f.add("runlog", "log", &log_file);
    fs::write(&log_file, b"log bytes\nline two\n").unwrap();
    let ev = root.join("evidence/proc/sleep-1.1731000000123");
    f.add("ev-1", "evidence", &ev);
    fs::create_dir_all(&ev).unwrap();
    fs::write(ev.join("stdout"), b"program output").unwrap();
    let wide = root.join("Tmp Dir");
    f.add("scratch-dir", "temp_dir", &wide);
    fs::create_dir_all(&wide).unwrap();
    fs::write(wide.join("note.txt"), b"note bytes").unwrap();
    f.claim(T1);
    f.release(T1);
    let worktrees = f.worktrees();
    let link_text = fs::read_link(f.tree().join("node_modules")).unwrap();
    let node_modules = f.repo.join("node_modules");
    let node_modules_ahead = names(&node_modules);
    let o = f.reap();
    assert_eq!(code(&o), 0, "stderr: {}", err(&o));
    assert_eq!(out(&o), format!("reap=done ticket={T1} moved=6 crossed=0 left=0\n"));
    no_folder(&f.d, &o);
    // one `r-` batch holding six items and its journal
    let batches = f.batches(T1);
    assert_eq!(batches.len(), 1, "exactly one batch");
    let batch = &batches[0];
    let name = batch.file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.starts_with(&format!("r-{TS}-")) && name.ends_with("-0"), "the batch name: {name}");
    // the moved files are byte-equal to the originals
    assert_eq!(fs::read(batch.join("i-1/stdout")).unwrap(), b"program output", "the evidence folder, whole");
    assert_eq!(fs::read(batch.join("i-3/note.txt")).unwrap(), b"note bytes", "the temp folder with a space in its name");
    assert_eq!(fs::read(batch.join("i-4")).unwrap(), b"log bytes\nline two\n", "the listed log file");
    assert_eq!(fs::read(batch.join("i-5/scratch.txt")).unwrap(), b"scratch bytes", "tmp, whole");
    assert_eq!(fs::read(batch.join("i-6/work.txt")).unwrap(), b"uncommitted work", "the uncommitted file of the tree is kept");
    // the node_modules link left the tree as its own item: a link with the same text, the target untouched
    let meta = fs::symlink_metadata(batch.join("i-2")).unwrap();
    assert!(meta.file_type().is_symlink(), "the node_modules item on the shelf is the link itself");
    assert_eq!(fs::read_link(batch.join("i-2")).unwrap(), link_text, "the same target text");
    assert_eq!(names(&node_modules), node_modules_ahead, "the link target's file list is unchanged");
    assert!(root.join("evidence/proc").is_dir() && names(&root.join("evidence")).is_empty(), "the folders that held the evidence entry stay, empty");
    assert_eq!(fs::read(node_modules.join("pkg/f.txt")).unwrap(), b"pkg file", "the link target's bytes are unchanged");
    // the listed paths are gone from the root; what the manifest does not name is still there (the folders
    // that held the evidence entry stay, empty)
    for gone in [&f.tmp(), &log_file, &wide, &ev, &f.tree().join("node_modules")] {
        assert!(!fs::symlink_metadata(gone).is_ok(), "{gone:?} is gone from the root");
    }
    // the manifest prints no entry
    assert!(f.list(T1).is_empty(), "no entry is listed: {:?}", f.list(T1));
    // the tree path left the root; git names the shelved tree and no longer the listed path
    let tree_line = format!("worktree {}", f.tree().display());
    assert!(!f.tree().exists(), "the tree path is gone from the root");
    let now = f.worktrees();
    assert!(worktrees.contains(&tree_line), "git named the listed tree ahead of the reap: {worktrees:?}");
    assert!(!now.contains(&format!("{tree_line}\n")), "git no longer names the listed path: {now:?}");
    assert!(now.contains(&format!("worktree {}\n", batch.join("i-6").display())), "git worktree list names the shelved tree: {now:?}");
    // the log gained six `quarantined` events with reason `orphan`
    let events = f.quarantined();
    assert_eq!(events.len(), 6, "six events: {events:?}");
    assert!(events.iter().all(|l| field(l, "reason") == "orphan" && field(l, "ticket") == T1 && field(l, "repo") == "r-1"), "{events:?}");
    let mut froms = fields(&events, "from");
    froms.sort();
    assert_eq!(
        froms,
        vec!["t1/evidence/proc/sleep-1.1731000000123".to_string(), "t1/run.log".to_string(), "t1/tmp".to_string(), "t1/tree".to_string(), "t1/tree/node_modules".to_string(), "t1/untokenable/i-3".to_string()],
        "the `from` is the listed path from the workspace root; a space is no token"
    );
    for (from, item) in [("t1/evidence/proc/sleep-1.1731000000123", "i-1"), ("t1/tree/node_modules", "i-2"), ("t1/untokenable/i-3", "i-3"), ("t1/run.log", "i-4"), ("t1/tmp", "i-5"), ("t1/tree", "i-6")] {
        let line = events.iter().find(|l| field(l, "from") == from).unwrap_or_else(|| panic!("{from} has an event: {events:?}"));
        assert_eq!(field(line, "to"), format!("{T1}/{name}/{item}"), "the event names its item");
    }
    assert_eq!(code(&run(&["events", "verify", "--log", &s(&f.log)])), 0, "the log verifies");
    // the batch journal holds six intent lines with the reason and the exact source bytes
    let journal = fs::read_to_string(batch.join("journal.jsonl")).unwrap();
    let lines: Vec<&str> = journal.lines().collect();
    assert_eq!(lines.len(), 6, "six intent lines: {journal}");
    assert!(lines.iter().all(|l| l.contains("\"reason\":\"orphan\"")), "{journal}");
    assert!(journal.contains(&format!("\"item\":\"i-3\",\"src_hex\":\"{}\"", hex(b"t1/Tmp Dir"))), "the journal holds the raw bytes of the source: {journal}");
}

/// ac02: reap reads the manifest and walks nothing. A file the manifest does not name, in the ticket root and
/// in the tmp folder of a second ticket, sits at its path with the same bytes and mtime; the second ticket's
/// manifest is unchanged; no batch item holds them.
#[test]
fn reap_leaves_unlisted_paths() {
    let f = Fix::new(true);
    f.workspace(T2);
    let stray = f.root().join("stray.txt");
    fs::write(&stray, b"a stray file").unwrap();
    fs::write(f.tmp().join("scratch.txt"), b"listed scratch").unwrap();
    let other_tmp = f.ws.join(T2).join("tmp");
    let other = other_tmp.join("other.txt");
    fs::write(&other, b"another ticket's file").unwrap();
    let m2 = f.md.join(format!("{T2}.jsonl"));
    let m2_ahead = fs::read(&m2).unwrap();
    let stamp = |p: &Path| (fs::read(p).unwrap(), fs::metadata(p).unwrap().modified().unwrap());
    let stray_ahead = stamp(&stray);
    let other_ahead = stamp(&other);
    let other_tmp_ahead = names(&other_tmp);
    let o = f.reap();
    assert_eq!(code(&o), 0, "stderr: {}", err(&o));
    assert_eq!(out(&o), format!("reap=done ticket={T1} moved=3 crossed=0 left=0\n"));
    assert_eq!(stamp(&stray), stray_ahead, "the stray file sits at its path with the same bytes and mtime");
    assert_eq!(stamp(&other), other_ahead, "the second ticket's file sits at its path with the same bytes and mtime");
    assert_eq!(names(&other_tmp), other_tmp_ahead, "the second ticket's tmp folder holds what it held");
    assert_eq!(fs::read(&m2).unwrap(), m2_ahead, "the second ticket's manifest is unchanged");
    assert_eq!(f.list(T2).len(), 3, "the second ticket's entries are listed: worktree, tmp, node_modules");
    assert!(f.ws.join(T2).join("tree").join("node_modules").exists(), "the second ticket's link is in place");
    // the batch holds the three listed items of t1 (the link, tmp with its file, and the tree with its `.git`
    // file) and nothing else
    let batches = f.batches(T1);
    assert_eq!(batches.len(), 1);
    assert_eq!(names(&batches[0]), vec!["i-1".to_string(), "i-2/scratch.txt".to_string(), "i-3/.git".to_string(), "i-3/f.txt".to_string(), "journal.jsonl".to_string()]);
    assert_eq!(fs::read(batches[0].join("i-2/scratch.txt")).unwrap(), b"listed scratch");
}

// ---------------------------------------------------------------- ac02: the fences

/// ac02, one run per row.
#[test]
fn reap_fences() {
    // (a) a hand-planted manifest line whose stored path lies outside the roots reads as corrupt: the state
    // is unknown, so reap refuses with exit 1 and nothing moves.
    {
        let f = Fix::new(false);
        append_line(&f.md, T1, r#"{"v":1,"op":"add","ticket":"t1","id":"esc","class":"temp_dir","path":"/placeholder/outside/t1/x","ts_ms":1731000000123}"#);
        let ahead = f.snapshot(&[&f.root(), &f.q]);
        let o = f.reap();
        assert_eq!(refused(&o, 1, "row (a)"), "harness: error: reap refused state=unknown\n");
        assert!(f.no_batch(), "no batch");
        assert_eq!(f.snapshot(&[&f.root(), &f.q]), ahead, "the roots and the quarantine dir are unchanged");
        no_folder(&f.d, &o);
    }
    // (b) a quarantine dir inside a root
    {
        let f = Fix::new(false);
        let inner = f.root().join("q-inner");
        fs::create_dir_all(&inner).unwrap();
        let ahead = f.snapshot(&[&f.root(), &f.q]);
        let o = f.reap_over(&[("--quarantine-dir", s(&inner))]);
        assert!(refused(&o, 2, "row (b)").contains("outside every root"));
        assert!(f.no_batch() && names(&inner).is_empty(), "no batch");
        assert_eq!(f.snapshot(&[&f.root(), &f.q]), ahead);
        no_folder(&f.d, &o);
    }
    // (c) `--log` inside the ticket root
    {
        let f = Fix::new(false);
        let ahead = f.snapshot(&[&f.root(), &f.q]);
        let o = f.reap_over(&[("--log", s(&f.root().join("events.jsonl")))]);
        assert!(refused(&o, 2, "row (c)").contains("outside every root"));
        assert!(!f.root().join("events.jsonl").exists(), "no log was made inside the root");
        assert!(f.no_batch());
        assert_eq!(f.snapshot(&[&f.root(), &f.q]), ahead);
        no_folder(&f.d, &o);
    }
    // (d) a device probe that reports another device for the root
    {
        let f = Fix::new(false);
        let root = f.root();
        let ahead = f.snapshot(&[&root, &f.q]);
        let differing = move |p: &Path| Some(if p == root.as_path() { 2u64 } else { 1 });
        match reap::reap_with_device_probe(&f.args(), &differing) {
            Err(Stop(3, line)) => assert!(line.contains("cross-device"), "names the cause: {line}"),
            other => panic!("expected exit 3, got {:?}", other.map_err(|st| st.1)),
        }
        assert!(f.no_batch(), "no batch");
        assert_eq!(f.snapshot(&[&f.root(), &f.q]), ahead);
    }
    // (e) a link as the `<ticket>` shelf
    {
        let f = Fix::new(false);
        let elsewhere = f.d.join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        symlink(&elsewhere, f.q.join(T1)).unwrap();
        let ahead = f.snapshot(&[&f.root(), &f.q]);
        let o = f.reap();
        assert!(refused(&o, 2, "row (e)").contains("symlink"), "the refusal names the link");
        assert!(names(&elsewhere).is_empty(), "nothing was made behind the link");
        assert_eq!(f.snapshot(&[&f.root(), &f.q]), ahead);
        no_folder(&f.d, &o);
    }
    // (f) run 1: `evidence`, the folder between the root and a listed evidence entry, is swapped for a link to
    // a folder outside the roots that holds the same names.
    {
        let f = Fix::new(false);
        let root = f.root();
        let ev = root.join("evidence/proc/sleep-1.1731000000123");
        f.add("ev-1", "evidence", &ev);
        fs::create_dir_all(&ev).unwrap();
        fs::write(ev.join("stdout"), b"evidence bytes").unwrap();
        fs::rename(root.join("evidence"), f.outside.join("evidence")).unwrap();
        symlink(f.outside.join("evidence"), root.join("evidence")).unwrap();
        let outside_ahead = names(&f.outside);
        let o = f.reap();
        refused(&o, 3, "row (f), run 1");
        assert!(f.no_batch(), "no batch was made");
        assert_eq!(names(&f.outside), outside_ahead, "the outside folder is unchanged");
        assert_eq!(fs::read(f.outside.join("evidence/proc/sleep-1.1731000000123/stdout")).unwrap(), b"evidence bytes");
        assert!(fs::symlink_metadata(root.join("evidence")).unwrap().file_type().is_symlink(), "the link is where it was put");
        assert!(f.tmp().is_dir() && f.tree().is_dir(), "nothing moved");
        no_folder(&f.d, &o);
    }
    // (f) run 2: a middle folder of a nested temp_dir is swapped for such a link.
    {
        let f = Fix::new(false);
        let root = f.root();
        let nested = root.join("n1/n2/n3");
        f.add("nested", "temp_dir", &nested);
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("inner.txt"), b"nested bytes").unwrap();
        fs::rename(root.join("n1/n2"), f.outside.join("n2")).unwrap();
        symlink(f.outside.join("n2"), root.join("n1/n2")).unwrap();
        let outside_ahead = names(&f.outside);
        let o = f.reap();
        refused(&o, 3, "row (f), run 2");
        assert!(f.no_batch(), "no batch was made");
        assert_eq!(names(&f.outside), outside_ahead, "the outside folder is unchanged");
        assert!(fs::symlink_metadata(root.join("n1/n2")).unwrap().file_type().is_symlink(), "the link is where it was put");
        assert!(f.tmp().is_dir() && f.tree().is_dir(), "nothing moved");
        no_folder(&f.d, &o);
    }
    // (g) the step seam swaps the middle folder of a nested temp_dir ahead of that item, which is not the
    // opening item: the evidence folder (a tie in depth, ahead in byte order) has moved by then.
    {
        let f = Fix::new(false);
        let root = f.root();
        let nested = root.join("n1/n2/n3");
        f.add("nested", "temp_dir", &nested);
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("inner.txt"), b"nested bytes").unwrap();
        let ev = root.join("evidence/proc/sleep-1.1731000000123");
        f.add("ev-1", "evidence", &ev);
        fs::create_dir_all(&ev).unwrap();
        fs::write(ev.join("stdout"), b"evidence bytes").unwrap();
        let (middle, aside) = (root.join("n1/n2"), f.outside.join("n2"));
        let (done, seen) = (Cell::new(false), Cell::new(None));
        let step = |p: Point| {
            if p == Point::Item(1) && !done.get() {
                done.set(true);
                fs::rename(&middle, &aside).unwrap();
                symlink(&aside, &middle).unwrap();
                seen.set(Some(names(&f.outside)));
            }
        };
        let outcome = reap::reap_with_step(&f.args(), &dev_of, &step);
        let line = match outcome {
            Err(Stop(3, line)) => line,
            other => panic!("expected exit 3, got {:?}", other.map_err(|st| st.1)),
        };
        assert!(line.contains("parent chain changed mid-run"), "the refusal names the chain: {line}");
        assert!(!line.contains(&f.d.to_string_lossy().to_string()), "the refusal line is folder-free: {line}");
        assert!(done.get(), "the seam ran for the second item");
        // the item ahead of it stays moved, with its event and its remove line
        let batches = f.batches(T1);
        assert_eq!(batches.len(), 1, "one batch");
        assert_eq!(names(&batches[0]), vec!["i-1/stdout".to_string(), "journal.jsonl".to_string()], "the evidence folder alone is on the shelf");
        assert_eq!(fs::read(batches[0].join("i-1/stdout")).unwrap(), b"evidence bytes");
        let events = f.quarantined();
        assert_eq!(events.len(), 1, "one event: {events:?}");
        assert_eq!(field(&events[0], "from"), "t1/evidence/proc/sleep-1.1731000000123");
        let listed = f.list(T1);
        assert_eq!(listed.len(), 3, "worktree, tmp and nested are still listed: {listed:?}");
        assert!(listed.iter().any(|l| l.starts_with("nested\t")), "{listed:?}");
        // nothing moved through the link; the outside folder is unchanged
        assert_eq!(names(&f.outside), seen.into_inner().expect("the seam took the snapshot"), "the outside folder is unchanged");
        assert_eq!(fs::read(aside.join("n3/inner.txt")).unwrap(), b"nested bytes");
        assert!(fs::symlink_metadata(&middle).unwrap().file_type().is_symlink(), "the link is where the seam put it");
        assert!(f.tmp().is_dir(), "the run stopped at the swapped item");
    }
    // (h) a temp_dir entry equal to the ticket root
    {
        let f = Fix::new(false);
        let root = f.root();
        f.add("rooty", "temp_dir", &root);
        let worktrees = f.worktrees();
        let ahead = f.snapshot(&[&root, &f.q]);
        let o = f.reap();
        refused(&o, 2, "row (h)");
        assert!(f.tree().is_dir() && f.tmp().is_dir(), "nothing moved");
        assert_eq!(f.worktrees(), worktrees, "git worktree list is unchanged");
        assert!(f.no_batch());
        assert_eq!(f.snapshot(&[&root, &f.q]), ahead);
        no_folder(&f.d, &o);
        // The second run: the worktree entry taken off the manifest, so the entry equal to the root holds no
        // listed worktree entry and the root fence alone decides. The tree and its git registration stay.
        let rm = run(&["manifest", "remove", T1, "--id", "worktree", "--dir", &s(&f.md)]);
        assert_eq!(code(&rm), 0, "remove worktree: {}", err(&rm));
        let ahead = f.snapshot(&[&root, &f.q]);
        let o = f.reap();
        assert!(refused(&o, 2, "row (h), second run").contains("a root itself"), "the refusal names the root fence");
        assert!(f.tree().is_dir() && f.tmp().is_dir(), "nothing moved");
        assert_eq!(f.worktrees(), worktrees, "git worktree list is unchanged");
        assert!(f.no_batch());
        assert_eq!(f.snapshot(&[&root, &f.q]), ahead);
        no_folder(&f.d, &o);
    }
    // (i) a `--workspace-root` spelled through a linked parent folder (the last folder real) reaps as the
    // real path does.
    {
        let f = Fix::new(false);
        symlink(&f.d, f.d.join("alias")).unwrap();
        let o = f.reap_over(&[("--workspace-root", s(&f.d.join("alias").join("W")))]);
        assert_eq!(code(&o), 0, "stderr: {}", err(&o));
        assert_eq!(out(&o), format!("reap=done ticket={T1} moved=2 crossed=0 left=0\n"));
        assert!(!f.tmp().exists() && !f.tree().exists(), "tmp and the tree moved");
    }
    // (i) a `--workspace-root` that is itself a link
    {
        let f = Fix::new(false);
        let link = f.d.join("W-link");
        symlink(&f.ws, &link).unwrap();
        let ahead = f.snapshot(&[&f.root(), &f.q]);
        let o = f.reap_over(&[("--workspace-root", s(&link))]);
        assert!(refused(&o, 2, "row (i), a linked workspace root").contains("link"), "the refusal names the link");
        assert!(f.no_batch() && f.tmp().is_dir(), "nothing moved");
        assert_eq!(f.snapshot(&[&f.root(), &f.q]), ahead);
        no_folder(&f.d, &o);
    }
    // (i) a `--workspace-root` that does not hold the roots
    {
        let f = Fix::new(false);
        let elsewhere = f.d.join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        let ahead = f.snapshot(&[&f.root(), &f.q]);
        let o = f.reap_over(&[("--workspace-root", s(&elsewhere))]);
        refused(&o, 2, "row (i), a workspace root that holds no listed path");
        assert!(f.no_batch() && f.tmp().is_dir(), "nothing moved");
        assert_eq!(f.snapshot(&[&f.root(), &f.q]), ahead);
        no_folder(&f.d, &o);
    }
}

// ---------------------------------------------------------------- the refusals of the command line and of a listed path

/// The command line (exit 2, the error line and the USAGE text) and three listed-path spellings (exit 2, one
/// line) are refused with nothing read into a move: a bad value, an unknown option, a repeat, a missing option,
/// a missing value, the ticket, a `..` or `.` segment, and a spelling that is not the canonical one.
#[test]
fn reap_refuses_bad_input() {
    let f = Fix::new(false);
    let good = f.cmd(T1, &[]);
    let usage = |what: &str, v: &[String]| {
        let o = run_vec(v);
        assert_eq!(code(&o), 2, "{what}: exit {} with stdout {:?} and stderr {}", code(&o), out(&o), err(&o));
        assert_eq!(out(&o), "", "{what}: stdout is not empty");
        let text = err(&o);
        let lines: Vec<&str> = text.trim_end().lines().collect();
        assert!(lines.len() == 2 && lines[0].starts_with("harness: error: ") && lines[1].starts_with("usage: harness quarantine "), "{what}: stderr: {text}");
    };
    let bad_values: [(&str, (&str, String)); 10] = [
        ("the sweep's --role", ("--role", "x".to_string())),
        ("an unknown option", ("--cut", "yes".to_string())),
        ("a --ts-ms that is not a number", ("--ts-ms", "soon".to_string())),
        ("an empty --ts-ms", ("--ts-ms", String::new())),
        ("an empty --config", ("--config", String::new())),
        ("a relative --manifest-dir", ("--manifest-dir", "M".to_string())),
        ("a --manifest-dir with a parent part", ("--manifest-dir", format!("{}/M/../M", f.d.display()))),
        ("a relative --log", ("--log", "events.jsonl".to_string())),
        ("a relative --workspace-root", ("--workspace-root", "W".to_string())),
        ("a --repo that is no token", ("--repo", "Not A Token".to_string())),
    ];
    for (what, over) in bad_values {
        usage(what, &f.cmd(T1, &[over]));
    }
    for flag in ["--manifest-dir", "--lanes-dir", "--config", "--log", "--quarantine-dir", "--workspace-root", "--repo"] {
        let mut v = good.clone();
        let i = v.iter().position(|x| x == flag).expect("the base line holds the flag");
        v.drain(i..i + 2);
        usage(&format!("{flag} not given"), &v);
    }
    // `--ts-ms` is the one option that may be left out: the run then takes the wall clock (another fixture,
    // since that run moves)
    {
        let other = Fix::new(false);
        let mut v = other.cmd(T1, &[]);
        v.truncate(v.len() - 2);
        let o = run_vec(&v);
        assert_eq!(code(&o), 0, "no --ts-ms: {}", err(&o));
        assert_eq!(out(&o), format!("reap=done ticket={T1} moved=2 crossed=0 left=0\n"));
        assert_eq!(other.batches(T1).len(), 1, "one batch, named by the wall clock");
    }
    let mut twice = good.clone();
    twice.extend(["--repo".to_string(), "r-2".to_string()]);
    usage("an option given twice", &twice);
    let mut no_value = good.clone();
    no_value.pop();
    usage("an option without its value", &no_value);
    let mut no_ticket = good.clone();
    no_ticket.remove(2);
    usage("no ticket", &no_ticket);
    let mut two_tickets = good.clone();
    two_tickets.insert(3, "t9".to_string());
    usage("two tickets", &two_tickets);
    let mut bad_ticket = good.clone();
    bad_ticket[2] = "Bad/Ticket".to_string();
    usage("a ticket that is no token", &bad_ticket);
    assert!(f.no_batch() && f.tmp().is_dir() && f.tree().is_dir(), "nothing moved");
    // a listed path with a `..` segment and one with a `.` segment: the reader accepts both spellings (the
    // text starts at the root's text), the fence reads the raw text
    let root = f.root();
    for (what, path) in [("a `..` segment", format!("{}/../victim", root.display())), ("a `.` segment", format!("{}/./tmp2", root.display()))] {
        append_line(&f.md, T1, &format!(r#"{{"v":1,"op":"add","ticket":"t1","id":"esc","class":"temp_dir","path":"{path}","ts_ms":1731000000123}}"#));
        let ahead = f.snapshot(&[&root, &f.q]);
        let o = f.reap();
        let text = refused(&o, 2, what);
        assert!(text.contains("component"), "{what}: {text}");
        assert!(f.no_batch() && f.tmp().is_dir(), "{what}: nothing moved");
        assert_eq!(f.snapshot(&[&root, &f.q]), ahead, "{what}: the roots and the quarantine dir are unchanged");
        // take the line off again for the next spelling
        let mfile = f.md.join(format!("{T1}.jsonl"));
        let mut bytes = fs::read(&mfile).unwrap();
        let cut = bytes.iter().rposition(|b| *b == b'\n').unwrap();
        let cut = bytes[..cut].iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        bytes.truncate(cut);
        fs::write(&mfile, &bytes).unwrap();
    }
    // a listed path spelled through a link (a hand-written manifest whose root line keeps that spelling): the
    // root canonicalizes inside the workspace root, the entry's text does not start there
    symlink(&f.d, f.d.join("alias")).unwrap();
    let via_alias = f.d.join("alias").join("W").join(T1);
    fs::write(
        f.md.join("t3.jsonl"),
        format!(
            "{{\"v\":1,\"op\":\"root\",\"ticket\":\"t3\",\"path\":\"{}\",\"ts_ms\":1}}\n{{\"v\":1,\"op\":\"add\",\"ticket\":\"t3\",\"id\":\"x\",\"class\":\"temp_dir\",\"path\":\"{}\",\"ts_ms\":2}}\n",
            s(&via_alias),
            s(&via_alias.join("tmp"))
        ),
    )
    .unwrap();
    let ahead = f.snapshot(&[&root, &f.q]);
    let text = refused(&run_vec(&f.cmd("t3", &[])), 2, "a listed path spelled outside the workspace root");
    assert!(text.contains("outside the workspace root"), "{text}");
    assert!(f.no_batch() && f.tmp().is_dir(), "nothing moved");
    assert_eq!(f.snapshot(&[&root, &f.q]), ahead);
}

// ---------------------------------------------------------------- ac03: the state

/// One refused row of ac03: exit 1, the one stderr line, no batch, the files unchanged.
fn refused_state(f: &Fix, state: &str, what: &str) {
    let ahead = f.snapshot(&[&f.md, &f.root(), &f.lanes, &f.logs, &f.q]);
    let o = f.reap();
    assert_eq!(refused(&o, 1, what), format!("harness: error: reap refused state={state}\n"), "{what}");
    assert!(f.no_batch(), "{what}: no batch");
    assert_eq!(f.snapshot(&[&f.md, &f.root(), &f.lanes, &f.logs, &f.q]), ahead, "{what}: the file list or a sha256 changed");
    assert!(f.tmp().is_dir() && f.tree().is_dir(), "{what}: nothing moved");
    no_folder(&f.d, &o);
}

/// ac03: reap goes on for `inactive` alone. The lane held, the lane parked, a live process entry, a torn
/// manifest tail and a corrupt manifest line are refused with exit 1 and one stderr line.
#[test]
fn reap_refuses_unless_inactive() {
    {
        let f = Fix::new(false);
        f.claim(T1);
        refused_state(&f, "held", "the lane held");
        f.release(T1);
    }
    {
        let f = Fix::new(false);
        f.claim(T1);
        f.park(T1);
        refused_state(&f, "parked", "the lane parked");
        f.release(T1);
    }
    {
        let f = Fix::new(false);
        let (pid, _guard) = start_sleep(&f, None);
        refused_state(&f, "active", "a live process entry");
        assert!(alive(pid), "reap did not stop the sleep");
        kill_9(pid);
    }
    {
        let f = Fix::new(false);
        append_line(&f.md, T1, "{\"v\":1,\"op\":\"add\"");
        refused_state(&f, "unknown", "a torn manifest tail");
    }
    {
        let f = Fix::new(false);
        append_line(&f.md, T1, "{not json}");
        refused_state(&f, "unknown", "a corrupt manifest line");
    }
}

/// ac03: a state the door cannot answer is exit 2: a lanes dir that is a file, a missing manifest, and a
/// manifest tail torn by a seam after the state read and ahead of the entry list.
#[test]
fn recover_error_is_exit_2() {
    {
        let f = Fix::new(false);
        fs::remove_dir(&f.lanes).unwrap();
        fs::write(&f.lanes, b"").unwrap();
        let o = f.reap();
        refused(&o, 2, "a lanes dir that is a file");
        assert!(f.no_batch() && f.tmp().is_dir(), "nothing moved, no batch made");
        no_folder(&f.d, &o);
    }
    {
        let f = Fix::new(false);
        let o = run_vec(&f.cmd("no-such", &[]));
        refused(&o, 2, "a missing manifest");
        assert!(f.no_batch() && f.tmp().is_dir(), "nothing moved, no batch made");
        no_folder(&f.d, &o);
    }
    {
        let f = Fix::new(false);
        let mfile = f.md.join(format!("{T1}.jsonl"));
        let step = move |p: Point| {
            if p == Point::AfterState {
                use std::io::Write;
                let mut file = fs::OpenOptions::new().append(true).open(&mfile).unwrap();
                file.write_all(b"{\"v\":1,\"op\":\"add\"").unwrap();
            }
        };
        match reap::reap_with_step(&f.args(), &dev_of, &step) {
            Err(Stop(2, line)) => assert!(line.contains("damaged"), "the entry list refuses the torn manifest: {line}"),
            other => panic!("expected exit 2, got {:?}", other.map_err(|st| st.1)),
        }
        assert!(f.no_batch() && f.tmp().is_dir(), "nothing moved, no batch made");
        assert!(!f.q.join(T1).exists(), "no shelf was made");
    }
}

/// ac03: the state is read again ahead of a move and ahead of a cross-off remove line. A claim that lands
/// after the opening item stops the run with exit 3; a claim ahead of the opening cross-off stops it the same
/// way; released, a re-run handles the rest.
#[test]
fn reap_stops_on_claim_between_items() {
    let f = Fix::new(false);
    let extra = f.root().join("extra");
    f.add("extra", "temp_dir", &extra);
    fs::create_dir_all(&extra).unwrap();
    fs::write(extra.join("one.txt"), b"extra bytes").unwrap();
    fs::write(f.tmp().join("scratch.txt"), b"scratch bytes").unwrap();
    f.add("gone", "temp_dir", &f.root().join("gone-tmp"));
    f.claim(T1);
    f.release(T1);
    let claim = {
        let (tf, lanes, cfg) = (f.ticket_file(T1), f.lanes.clone(), f.cfg.clone());
        let scope = f.d.join(format!("scope-{T1}.txt"));
        fs::write(&scope, format!("src/{T1}.rs\n")).unwrap();
        move || {
            let o = run(&["lane", "claim", &s(&tf), "--lanes-dir", &s(&lanes), "--config", &s(&cfg), "--scope-file", &s(&scope)]);
            assert!(o.status.success(), "the seam's claim: {}", err(&o));
        }
    };
    // run 1: the claim lands after the opening item (`extra` moves ahead of `tmp` in byte order)
    {
        let done = Cell::new(false);
        let step = |p: Point| {
            if p == Point::Item(1) && !done.get() {
                done.set(true);
                claim();
            }
        };
        match reap::reap_with_step(&f.args(), &dev_of, &step) {
            Err(Stop(3, line)) => assert_eq!(line, CHANGED),
            other => panic!("expected exit 3, got {:?}", other.map_err(|st| st.1)),
        }
        assert!(done.get(), "the seam ran ahead of the second item");
        let batches = f.batches(T1);
        assert_eq!(batches.len(), 1, "one batch");
        assert_eq!(names(&batches[0]), vec!["i-1/one.txt".to_string(), "journal.jsonl".to_string()], "the opening item alone is on the shelf");
        assert_eq!(fs::read(batches[0].join("i-1/one.txt")).unwrap(), b"extra bytes");
        assert!(!extra.exists(), "the opening item left the root");
        assert!(f.tmp().join("scratch.txt").exists(), "the second item was not moved");
        assert_eq!(f.quarantined().len(), 1, "one event, for the moved item");
        let listed = f.list(T1);
        assert_eq!(listed.len(), 3, "worktree, tmp and gone are listed: {listed:?}");
    }
    f.release(T1);
    // run 2: the claim lands ahead of the opening cross-off remove line
    {
        let done = Cell::new(false);
        let step = |p: Point| {
            if p == Point::Cross(0) && !done.get() {
                done.set(true);
                claim();
            }
        };
        match reap::reap_with_step(&f.args(), &dev_of, &step) {
            Err(Stop(3, line)) => assert_eq!(line, CHANGED),
            other => panic!("expected exit 3, got {:?}", other.map_err(|st| st.1)),
        }
        assert!(done.get(), "the seam ran ahead of the cross-off");
        assert!(!f.tmp().exists() && !f.tree().exists(), "the moves ahead of the cross-off happened");
        assert_eq!(f.batches(T1).len(), 2, "a second batch");
        assert_eq!(f.list(T1), vec![format!("gone\ttemp_dir\t{}", f.root().join("gone-tmp").display())], "the crossed entry is still listed");
    }
    f.release(T1);
    // run 3: released, the verb handles the rest
    let o = f.reap();
    assert_eq!(code(&o), 0, "stderr: {}", err(&o));
    assert_eq!(out(&o), format!("reap=done ticket={T1} moved=0 crossed=1 left=0\n"));
    assert!(f.list(T1).is_empty(), "no entry is listed: {:?}", f.list(T1));
    assert_eq!(f.batches(T1).len(), 2, "no batch when nothing moves");
}

// ---------------------------------------------------------------- ac04: no delete, dead pids crossed off

/// ac04: reap.rs holds no delete call and no signal call, passes the state rule its probe helper, and its one git
/// call is the move: the git words that take a work tree away or rewrite git's records are banned as quoted argv.
#[test]
fn reap_has_no_delete_call() {
    let src = fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/quarantine/reap.rs")).expect("reap.rs is committed and utf-8");
    for banned in [
        "remove_file",
        "remove_dir",
        "delete_listed",
        "walk_and_delete",
        "worktree remove",
        "unlink",
        "/bin/kill",
        "libc::kill",
        "Signal",
        "\"remove\"",
        "\"prune\"",
        "\"repair\"",
        "\"--force\"",
        "\"-f\"",
    ] {
        assert!(!src.contains(banned), "reap.rs holds `{banned}`");
    }
    assert!(src.contains("recover::KILL_HELPER"), "reap.rs passes the state rule its probe helper");
    assert!(src.contains("\"move\""), "reap.rs holds the `worktree move` argv word");
}

/// The `reap_crosses_dead_process` setup: `sleep 300` started with a port, killed with `kill -9`, its ending
/// recorded, a listed `gone` path that was made at no time, the lane claimed and released.
fn dead_process_fixture() -> Fix {
    let f = Fix::new(false);
    let port = free_port();
    let (pid, _guard) = start_sleep(&f, Some(port));
    kill_9(pid);
    // the waiter records the ending once the program is reaped: wait for the `exit` evidence file
    assert!(poll(20_000, || exit_file(&f).exists()), "the ending was not recorded after 20 s");
    f.add("gone", "temp_dir", &f.root().join("gone-tmp"));
    f.claim(T1);
    f.release(T1);
    f
}

/// What one `reap_crosses_dead_process` case checks after the reap: the line, the remove lines, the events.
/// `worktrees_ahead` is the porcelain output taken ahead of the reap. With the tree there, the tree is the fifth
/// item and its `quarantined` event is written; with the tree gone, the worktree entry is crossed off with the
/// other three and reap runs no git.
fn check_dead_process_reap(f: &Fix, tree_gone: bool, worktrees_ahead: &str) {
    let o = f.reap();
    assert_eq!(code(&o), 0, "stderr: {}", err(&o));
    // `harness process start` lists three evidence entries ahead of the spawn (supervisor.rs:506) and they are
    // there once the ending is recorded, so they move like the other evidence entries: `tmp` and the three
    // files are the four items (five with the tree); the process entry, its port entry and `gone` are the three
    // crossed off (four with the worktree entry when the tree is gone).
    let (moved, crossed, count) = if tree_gone { (4, 4, 4) } else { (5, 3, 5) };
    assert_eq!(out(&o), format!("reap=done ticket={T1} moved={moved} crossed={crossed} left=0\n"));
    no_folder(&f.d, &o);
    assert!(f.list(T1).is_empty(), "no entry is listed: {:?}", f.list(T1));
    // remove lines for the dead process entry, its `<id>.port` entry, the absent `gone` entry and the worktree
    // entry (moved or crossed off, it is crossed off the manifest)
    let mfile = fs::read_to_string(f.md.join(format!("{T1}.jsonl"))).unwrap();
    for id in ["sleep-1", "sleep-1.port", "gone", "worktree"] {
        assert!(mfile.contains(&format!("\"op\":\"remove\",\"ticket\":\"t1\",\"id\":\"{id}\"")), "no remove line for {id}");
    }
    assert!(!f.root().join("gone-tmp").exists(), "the absent path was not made");
    // no `quarantined` event for a crossed entry: the events name the moved paths alone
    let events = f.quarantined();
    assert_eq!(events.len(), count, "{count} events: {events:?}");
    let froms = fields(&events, "from");
    assert_eq!(froms.iter().filter(|x| *x == "t1/tmp").count(), 1, "{froms:?}");
    assert_eq!(froms.iter().filter(|x| x.starts_with("t1/evidence/proc/sleep-1.")).count(), 3, "{froms:?}");
    assert_eq!(froms.iter().filter(|x| *x == "t1/tree").count(), usize::from(!tree_gone), "the tree has an event when it moved, none when it is gone: {froms:?}");
    assert!(events.iter().all(|l| !l.contains("gone")), "no event for `gone`: {events:?}");
    let batches = f.batches(T1);
    assert_eq!(batches.len(), 1, "one batch");
    assert!(!f.tree().exists(), "the tree path is gone from the root");
    if tree_gone {
        assert_eq!(f.worktrees(), worktrees_ahead, "git worktree list is unchanged: reap ran no git");
    } else {
        assert!(!worktrees_ahead.is_empty() && f.worktrees().contains(&format!("worktree {}\n", batches[0].join("i-5").display())), "git names the shelved tree: {}", f.worktrees());
    }
}

/// ac04: at state `inactive` the rule counted no live and no unknown entry, so a dead process entry and its
/// port entry are crossed off with remove lines, and so is a listed path that is not there; none of the three
/// gets an event. `tmp` and the work tree move; a work tree that is not there is crossed off the same way, with
/// no event and no git call.
#[test]
fn reap_crosses_dead_process() {
    {
        let f = dead_process_fixture();
        let worktrees = f.worktrees();
        check_dead_process_reap(&f, false, &worktrees);
    }
    // the second case: the tree removed by git ahead of the reap; the worktree entry is still listed
    {
        let f = dead_process_fixture();
        git(&f.repo, &["worktree", "remove", &s(&f.tree())]);
        assert!(!f.tree().exists(), "the tree was removed");
        let worktrees = f.worktrees();
        check_dead_process_reap(&f, true, &worktrees);
    }
}

// ---------------------------------------------------------------- p2c-reap-b2a: the journal read back

/// One hand-planted journal intent line (newline included).
fn intent_line(item: &str, rel: &[u8], reason: &str) -> String {
    format!("{{\"item\":\"{item}\",\"src_hex\":\"{}\",\"reason\":\"{reason}\"}}\n", hex(rel))
}

/// A hand-planted batch folder `<Q>/<id>/<name>` holding the journal bytes and, when `item` is set, a file `i-1`.
fn plant(f: &Fix, id: &str, name: &str, journal: &[u8], item: Option<&[u8]>) -> PathBuf {
    let dir = f.q.join(id).join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("journal.jsonl"), journal).unwrap();
    if let Some(b) = item {
        fs::write(dir.join("i-1"), b).unwrap();
    }
    dir
}

/// How many files or folders named `name` sit under `dir` (a folder that is not there holds none).
fn count_named(dir: &Path, name: &str) -> usize {
    names(dir).into_iter().filter(|rel| rel.rsplit('/').next() == Some(name)).count()
}

/// The `reap_rerun_after_stop` fixture: the listed `extra` folder holding `one.txt`, `scratch.txt` in the listed
/// `tmp`, the lane claimed and released. The move order is `extra` (i-1) then `tmp` (i-2): equal depth, byte order.
fn rerun_fixture() -> Fix {
    let f = Fix::new(false);
    let extra = f.root().join("extra");
    f.add("extra", "temp_dir", &extra);
    fs::create_dir_all(&extra).unwrap();
    fs::write(extra.join("one.txt"), b"extra bytes").unwrap();
    fs::write(f.tmp().join("scratch.txt"), b"scratch bytes").unwrap();
    f.claim(T1);
    f.release(T1);
    f
}

/// Run 1, stopped by the seam at `stop` with nothing more written: what is on disk at that point is checked here.
fn stopped(f: &Fix, stop: Point) {
    let hit = Cell::new(false);
    let halt = |p: Point| {
        let mine = p == stop && !hit.get();
        if mine {
            hit.set(true);
        }
        mine
    };
    match reap::reap_with_halt(&f.args(), &dev_of, &halt) {
        Err(Stop(3, line)) => assert_eq!(line, "harness: error: reap halted at a test seam"),
        other => panic!("run 1 did not stop at {stop:?}: {:?}", other.map_err(|st| st.1)),
    }
    assert!(hit.get(), "the seam ran at {stop:?}");
    let batches = f.batches(T1);
    assert_eq!(batches.len(), 1, "run 1 made one batch");
    let batch = &batches[0];
    let still_listed = vec![format!("worktree\tworktree\t{}", f.tree().display()), format!("tmp\ttemp_dir\t{}", f.tmp().display())];
    let events = f.quarantined().len();
    match stop {
        // after the intent line of item 2: the line is on disk, the item is not on the shelf, `tmp` is in place
        Point::Intent(1) => {
            assert_eq!(names(batch), vec!["i-1/one.txt", "journal.jsonl"]);
            assert_eq!(fs::read_to_string(batch.join("journal.jsonl")).unwrap().lines().count(), 2, "two intent lines");
            assert!(f.tmp().join("scratch.txt").is_file(), "`tmp` was not moved");
            assert_eq!(events, 1, "one event, for `extra`");
            assert_eq!(f.list(T1), still_listed, "`extra` was crossed off, `tmp` is still listed");
        }
        // after the move of item 2: on the shelf, no event for it, no remove line for it
        Point::Move(1) => {
            assert_eq!(names(batch), vec!["i-1/one.txt", "i-2/scratch.txt", "journal.jsonl"]);
            assert!(!f.tmp().exists(), "`tmp` left the root");
            assert_eq!(events, 1, "one event, for `extra`");
            assert_eq!(f.list(T1), still_listed, "`extra` was crossed off, `tmp` is still listed");
        }
        // after the event of item 2: the event is on disk, no remove line for it
        Point::Event(1) => {
            assert_eq!(names(batch), vec!["i-1/one.txt", "i-2/scratch.txt", "journal.jsonl"]);
            assert!(!f.tmp().exists(), "`tmp` left the root");
            assert_eq!(events, 2, "two events");
            assert_eq!(f.list(T1), still_listed, "`extra` was crossed off, `tmp` is still listed");
        }
        _ => {}
    }
}

/// What rows (a) to (c) of `reap_rerun_after_stop` hold after the re-run: no entry is listed; three `quarantined`
/// events with reason `orphan` whose `to` values differ and name items on the shelf, one for the `extra` folder,
/// one for the `tmp` folder and one for the work tree; `one.txt` and `scratch.txt` sit once on the shelf,
/// byte-equal to the originals; the tree path left the root and `git worktree list` names the shelved tree in
/// place of the listed path (`worktrees_ahead` is its output ahead of the re-run).
fn settled_twice(f: &Fix, worktrees_ahead: &str) -> Vec<String> {
    assert!(f.list(T1).is_empty(), "no entry is listed: {:?}", f.list(T1));
    let events = f.quarantined();
    assert_eq!(events.len(), 3, "exactly three `quarantined` events: {events:?}");
    assert!(events.iter().all(|l| field(l, "reason") == "orphan" && field(l, "ticket") == T1 && field(l, "repo") == "r-1"), "{events:?}");
    let mut froms = fields(&events, "from");
    froms.sort();
    assert_eq!(froms, vec!["t1/extra".to_string(), "t1/tmp".to_string(), "t1/tree".to_string()], "{events:?}");
    let tos = fields(&events, "to");
    let mut distinct = tos.clone();
    distinct.sort();
    distinct.dedup();
    assert_eq!(distinct.len(), 3, "the three events name different items: {events:?}");
    let extra_to = field(events.iter().find(|l| field(l, "from") == "t1/extra").unwrap(), "to");
    let tmp_to = field(events.iter().find(|l| field(l, "from") == "t1/tmp").unwrap(), "to");
    let tree_to = field(events.iter().find(|l| field(l, "from") == "t1/tree").unwrap(), "to");
    assert_eq!(fs::read(f.q.join(&extra_to).join("one.txt")).unwrap(), b"extra bytes", "the `extra` event names its folder on the shelf");
    assert!(f.q.join(&tmp_to).join("scratch.txt").is_file(), "the `tmp` event names its folder on the shelf: {tmp_to}");
    assert_eq!((count_named(&f.q, "one.txt"), count_named(&f.q, "scratch.txt")), (1, 1), "the two files sit once on the shelf");
    assert_eq!(fs::read(f.q.join(&tmp_to).join("scratch.txt")).unwrap(), b"scratch bytes");
    assert!(!f.tree().exists(), "the tree path left the root");
    assert_eq!(f.worktrees(), worktrees_ahead.replace(&f.tree().display().to_string(), &f.q.join(&tree_to).display().to_string()), "git names the shelved tree in place of the listed path");
    tos
}

/// A re-run that exits 0: the exit code and the stdout line.
fn rerun_line(f: &Fix, what: &str, line: &str) -> Output {
    let o = f.reap();
    assert_eq!(code(&o), 0, "{what}: exit {} with stderr {}", code(&o), err(&o));
    assert_eq!(out(&o), format!("{line}\n"), "{what}");
    no_folder(&f.d, &o);
    o
}

/// ac01 (p2c-reap-b2a): a reap stopped mid-item finishes on a re-run, with one `quarantined` event per item. Run 1
/// is stopped by the library seam at one point of item 2 (`tmp`), and in row (f) right after the git move of item 3
/// (the work tree); one fixture per row; the re-run is the binary.
#[test]
fn reap_rerun_after_stop() {
    let done = |moved: usize, crossed: usize| format!("reap=done ticket={T1} moved={moved} crossed={crossed} left=0");
    // (a) after the intent line of item 2: the move did not happen, `tmp` moves in a fresh batch (the tree follows
    // it as the last item)
    {
        let f = rerun_fixture();
        let worktrees = f.worktrees();
        stopped(&f, Point::Intent(1));
        rerun_line(&f, "row (a)", &done(2, 0));
        assert_eq!(f.batches(T1).len(), 2, "`extra` in the batch of run 1, `tmp` and the tree in a fresh batch");
        let tos = settled_twice(&f, &worktrees);
        assert!(tos[1].ends_with("/i-1"), "`tmp` is item 1 of a fresh batch: {tos:?}");
    }
    // (b) after the move of item 2: the journal read writes the missing event, the absent rule crosses `tmp`, and
    // the tree moves in a fresh batch
    {
        let f = rerun_fixture();
        let worktrees = f.worktrees();
        stopped(&f, Point::Move(1));
        rerun_line(&f, "row (b)", &done(1, 1));
        assert_eq!(f.batches(T1).len(), 2, "`tmp` stayed in the batch of run 1, the tree moved in a fresh batch");
        let tos = settled_twice(&f, &worktrees);
        assert!(tos[1].ends_with("/i-2"), "the `tmp` event names item 2 of run 1's batch: {tos:?}");
    }
    // (c) after the event of item 2: settled, so the absent rule crosses `tmp` and no second event is written; the
    // tree moves in a fresh batch
    {
        let f = rerun_fixture();
        let worktrees = f.worktrees();
        stopped(&f, Point::Event(1));
        rerun_line(&f, "row (c)", &done(1, 1));
        assert_eq!(f.batches(T1).len(), 2, "the tree moved in a fresh batch");
        settled_twice(&f, &worktrees);
    }
    // (d) after the intent line of item 2, then `tmp` is gone: source and item both absent, crossed with no event;
    // the tree moves
    {
        let f = rerun_fixture();
        stopped(&f, Point::Intent(1));
        fs::remove_dir_all(f.tmp()).unwrap();
        rerun_line(&f, "row (d)", &done(1, 1));
        assert!(f.list(T1).is_empty(), "no entry is listed: {:?}", f.list(T1));
        let events = f.quarantined();
        assert_eq!(fields(&events, "from"), vec!["t1/extra".to_string(), "t1/tree".to_string()], "two events, for `extra` and the tree: {events:?}");
        assert_eq!(f.batches(T1).len(), 2, "the tree moved in a fresh batch");
    }
    // (e) after the move of item 2, then a new `tmp` folder is made: source and item both present, exit 3
    {
        let f = rerun_fixture();
        stopped(&f, Point::Move(1));
        fs::create_dir_all(f.tmp()).unwrap();
        let ahead = f.snapshot(&[&f.root(), &f.q, &f.logs]);
        let o = f.reap();
        assert!(refused(&o, 3, "row (e)").contains("cannot be decided"), "the refusal names the undecided intent");
        assert_eq!(f.snapshot(&[&f.root(), &f.q, &f.logs]), ahead, "the root, the quarantine dir and the log are unchanged");
        no_folder(&f.d, &o);
    }
    // (f) after the git move of item 3, the work tree: the tree is on the shelf with an intent line and no event;
    // the re-run's journal read writes its event and the absent rule crosses the entry. Nothing moves.
    {
        let f = rerun_fixture();
        let worktrees = f.worktrees();
        stopped(&f, Point::Move(2));
        let run_1 = f.batches(T1)[0].clone();
        assert_eq!(names(&run_1), vec!["i-1/one.txt".to_string(), "i-2/scratch.txt".to_string(), "i-3/.git".to_string(), "i-3/f.txt".to_string(), "journal.jsonl".to_string()], "row (f): `extra`, `tmp`, then the tree with its git record, on the shelf of run 1");
        let journal = fs::read_to_string(run_1.join("journal.jsonl")).unwrap();
        let lines: Vec<&str> = journal.lines().collect();
        assert_eq!(lines.len(), 3, "row (f): three intent lines: {journal}");
        assert!(lines[2].contains(&format!("\"item\":\"i-3\",\"src_hex\":\"{}\"", hex(b"t1/tree"))), "row (f): the third line names the tree's source: {journal}");
        assert!(!f.tree().exists(), "row (f): the tree path left the root");
        assert!(f.worktrees().contains(&format!("worktree {}\n", run_1.join("i-3").display())), "row (f): git names the shelved tree: {}", f.worktrees());
        let mut froms = fields(&f.quarantined(), "from");
        froms.sort();
        assert_eq!(froms, vec!["t1/extra".to_string(), "t1/tmp".to_string()], "row (f): two events, for `extra` and `tmp`");
        assert_eq!(f.list(T1), vec![format!("worktree\tworktree\t{}", f.tree().display())], "row (f): the worktree entry alone is still listed");
        rerun_line(&f, "row (f)", &done(0, 1));
        assert_eq!(f.batches(T1), vec![run_1.clone()], "row (f): the batch of run 1 alone");
        let tos = settled_twice(&f, &worktrees);
        assert_eq!(f.q.join(&tos[2]), run_1.join("i-3"), "row (f): the tree's event names item i-3 of run 1's batch: {tos:?}");
    }
}

/// ac02 (p2c-reap-b2a): the two readers stay apart. Reap's reader takes reason `orphan` and `r-` names; the
/// sweep's keeps its two reasons and its `b-` names.
#[test]
fn reap_journal_reasons_apart() {
    // (1) a hand-planted `r-` journal line with the sweep's reason `unmanifested`: reap refuses it
    {
        let f = Fix::new(false);
        let planted = plant(&f, T1, "r-1-1-0", intent_line("i-1", b"t1/tmp", "unmanifested").as_bytes(), None);
        let ahead = f.snapshot(&[&f.root(), &f.q]);
        let o = f.reap();
        assert!(refused(&o, 3, "row (1)").contains("cannot decide"), "the refusal names the line");
        assert_eq!(f.batches(T1), vec![planted], "no batch is made");
        assert!(f.quarantined().is_empty(), "no `quarantined` event");
        assert_eq!(f.snapshot(&[&f.root(), &f.q]), ahead, "the root and the quarantine dir are unchanged");
        assert!(f.tmp().is_dir() && f.tree().is_dir(), "nothing moved");
        no_folder(&f.d, &o);
    }
    // (2) a hand-planted `b-` batch with an item and a journal line of reap's reason `orphan`, its source absent:
    // the sweep refuses the line
    {
        let f = Fix::new(false);
        let planted = plant(&f, T1, "b-1-1-0", intent_line("i-1", b"t1/nothing", "orphan").as_bytes(), Some(b"carried"));
        let ahead = f.snapshot(&[&f.root(), &f.q]);
        let o = f.sweep(T1);
        assert!(refused(&o, 3, "row (2)").contains("cannot decide"), "the sweep's refusal names the line");
        assert!(f.quarantined().is_empty(), "no `quarantined` event");
        assert_eq!(f.snapshot(&[&f.root(), &f.q]), ahead, "the root and the quarantine dir are unchanged");
        assert_eq!(names(&planted), vec!["i-1".to_string(), "journal.jsonl".to_string()], "the planted batch is untouched");
        assert!(f.tmp().is_dir() && f.tree().is_dir(), "nothing moved");
        no_folder(&f.d, &o);
        // the same shelf read by reap: the `b-` batch is not looked at, the reap goes on
        let o = f.reap();
        assert_eq!(code(&o), 0, "reap past a `b-` batch: {}", err(&o));
        assert_eq!(out(&o), format!("reap=done ticket={T1} moved=2 crossed=0 left=0\n"));
        assert_eq!(names(&planted), vec!["i-1".to_string(), "journal.jsonl".to_string()], "the planted batch is untouched");
        assert_eq!(fields(&f.quarantined(), "from"), vec!["t1/tmp".to_string(), "t1/tree".to_string()]);
    }
    // (3) an `r-` journal of a stopped reap run whose last bytes are a fragment with no newline: skipped, unchanged
    {
        let f = rerun_fixture();
        stopped(&f, Point::Intent(1));
        let journal = f.batches(T1)[0].join("journal.jsonl");
        let mut bytes = fs::read(&journal).unwrap();
        bytes.extend_from_slice(b"{\"item\":\"i-2\",\"src_hex\":\"74");
        fs::write(&journal, &bytes).unwrap();
        rerun_line(&f, "row (3)", "reap=done ticket=t1 moved=2 crossed=0 left=0");
        assert_eq!(fs::read(&journal).unwrap(), bytes, "the journal's bytes are unchanged");
        assert_eq!(fields(&f.quarantined(), "from").len(), 3, "one event per item: `extra`, `tmp` and the tree");
    }
}

/// ac02 (p2c-reap-b2a): the sweep after a reap, on the same manifest dir, workspace root, quarantine dir and log.
#[test]
fn sweep_after_reap() {
    // (1) after a reap that exits 0: the sweep skips the `r-` batch and carries what the manifest does not name
    {
        let f = rerun_fixture();
        fs::write(f.root().join("stray.txt"), b"a stray file").unwrap();
        let o = f.reap();
        assert_eq!(code(&o), 0, "reap: {}", err(&o));
        assert_eq!(out(&o), format!("reap=done ticket={T1} moved=3 crossed=0 left=0\n"));
        let batches = f.batches(T1);
        assert_eq!(batches.len(), 1, "one `r-` batch");
        let reap_events = f.quarantined();
        let reap_froms = fields(&reap_events, "from");
        assert_eq!(reap_froms.len(), 3, "{reap_events:?}");
        let reap_snapshot = f.snapshot(&batches.iter().map(|p| p.as_path()).collect::<Vec<_>>());
        let o = f.sweep(T1);
        assert_eq!(code(&o), 0, "sweep: {}", err(&o));
        assert_eq!(out(&o), format!("quarantine=done ticket={T1} moved=1\n"));
        assert_eq!(f.snapshot(&batches.iter().map(|p| p.as_path()).collect::<Vec<_>>()), reap_snapshot, "the `r-` batch is unchanged");
        assert_eq!(f.batches(T1), batches, "the sweep made no `r-` batch");
        let events = f.quarantined();
        let sweep_events: Vec<&String> = events.iter().filter(|l| field(l, "to").starts_with(&format!("{T1}/b-"))).collect();
        assert_eq!((sweep_events.len(), field(sweep_events[0], "from"), field(sweep_events[0], "reason")), (1, "t1/stray.txt".to_string(), "unmanifested".to_string()), "{events:?}");
        assert!(sweep_events.iter().all(|l| !reap_froms.contains(&field(l, "from"))), "no sweep event has the `from` of a reap event: {sweep_events:?}");
        assert_eq!(events.len(), 4, "three reap events, one sweep event, no duplicate: {events:?}");
        assert_eq!(code(&run(&["events", "verify", "--log", &s(&f.log)])), 0, "the log verifies");
    }
    // (2) after a reap stopped by the seam after the move of item 2: the sweep leaves the `r-` batch and the log
    // alone; then a reap re-run finishes the item
    {
        let f = rerun_fixture();
        stopped(&f, Point::Move(1));
        let batches = f.batches(T1);
        let reap_snapshot = f.snapshot(&batches.iter().map(|p| p.as_path()).collect::<Vec<_>>());
        let log_ahead = fs::read(&f.log).unwrap();
        let o = f.sweep(T1);
        assert_eq!(code(&o), 0, "sweep: {}", err(&o));
        assert_eq!(out(&o), format!("quarantine=done ticket={T1} moved=0\n"));
        assert_eq!(f.snapshot(&batches.iter().map(|p| p.as_path()).collect::<Vec<_>>()), reap_snapshot, "the `r-` batch is unchanged");
        assert_eq!(fs::read(&f.log).unwrap(), log_ahead, "the log gains no event");
        let worktrees = f.worktrees();
        rerun_line(&f, "the re-run", "reap=done ticket=t1 moved=1 crossed=1 left=0");
        assert_eq!(f.batches(T1).len(), 2, "`tmp` stayed in the batch of run 1, the tree moved in a fresh batch");
        settled_twice(&f, &worktrees);
    }
}

/// ac01 (p2c-reap-b2a): a settled intent is skipped. After a reap that exits 0, a new unlisted `tmp` folder at
/// the source of a recorded move changes nothing: no second event, no batch, nothing moved.
#[test]
fn reap_settled_intent_is_skipped() {
    let f = Fix::new(false);
    let o = f.reap();
    assert_eq!(code(&o), 0, "reap: {}", err(&o));
    assert_eq!(out(&o), format!("reap=done ticket={T1} moved=2 crossed=0 left=0\n"));
    fs::create_dir_all(f.tmp()).unwrap();
    fs::write(f.tmp().join("later.txt"), b"a later leftover").unwrap();
    let ahead = f.snapshot(&[&f.root(), &f.q, &f.logs]);
    rerun_line(&f, "the re-run", "reap=done ticket=t1 moved=0 crossed=0 left=0");
    assert_eq!(f.snapshot(&[&f.root(), &f.q, &f.logs]), ahead, "the new folder sits where it was made, and nothing was written");
}

/// ac01 (p2c-reap-b2a): what the journal reader refuses and what it skips, one fixture per row. A refusal is exit
/// 3 with nothing moved and nothing written; the ticket root and the quarantine dir hold what they held.
#[test]
fn reap_journal_reader_refusals() {
    // (a) a complete line that does not decode, one kind per fixture: not JSON, not UTF-8, an empty hex, an odd
    // hex, a non-token item, a reason with a capital, a missing field, a line with a space
    let bad_lines: Vec<(&str, Vec<u8>)> = vec![
        ("not JSON", b"{not json}\n".to_vec()),
        ("not UTF-8", vec![0xff, 0xfe, b'\n']),
        ("an empty hex", intent_line("i-1", b"", "orphan").into_bytes()),
        ("an odd hex", b"{\"item\":\"i-1\",\"src_hex\":\"743\",\"reason\":\"orphan\"}\n".to_vec()),
        ("a non-token item", intent_line("Bad", b"t1/tmp", "orphan").into_bytes()),
        ("a capital in the reason", intent_line("i-1", b"t1/tmp", "Orphan").into_bytes()),
        ("a missing field", b"{\"item\":\"i-1\",\"src_hex\":\"74312f746d70\"}\n".to_vec()),
        ("a space", b"{\"item\": \"i-1\",\"src_hex\":\"74312f746d70\",\"reason\":\"orphan\"}\n".to_vec()),
        ("the sweep's second reason", intent_line("i-1", b"t1/tmp", "retention").into_bytes()),
    ];
    for (what, line) in &bad_lines {
        let f = Fix::new(false);
        plant(&f, T1, "r-1-1-0", line, Some(b"on the shelf"));
        let ahead = f.snapshot(&[&f.root(), &f.q, &f.logs]);
        let o = f.reap();
        let text = refused(&o, 3, what);
        assert!(text.contains("cannot decide"), "{what}: the refusal names the line: {text}");
        assert!(f.quarantined().is_empty(), "{what}: no `quarantined` event");
        assert_eq!(f.snapshot(&[&f.root(), &f.q, &f.logs]), ahead, "{what}: nothing moved, nothing written");
        assert!(f.tmp().is_dir() && f.tree().is_dir(), "{what}: nothing moved");
        no_folder(&f.d, &o);
    }
    // (b) one item named by two lines: exit 3, nothing written for it
    {
        let f = Fix::new(false);
        let two = format!("{}{}", intent_line("i-1", b"t1/extra", "orphan"), intent_line("i-1", b"t1/other", "orphan"));
        plant(&f, T1, "r-1-1-0", two.as_bytes(), Some(b"on the shelf"));
        let ahead = f.snapshot(&[&f.root(), &f.q, &f.logs]);
        let o = f.reap();
        assert!(refused(&o, 3, "an item named twice").contains("twice"), "the refusal names the doubled item");
        assert_eq!(f.snapshot(&[&f.root(), &f.q, &f.logs]), ahead, "nothing moved, nothing written");
        no_folder(&f.d, &o);
    }
    // (c) a source that does not sit inside the workspace root: a parent segment, a leading slash, a dot segment
    for (what, rel) in [("a parent segment", b"../W/t1/tmp".as_slice()), ("a leading slash", b"/t1/tmp".as_slice()), ("a dot segment", b"./t1/tmp".as_slice())] {
        let f = Fix::new(false);
        plant(&f, T1, "r-1-1-0", intent_line("i-1", rel, "orphan").as_bytes(), Some(b"on the shelf"));
        let ahead = f.snapshot(&[&f.root(), &f.q, &f.logs]);
        let o = f.reap();
        assert!(refused(&o, 3, what).contains("inside the workspace root"), "{what}: the refusal names the source");
        assert_eq!(f.snapshot(&[&f.root(), &f.q, &f.logs]), ahead, "{what}: nothing moved, nothing written");
        no_folder(&f.d, &o);
    }
    // (d) an `r-` name that is a link to a folder outside the quarantine dir: refused, the target is left as it was
    {
        let f = Fix::new(false);
        let target = f.outside.join("batch");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("journal.jsonl"), intent_line("i-1", b"t1/gone", "orphan")).unwrap();
        fs::write(target.join("i-1"), b"outside bytes").unwrap();
        fs::create_dir_all(f.q.join(T1)).unwrap();
        symlink(&target, f.q.join(T1).join("r-1-1-0")).unwrap();
        let ahead = f.snapshot(&[&f.root(), &f.q, &f.outside, &f.logs]);
        let o = f.reap();
        assert!(refused(&o, 3, "a linked batch").contains("not a real folder"), "the refusal names the batch");
        assert_eq!(f.snapshot(&[&f.root(), &f.q, &f.outside, &f.logs]), ahead, "nothing was read into a write, nothing moved");
        no_folder(&f.d, &o);
    }
    // (e) an `r-` name that is a file
    {
        let f = Fix::new(false);
        fs::create_dir_all(f.q.join(T1)).unwrap();
        fs::write(f.q.join(T1).join("r-1-1-0"), b"a file").unwrap();
        let ahead = f.snapshot(&[&f.root(), &f.q, &f.logs]);
        let o = f.reap();
        assert!(refused(&o, 3, "a file named like a batch").contains("not a real folder"));
        assert_eq!(f.snapshot(&[&f.root(), &f.q, &f.logs]), ahead);
        no_folder(&f.d, &o);
    }
    // (f) a journal that is a link to a file outside the quarantine dir, and one that is a folder
    {
        let f = Fix::new(false);
        let journal_file = f.outside.join("journal.jsonl");
        fs::write(&journal_file, intent_line("i-1", b"t1/gone", "orphan")).unwrap();
        let planted = f.q.join(T1).join("r-1-1-0");
        fs::create_dir_all(&planted).unwrap();
        fs::write(planted.join("i-1"), b"on the shelf").unwrap();
        symlink(&journal_file, planted.join("journal.jsonl")).unwrap();
        let ahead = f.snapshot(&[&f.root(), &f.q, &f.outside, &f.logs]);
        let o = f.reap();
        assert!(refused(&o, 3, "a linked journal").contains("not a regular file"), "the refusal names the journal");
        assert_eq!(f.snapshot(&[&f.root(), &f.q, &f.outside, &f.logs]), ahead, "nothing moved, nothing written");
        no_folder(&f.d, &o);
    }
    {
        let f = Fix::new(false);
        let planted = f.q.join(T1).join("r-1-1-0");
        fs::create_dir_all(planted.join("journal.jsonl")).unwrap();
        fs::write(planted.join("i-1"), b"on the shelf").unwrap();
        let ahead = f.snapshot(&[&f.root(), &f.q, &f.logs]);
        let o = f.reap();
        assert!(refused(&o, 3, "a journal that is a folder").contains("not a regular file"));
        assert_eq!(f.snapshot(&[&f.root(), &f.q, &f.logs]), ahead);
        no_folder(&f.d, &o);
    }
    // (g) a log the reader refuses: corrupted by the seam after the state read, ahead of the journal read
    {
        let f = Fix::new(false);
        plant(&f, T1, "r-1-1-0", intent_line("i-1", b"t1/gone", "orphan").as_bytes(), Some(b"on the shelf"));
        let log = f.log.clone();
        let step = move |p: Point| {
            if p == Point::AfterState {
                use std::io::Write;
                let mut file = fs::OpenOptions::new().append(true).open(&log).unwrap();
                file.write_all(b"{not json}\n").unwrap();
            }
        };
        let ahead = f.snapshot(&[&f.root(), &f.q]);
        let log_ahead = fs::read(&f.log).unwrap();
        match reap::reap_with_step(&f.args(), &dev_of, &step) {
            Err(Stop(3, line)) => assert!(line.contains("cannot be read whole"), "the refusal names the log: {line}"),
            other => panic!("expected exit 3, got {:?}", other.map_err(|st| st.1)),
        }
        assert_eq!(fs::read(&f.log).unwrap(), [log_ahead.as_slice(), b"{not json}\n"].concat(), "the log holds its bytes and the seam's line alone");
        assert_eq!(f.snapshot(&[&f.root(), &f.q]), ahead, "nothing moved");
        assert!(f.tmp().is_dir(), "nothing moved");
    }
    // (h) skipped, the reap goes on (`tmp` is item i-1 of the one new batch): a batch with no journal, an empty
    // journal, a journal of a final fragment alone, and names one stroke off the batch shape
    for (what, name, journal) in [
        ("no journal", "r-1-1-0", None),
        ("an empty journal", "r-1-1-0", Some(Vec::new())),
        ("a fragment alone", "r-1-1-0", Some(b"{\"item\":\"i-1\"".to_vec())),
        ("two digit groups", "r-1-1", Some(b"{not json}\n".to_vec())),
        ("a letter where a digit belongs", "r-a-1-0", Some(b"{not json}\n".to_vec())),
        ("no dash after the r", "rr-1-1-0", Some(b"{not json}\n".to_vec())),
        ("a capital r", "R-1-1-0", Some(b"{not json}\n".to_vec())),
        ("an empty group", "r--1-1", Some(b"{not json}\n".to_vec())),
    ] {
        let f = Fix::new(false);
        let planted = plant(&f, T1, name, journal.as_deref().unwrap_or_default(), Some(b"left alone"));
        if journal.is_none() {
            fs::remove_file(planted.join("journal.jsonl")).unwrap();
        }
        let planted_ahead = f.snapshot(&[&planted]);
        rerun_line(&f, what, "reap=done ticket=t1 moved=2 crossed=0 left=0");
        assert_eq!(f.snapshot(&[&planted]), planted_ahead, "{what}: the planted batch is untouched");
        assert!(f.q.join(T1).join(name).join("i-1").is_file(), "{what}: the planted item stays where it was");
        assert_eq!(fields(&f.quarantined(), "from"), vec!["t1/tmp".to_string(), "t1/tree".to_string()], "{what}: one event for `tmp` and one for the tree");
        assert_eq!(f.batches(T1).len(), if name.starts_with("r-") { 2 } else { 1 }, "{what}: one new batch");
    }
    // (i) a hand-planted `r-` batch whose source `t1/gone` no entry lists: nothing to cross, the event is written
    // for the item that is on the shelf
    {
        let f = Fix::new(false);
        plant(&f, T1, "r-1-1-0", intent_line("i-1", b"t1/gone", "orphan").as_bytes(), Some(b"on the shelf"));
        let o = f.reap();
        assert_eq!(code(&o), 0, "{}", err(&o));
        assert_eq!(out(&o), format!("reap=done ticket={T1} moved=2 crossed=0 left=0\n"));
        let mut froms = fields(&f.quarantined(), "from");
        froms.sort();
        assert_eq!(froms, vec!["t1/gone".to_string(), "t1/tmp".to_string(), "t1/tree".to_string()], "the event of the settled item and the events of `tmp` and the tree");
    }
    // (j) a source whose parent is a regular file (stat error other than not-found): exit 3, nothing moved, no event
    {
        let f = Fix::new(false);
        fs::write(f.root().join("blocker"), b"not a folder").unwrap();
        plant(&f, T1, "r-1-1-0", intent_line("i-1", b"t1/blocker/leaf", "orphan").as_bytes(), Some(b"on the shelf"));
        let ahead = f.snapshot(&[&f.root(), &f.q, &f.logs]);
        let o = f.reap();
        let text = refused(&o, 3, "a source under a file");
        assert!(text.contains("a path a journal names cannot be examined; nothing was moved"), "the refusal names the stat error: {text}");
        assert!(f.quarantined().is_empty(), "no `quarantined` event");
        assert_eq!(f.snapshot(&[&f.root(), &f.q, &f.logs]), ahead, "nothing moved, nothing written");
        no_folder(&f.d, &o);
    }
}

// ---------------------------------------------------------------- p2c-reap-b2b: the work tree

/// ac03 (p2c-reap-b2b): a link at the tree path stops reap at the plan step, ahead of the batch, and the git call
/// runs no command named by the repo's config (row (3)). Row (4): a regular file and a fifo at the tree path are
/// refused the same way, at the plan step. The fixture lists `tmp` (item i-1) and the work tree (item i-2),
/// holds `scratch.txt` in `tmp`, and has the lane claimed and released; one fixture per row.
/// Rows (5) to (7) (p2c-reap-b2d): the tree path is swapped at the step seam after `tmp` moved (the tree moved
/// by git to the outside folder, then a link, a plain folder or nothing made at the tree path); the re-check ahead
/// of the tree's intent line stops the run with exit 3: reap's git call does not run.
#[test]
fn reap_tree_path_fence() {
    let fixture = || {
        let f = Fix::new(false);
        fs::write(f.tmp().join("scratch.txt"), b"scratch bytes").unwrap();
        f.claim(T1);
        f.release(T1);
        f
    };
    // (1) a link to a live linked tree outside the roots: the tree moved there by git, then a link to it made at
    // the tree path. (2) A dangling link: the tree removed by git, then a link to a path outside the roots that
    // is not there made at the tree path.
    for dangling in [false, true] {
        let f = fixture();
        let what = if dangling { "row (2), a dangling link" } else { "row (1), a link to a live tree" };
        let moved = f.outside.join("tree");
        if dangling {
            git(&f.repo, &["worktree", "remove", &s(&f.tree())]);
        } else {
            git(&f.repo, &["worktree", "move", &s(&f.tree()), &s(&moved)]);
        }
        assert!(!f.tree().exists(), "{what}: the tree path is free");
        symlink(if dangling { f.outside.join("none") } else { moved }, f.tree()).unwrap();
        let root = f.root();
        let dirs = [root.as_path(), f.q.as_path(), f.outside.as_path()];
        let ahead = f.snapshot(&dirs);
        let worktrees = f.worktrees();
        let o = f.reap();
        let text = refused(&o, 3, what);
        assert!(text.contains("work tree"), "{what}: the refusal names the work tree: {text}");
        assert!(f.no_batch(), "{what}: no batch was made");
        assert_eq!(f.snapshot(&dirs), ahead, "{what}: the ticket root, the quarantine dir and the outside folder hold what they held");
        assert_eq!(f.worktrees(), worktrees, "{what}: git worktree list is unchanged");
        assert!(f.tmp().join("scratch.txt").is_file(), "{what}: `tmp` is in place");
        assert_eq!(
            f.list(T1),
            vec![format!("worktree\tworktree\t{}", f.tree().display()), format!("tmp\ttemp_dir\t{}", f.tmp().display())],
            "{what}: the worktree and tmp entries are still listed"
        );
        assert!(f.quarantined().is_empty(), "{what}: no `quarantined` event");
        no_folder(&f.d, &o);
    }
    // (3) a planted fsmonitor: the test's git calls are made ahead of the plant, then a script outside the roots
    // that makes a mark file and exits 1 is set as `core.fsmonitor` of the repo the tree reads. The move does not
    // run it (the call turns the fsmonitor off).
    {
        let f = fixture();
        let (mark, script) = (f.outside.join("MARK"), f.outside.join("fsm.sh"));
        fs::write(&script, format!("#!/bin/sh\ntouch {}\nexit 1\n", mark.display())).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        // the one git call of the plant, made with the fsmonitor off itself
        git(&f.tree(), &["-c", "core.fsmonitor=false", "config", "core.fsmonitor", &s(&script)]);
        let o = f.reap();
        assert_eq!(code(&o), 0, "row (3): exit {} with stderr {}", code(&o), err(&o));
        assert_eq!(out(&o), format!("reap=done ticket={T1} moved=2 crossed=0 left=0\n"));
        no_folder(&f.d, &o);
        // ahead of the later git calls: the script did not run
        assert!(!mark.exists(), "row (3): the fsmonitor script ran");
        assert!(f.list(T1).is_empty(), "row (3): no entry is listed: {:?}", f.list(T1));
        assert!(!f.tree().exists(), "row (3): the tree path left the root");
        let batches = f.batches(T1);
        assert_eq!(batches.len(), 1, "row (3): one batch");
        assert_eq!(names(&batches[0]), vec!["i-1/scratch.txt".to_string(), "i-2/.git".to_string(), "i-2/f.txt".to_string(), "journal.jsonl".to_string()], "row (3): `tmp`, then the tree with its git record");
        assert_eq!(fields(&f.quarantined(), "from"), vec!["t1/tmp".to_string(), "t1/tree".to_string()], "row (3): one event for `tmp` and one for the tree");
    }
    // (4) a non-folder that is no link at the tree path, refused at the plan step ahead of the batch: the tree
    // removed by git, then (4a) a regular file and (4b) a fifo made at the tree path
    for fifo in [false, true] {
        let f = fixture();
        let what = if fifo { "row (4b), a fifo" } else { "row (4a), a regular file" };
        git(&f.repo, &["worktree", "remove", &s(&f.tree())]);
        assert!(!f.tree().exists(), "{what}: the tree path is free");
        if fifo {
            let o = Command::new("mkfifo").arg(f.tree()).stdin(Stdio::null()).output().unwrap();
            assert!(o.status.success(), "{what}: mkfifo: {}", String::from_utf8_lossy(&o.stderr));
        } else {
            fs::write(f.tree(), b"a plain file").unwrap();
        }
        let root = f.root();
        let dirs = [root.as_path(), f.q.as_path()];
        let ahead = f.snapshot(&dirs);
        assert_eq!(ahead.iter().filter(|(rel, _, _)| rel == &format!("W/{T1}/tree")).count(), 1, "{what}: the non-folder is on the snapshot: {ahead:?}");
        let worktrees = f.worktrees();
        let o = f.reap();
        refused(&o, 3, what);
        assert!(f.no_batch(), "{what}: no `r-` batch was made");
        assert!(err(&o).contains("work tree"), "{what}: the refusal names the work tree: {}", err(&o));
        no_folder(&f.d, &o);
        assert_eq!(f.snapshot(&dirs), ahead, "{what}: the ticket root and the quarantine dir hold what they held");
        assert_eq!(f.worktrees(), worktrees, "{what}: git worktree list is unchanged");
        assert!(f.tmp().join("scratch.txt").is_file(), "{what}: `tmp` is in place");
        assert_eq!(
            f.list(T1),
            vec![format!("worktree\tworktree\t{}", f.tree().display()), format!("tmp\ttemp_dir\t{}", f.tmp().display())],
            "{what}: the worktree and tmp entries are still listed"
        );
        assert!(f.quarantined().is_empty(), "{what}: no `quarantined` event");
    }
    // (5) to (7) (p2c-reap-b2d): at the step seam of the tree (item i-2, after `tmp` moved) the tree is moved by git
    // to `<O>/tree`, then a link to it (5), a plain folder (6) or nothing (7) sits at the tree path. The re-check
    // ahead of the intent line stops the run: `tmp` stays on the shelf with its event and its remove line.
    for (row, swap) in [(5usize, "a link to the moved tree"), (6, "a plain folder"), (7, "nothing")] {
        let f = fixture();
        let what = format!("row ({row}), {swap}");
        let moved = f.outside.join("tree");
        let tree = f.tree();
        let repo = f.repo.clone();
        let base = f.d.clone();
        let outside = f.outside.clone();
        let ran = std::rc::Rc::new(Cell::new(false));
        let shot = std::rc::Rc::new(std::cell::RefCell::new((Vec::new(), String::new())));
        let (what_step, tree_step, moved_step, ran_step, shot_step) =
            (what.clone(), tree.clone(), moved.clone(), ran.clone(), shot.clone());
        let step = move |p: Point| {
            if p != Point::Item(1) {
                return;
            }
            assert!(!ran_step.replace(true), "{what_step}: the step ran twice");
            git(&repo, &["worktree", "move", &s(&tree_step), &s(&moved_step)]);
            assert!(!tree_step.exists(), "{what_step}: the tree path is free");
            if row == 5 {
                symlink(&moved_step, &tree_step).unwrap();
            } else if row == 6 {
                fs::create_dir_all(&tree_step).unwrap();
            }
            let mut v = Vec::new();
            if outside.exists() {
                walk(&outside, &base, &mut v);
            }
            *shot_step.borrow_mut() = (v, git(&repo, &["worktree", "list", "--porcelain"]));
        };
        match reap::reap_with_step(&f.args(), &dev_of, &step) {
            Err(Stop(3, line)) => {
                assert!(line.contains("work tree") && line.contains("changed mid-run"), "{what}: the refusal names the work tree: {line}");
                assert_eq!(line.trim_end().lines().count(), 1, "{what}: one stderr line: {line}");
                assert!(!line.contains(&f.d.to_string_lossy().to_string()), "{what}: no folder path on the line: {line}");
            }
            other => panic!("{what}: expected exit 3, got {:?}", other.map_err(|st| st.1)),
        }
        assert!(ran.get(), "{what}: the step ran");
        let batches = f.batches(T1);
        assert_eq!(batches.len(), 1, "{what}: one batch");
        assert_eq!(names(&batches[0]), vec!["i-1/scratch.txt".to_string(), "journal.jsonl".to_string()], "{what}: `tmp` alone is on the shelf");
        let journal = fs::read_to_string(batches[0].join("journal.jsonl")).unwrap();
        let want = intent_line("i-1", b"t1/tmp", "orphan");
        assert_eq!(journal.lines().collect::<Vec<&str>>(), vec![want.trim_end()], "{what}: one intent line, for `tmp`: {journal}");
        assert_eq!(fields(&f.quarantined(), "from"), vec!["t1/tmp".to_string()], "{what}: one event, for `tmp`");
        assert_eq!(f.list(T1), vec![format!("worktree\tworktree\t{}", tree.display())], "{what}: the worktree entry is listed alone");
        assert_eq!(f.snapshot(&[&f.outside]), shot.borrow().0, "{what}: the outside folder holds what the step left");
        assert_eq!(f.worktrees(), shot.borrow().1, "{what}: git worktree list is what the step recorded");
        match row {
            5 => {
                let meta = fs::symlink_metadata(&tree).unwrap();
                assert!(meta.file_type().is_symlink() && fs::read_link(&tree).unwrap() == moved, "{what}: the link is still at the tree path");
            }
            6 => assert!(fs::symlink_metadata(&tree).unwrap().is_dir(), "{what}: the plain folder is still at the tree path"),
            _ => assert!(matches!(fs::symlink_metadata(&tree).unwrap_err().kind(), std::io::ErrorKind::NotFound), "{what}: nothing is at the tree path"),
        }
    }
}

// ---------------------------------------------------------------- p2c-reap-b2c: a tree git will not move

/// The `reap_tree_git_refuses_exit_3` fixture: the listed `tmp` holding `scratch.txt`, the lane claimed and released.
/// The move order is `tmp` (i-1) then the work tree (i-2): equal depth, byte order.
fn git_refuses_fixture() -> Fix {
    let f = Fix::new(false);
    fs::write(f.tmp().join("scratch.txt"), b"scratch bytes").unwrap();
    f.claim(T1);
    f.release(T1);
    f
}

/// What a refused run of `reap_tree_git_refuses_exit_3` leaves: exit 3, one line naming the `worktree` and no folder;
/// `tmp` on the shelf with its event and its remove line; the tree's intent line with no item; the worktree entry
/// listed alone.
fn git_refused(f: &Fix, what: &str) -> Output {
    let o = f.reap();
    let text = refused(&o, 3, what);
    assert!(text.contains("worktree"), "{what}: the refusal names the worktree: {text}");
    no_folder(&f.d, &o);
    let batches = f.batches(T1);
    assert_eq!(batches.len(), 1, "{what}: one batch");
    let batch = &batches[0];
    assert_eq!(names(batch), vec!["i-1/scratch.txt".to_string(), "journal.jsonl".to_string()], "{what}: `tmp` alone is on the shelf, the tree's item is not");
    assert_eq!(fs::read(batch.join("i-1/scratch.txt")).unwrap(), b"scratch bytes", "{what}: `tmp`, whole");
    let journal = fs::read_to_string(batch.join("journal.jsonl")).unwrap();
    let lines: Vec<&str> = journal.lines().collect();
    assert_eq!(lines.len(), 2, "{what}: two intent lines: {journal}");
    assert!(lines[1].contains(&format!("\"item\":\"i-2\",\"src_hex\":\"{}\"", hex(b"t1/tree"))), "{what}: the second line names the tree's source: {journal}");
    assert_eq!(fields(&f.quarantined(), "from"), vec!["t1/tmp".to_string()], "{what}: one event, for `tmp`");
    assert_eq!(f.list(T1), vec![format!("worktree\tworktree\t{}", f.tree().display())], "{what}: the worktree entry is listed alone");
    o
}

/// ac02 (p2c-reap-b2c): a tree git will not move stops reap with the tree in place, and a re-run after a hand fix
/// finishes it. One fixture per row: (a) a locked tree; (b) a half-made tree, a plain folder with no `.git`; (c) a main
/// work tree at the tree path.
#[test]
fn reap_tree_git_refuses_exit_3() {
    // (a) a locked tree: git refuses the move; unlocked, a re-run moves the tree in a fresh batch
    {
        let f = git_refuses_fixture();
        let tree = f.tree();
        git(&f.repo, &["worktree", "lock", &s(&tree)]);
        let locked = f.worktrees();
        assert!(locked.ends_with("locked"), "git names the tree locked: {locked}");
        let tree_ahead = f.snapshot(&[&tree]);
        git_refused(&f, "row (a)");
        assert_eq!(f.snapshot(&[&tree]), tree_ahead, "row (a): the tree sits at its path with its files");
        assert_eq!(f.worktrees(), locked, "row (a): git worktree list is unchanged, the tree still locked");
        // the hand fix, then the re-run: the intent with no item moves the tree in a fresh batch
        git(&f.repo, &["worktree", "unlock", &s(&tree)]);
        let unlocked = f.worktrees();
        assert!(!unlocked.contains("locked"), "the tree is unlocked: {unlocked}");
        let events_ahead = f.quarantined().len();
        assert_eq!(events_ahead, 1, "row (a): one event ahead of the re-run");
        rerun_line(&f, "row (a), the re-run", "reap=done ticket=t1 moved=1 crossed=0 left=0");
        let run_1 = f.batches(T1)[0].clone();
        let batches = f.batches(T1);
        assert_eq!(batches.len(), 2, "row (a): two batches");
        let fresh = batches.iter().find(|b| **b != run_1).expect("the batch that is not run 1's");
        let events = f.quarantined();
        assert_eq!(events.len(), 2, "row (a): two events in all: {events:?}");
        let mut froms = fields(&events, "from");
        froms.sort();
        assert_eq!(froms, vec!["t1/tmp".to_string(), "t1/tree".to_string()], "{events:?}");
        assert!(events.iter().all(|l| field(l, "reason") == "orphan"), "{events:?}");
        let tree_to = field(events.iter().find(|l| field(l, "from") == "t1/tree").unwrap(), "to");
        let item = f.q.join(&tree_to);
        assert_eq!(item, fresh.join("i-1"), "row (a): the tree's event names item i-1 of the fresh batch: {tree_to}");
        assert_eq!(names(&item), vec![".git".to_string(), "f.txt".to_string()], "row (a): the tree, with its git record, is on the shelf");
        assert!(f.list(T1).is_empty(), "row (a): no entry is listed: {:?}", f.list(T1));
        assert!(!tree.exists(), "row (a): the tree path left the root");
        assert_eq!(
            f.worktrees(),
            unlocked.replace(&tree.display().to_string(), &item.display().to_string()),
            "row (a): git names the shelved tree in place of the listed path"
        );
    }
    // (b) a half-made tree: a plain folder with no `.git` at the tree path, holding one file
    {
        let f = git_refuses_fixture();
        let tree = f.tree();
        git(&f.repo, &["worktree", "remove", &s(&tree)]);
        fs::create_dir_all(&tree).unwrap();
        fs::write(tree.join("half.txt"), b"half-made bytes").unwrap();
        let ahead = f.snapshot(&[&tree]);
        git_refused(&f, "row (b)");
        assert_eq!(f.snapshot(&[&tree]), ahead, "row (b): the folder and its file are unchanged");
    }
    // (c) a main work tree at the tree path: a repo with one commit made there
    {
        let f = git_refuses_fixture();
        let tree = f.tree();
        git(&f.repo, &["worktree", "remove", &s(&tree)]);
        fs::create_dir_all(&tree).unwrap();
        git(&tree, &["init", "-q"]);
        for (k, v) in [("maintenance.auto", "false"), ("gc.auto", "0"), ("gc.autoDetach", "false")] {
            git(&tree, &["config", k, v]);
        }
        fs::write(tree.join("main.txt"), b"main bytes").unwrap();
        git(&tree, &["add", "main.txt"]);
        git(&tree, &["commit", "-q", "-m", "one"]);
        let head = git(&tree, &["rev-parse", "HEAD"]);
        let ahead = f.snapshot(&[&tree]);
        git_refused(&f, "row (c)");
        assert_eq!(git(&tree, &["rev-parse", "HEAD"]), head, "row (c): the repo's HEAD is unchanged");
        assert_eq!(f.snapshot(&[&tree]), ahead, "row (c): the repo's files are unchanged");
    }
}

/// ac02 (p2c-reap-b2c): the placement fence of the worktree entries. A second worktree entry is hand-appended to the
/// manifest with a text the reader takes (a text equal to the listed path is refused by the reader as corrupt: exit 1
/// at the state step): (1) a path with a `..` segment; (2) the listed tree's path with a trailing `/`, which reads as
/// the same `Path` as the listed tree's entry. The fence refuses both with exit 2: a worktree entry skips its own
/// entry by its place in the entry list, not by its path.
#[test]
fn reap_tree_entry_fence() {
    for (what, id, same) in [("row (1), a `..` segment", "tree2", false), ("row (2), the listed path with a trailing slash", "tree-dup", true)] {
        let f = Fix::new(false);
        f.claim(T1);
        f.release(T1);
        let path = if same { format!("{}/", f.tree().display()) } else { format!("{}/../t1/tree2", f.root().display()) };
        append_line(&f.md, T1, &format!(r#"{{"v":1,"op":"add","ticket":"t1","id":"{id}","class":"worktree","path":"{path}","ts_ms":1731000000123}}"#));
        let root = f.root();
        let dirs = [root.as_path(), f.q.as_path()];
        let ahead = f.snapshot(&dirs);
        let worktrees = f.worktrees();
        let o = f.reap();
        let text = refused(&o, 2, what);
        assert!(
            text.contains(if same { "equals or holds a listed worktree entry" } else { "component" }),
            "{what}: the refusal names the fence: {text}"
        );
        no_folder(&f.d, &o);
        assert!(f.no_batch(), "{what}: no batch was made");
        assert_eq!(f.snapshot(&dirs), ahead, "{what}: the ticket root and the quarantine dir hold what they held");
        assert_eq!(f.worktrees(), worktrees, "{what}: git worktree list is unchanged");
        assert!(f.tree().is_dir() && f.tree().join("f.txt").is_file() && f.tmp().is_dir(), "{what}: the tree and `tmp` are in place");
        assert_eq!(f.list(T1).len(), 3, "{what}: the three entries are still listed: {:?}", f.list(T1));
        assert!(f.quarantined().is_empty(), "{what}: no `quarantined` event");
    }
}
