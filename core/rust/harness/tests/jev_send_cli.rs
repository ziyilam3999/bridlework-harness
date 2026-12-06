//! Ticket a45-jev-send-own: `providers/jev/send.sh`, the send program of the Jev arm of `harness friction
//! suggest`, run as a child against a fake loopback endpoint (std only; a test starts its own server). The key
//! files, privacy lists and answers are made by the tests; the privacy scan runs with the built engine binary.
#![cfg(unix)]
mod friction_common;
use friction_common::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

const SEND: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../providers/jev/send.sh");
/// The outside tools the program looks up on PATH; its head comment names the same list.
const TOOLS: [&str; 5] = ["curl", "jq", "date", "od", "wc"];
/// A key made for these tests: lower case letters, hyphens and digits.
const KEY: &str = "synthetic-jev-key-0001";
const KEY_NAME: &str = "OPENROUTER_API_KEY";
/// A line put into some bad key files: the tests check that this whole string is not in the stderr line.
const SENTINEL: &str = "zzkeyfilezz-sentinel";
/// The second entry of the test list: a body that holds it is refused.
const PHRASE: &str = "zzphrasezz plover";
const CLEAN: &str = r#"{"model":"typesafe/jev-1.13","state":{"query":"a plain harmless sentence"},"questions":{"group":{"type":"choice","instructions":"is this fine","criteria":{"A":"one","B":"two"}}}}"#;
const FLAGS: [&str; 9] = ["--payload", "--surface", "--spend-ledger", "--out", "--endpoint", "--privacy-harness", "--privacy-list", "--cap-usd", "--cap-calls"];
static SEQ: AtomicUsize = AtomicUsize::new(1);

// ---------------------------------------------------------------- the scratch and the shims

/// The scratch of one test: the files of a run and a shim folder (`S::path` puts it first on PATH).
struct S {
    t: Tmp,
    bin: PathBuf,
    rec: PathBuf,
    key: PathBuf,
    ledger: PathBuf,
    out: PathBuf,
    payload: PathBuf,
    list: PathBuf,
}

struct Run {
    code: i32,
    stderr: String,
    secs: Duration,
}

fn executable(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// The PATH of the test process, read through a shell so that no test line reads an environment variable.
fn real_path() -> &'static str {
    static P: OnceLock<String> = OnceLock::new();
    P.get_or_init(|| {
        let o = Command::new("/bin/sh").args(["-c", "printf '%s' \"$PATH\""]).output().unwrap();
        out(&o).trim().to_string()
    })
}

/// Where a tool really is, outside the shim folder.
fn real_tool(tool: &str) -> &'static Path {
    static REAL: OnceLock<HashMap<String, PathBuf>> = OnceLock::new();
    let real = REAL.get_or_init(|| {
        let mut real = HashMap::new();
        for tool in TOOLS {
            let o = Command::new("/bin/sh").args(["-c", "command -v \"$1\"", "sh", tool]).output().unwrap();
            let at = out(&o).trim().to_string();
            assert!(o.status.success() && !at.is_empty(), "{tool} is not on PATH; the tests need {}", TOOLS.join(", "));
            real.insert(tool.to_string(), PathBuf::from(at));
        }
        real
    });
    real.get(tool).expect("a tool of the list")
}

fn scratch() -> S {
    let t = Tmp::new();
    let bin = t.0.join("bin");
    let rec = t.0.join("argv");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&rec).unwrap();
    // One shim per outside tool: an argument that starts with http: or https: and is not a loopback url is written
    // to `escaped` and the shim ends with 99 (`run` then fails the test); else the shim writes down its argv and
    // runs the real tool.
    for tool in TOOLS {
        let shim = format!(
            "#!/bin/sh\nfor a in \"$@\"; do\n case \"$a\" in\n  http://127.0.0.1:*|http://localhost:*) ;;\n  http:*|https:*) printf '%s\\n' \"$a\" >> '{}'; exit 99 ;;\n esac\ndone\nprintf '%s\\0' \"$@\" >> '{}'\nexec '{}' \"$@\"\n",
            rec.join("escaped").display(),
            rec.join(tool).display(),
            real_tool(tool).display()
        );
        executable(&bin.join(tool), &shim);
    }
    let key = t.file("key", format!("{KEY_NAME}={KEY}\n"));
    fs::create_dir_all(t.0.join("ledger")).unwrap();
    fs::create_dir_all(t.0.join("out")).unwrap();
    let list = t.file("list.txt", format!("{DENY}\n{PHRASE}\n"));
    let payload = t.file("payload.json", CLEAN);
    let ledger = t.0.join("ledger").join("spend.jsonl");
    let out = t.0.join("out").join("answer.json");
    S { t, bin, rec, key, ledger, out, payload, list }
}

impl S {
    fn path(&self) -> String {
        format!("{}:{}", self.bin.display(), real_path())
    }
}

/// The engine's four flags, then the endpoint and the two privacy flags (the cap flags are left out).
fn standard(s: &S, url: &str) -> Vec<String> {
    let v = [
        "--payload",
        p(&s.payload),
        "--surface",
        "prose",
        "--spend-ledger",
        p(&s.ledger),
        "--out",
        p(&s.out),
        "--endpoint",
        url,
        "--privacy-harness",
        BIN,
        "--privacy-list",
        p(&s.list),
    ];
    v.iter().map(|a| a.to_string()).collect()
}

/// The arguments with the flag and its value left out.
fn without(args: &[String], flag: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut skip = false;
    for a in args {
        if skip {
            skip = false;
            continue;
        }
        if a == flag {
            skip = true;
            continue;
        }
        out.push(a.clone());
    }
    out
}

/// The arguments with more (flag, value) pairs at their end.
fn plus(args: &[String], more: &[(&str, &str)]) -> Vec<String> {
    let mut out = args.to_vec();
    for (f, v) in more {
        out.push(f.to_string());
        out.push(v.to_string());
    }
    out
}

/// The arguments with the value of the first occurrence of a flag replaced.
fn with_value(args: &[String], flag: &str, value: &str) -> Vec<String> {
    let mut out = args.to_vec();
    let i = out.iter().position(|a| a == flag).expect("the flag is in the arguments");
    out[i + 1] = value.to_string();
    out
}

thread_local! {
    /// The shell that runs the program in this test's thread: `/bin/sh` unless the dash test set another.
    static INTERP: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    /// The folder the program starts in, in this test's thread: the folder of the test process unless a test set one.
    static CWD: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    /// The program a run of this test's thread starts: send.sh unless a test set a copy of it or the bare name of one.
    static PROGRAM: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

fn interp() -> PathBuf {
    INTERP.with(|i| i.borrow().clone()).unwrap_or_else(|| PathBuf::from("/bin/sh"))
}

/// Where the shell `name` is, found through `/bin/sh`; none when it is not found there.
fn shell_path(name: &str) -> Option<PathBuf> {
    let o = Command::new("/bin/sh").args(["-c", "command -v \"$1\"", "sh", name]).output().unwrap();
    let at = out(&o).trim().to_string();
    (o.status.success() && at.starts_with('/')).then(|| PathBuf::from(at))
}

/// Where dash is, found through `/bin/sh`; none when it is not found there.
fn dash_path() -> Option<PathBuf> {
    static D: OnceLock<Option<PathBuf>> = OnceLock::new();
    D.get_or_init(|| shell_path("dash")).clone()
}

/// One start of the program as the file given to the shell of the thread, in a cleared environment: PATH (the shim
/// folder first), LANG, LC_ALL, TMPDIR, OPENROUTER_KEY_FILE when a key is given (no HOME), then the `env` pairs. A
/// run that does not end within 40 s is killed and fails the test; so does a run after which `escaped` exists.
fn run(s: &S, args: &[String], env: &[(&str, &str)], key: Option<&Path>) -> Run {
    let err_file = s.t.0.join(format!("stderr-{}.txt", SEQ.fetch_add(1, Ordering::SeqCst)));
    let mut c = Command::new(interp());
    c.arg(PROGRAM.with(|p| p.borrow().clone()).unwrap_or_else(|| PathBuf::from(SEND)))
        .args(args)
        .env_clear()
        .env("PATH", s.path())
        .env("LANG", "C")
        .env("LC_ALL", "C")
        .env("TMPDIR", p(&s.t.0))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(fs::File::create(&err_file).unwrap()));
    if let Some(k) = key {
        c.env("OPENROUTER_KEY_FILE", k);
    }
    if let Some(dir) = CWD.with(|d| d.borrow().clone()) {
        c.current_dir(dir);
    }
    for (name, value) in env {
        c.env(name, value);
    }
    let started = Instant::now();
    let mut child = c.spawn().unwrap();
    let status = loop {
        if let Some(st) = child.try_wait().unwrap() {
            break st;
        }
        if started.elapsed() > Duration::from_secs(40) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the program did not end within 40 s: {args:?}");
        }
        thread::sleep(Duration::from_millis(20));
    };
    let r = Run { code: status.code().unwrap_or(-1), stderr: fs::read_to_string(&err_file).unwrap(), secs: started.elapsed() };
    assert!(!s.rec.join("escaped").exists(), "a tool was started with a url outside the loopback: {args:?}");
    r
}

fn ledger_bytes(s: &S) -> Vec<u8> {
    fs::read(&s.ledger).unwrap_or_default()
}

/// The bytes of the ledger file, or None when the file does not exist.
fn ledger_state(s: &S) -> Option<Vec<u8>> {
    fs::read(&s.ledger).ok()
}

/// Makes `s.ledger` an empty file: the program makes a missing ledger at its probe, so a refusal after that step
/// starts from a file that exists.
fn empty_ledger(s: &S) {
    fs::write(&s.ledger, "").unwrap();
}

fn ledger_lines(s: &S) -> Vec<String> {
    String::from_utf8(ledger_bytes(s)).unwrap().lines().map(|l| l.to_string()).collect()
}

/// The arguments the shims wrote down in this scratch: the tools in the order of `TOOLS`, the calls of a tool in
/// their order, the argument lists of the calls not set apart. A call with a url outside the loopback goes to
/// `escaped` and is not written here.
fn recorded_argv(s: &S) -> Vec<String> {
    let mut all = Vec::new();
    for tool in TOOLS {
        let Ok(bytes) = fs::read(s.rec.join(tool)) else { continue };
        for part in bytes.split(|b| *b == 0) {
            if !part.is_empty() {
                all.push(String::from_utf8_lossy(part).to_string());
            }
        }
    }
    all
}

/// One run that must refuse before any request: the exit code, one stderr line that starts with the program's
/// name, no new connection at the server and no change in `s.ledger` (its bytes, and whether the file exists). It
/// returns the stderr line.
fn assert_refusal(s: &S, srv: &Server, name: &str, args: &[String], env: &[(&str, &str)], key: Option<&Path>, code: i32) -> String {
    let before = ledger_state(s);
    let (seen, taken) = (srv.requests().len(), srv.connections());
    let r = run(s, args, env, key);
    assert_eq!(r.code, code, "{name}: {args:?}: {}", r.stderr);
    let lines: Vec<&str> = r.stderr.lines().collect();
    assert_eq!(lines.len(), 1, "{name}: {args:?}: {}", r.stderr);
    assert!(lines[0].starts_with("send.sh: "), "{name}: {args:?}: {}", r.stderr);
    assert_eq!(srv.requests().len(), seen, "{name}: a request was made");
    assert_eq!(srv.connections(), taken, "{name}: a connection was made");
    assert_eq!(ledger_state(s), before, "{name}: the ledger changed");
    lines[0].to_string()
}

/// A ledger row with the five keys of a booked row, and an id of 16 hex signs.
fn old_row(n: usize, cost: &str) -> String {
    format!("{{\"ts\":\"2026-11-01T00:00:00Z\",\"http\":200,\"cost\":{cost},\"latency_ms\":1,\"id\":\"a{n:015x}\"}}")
}

fn write_rows(s: &S, costs: &[&str]) {
    let body: String = costs.iter().enumerate().map(|(i, c)| format!("{}\n", old_row(i, c))).collect();
    fs::write(&s.ledger, body).unwrap();
}

fn utc_stamp(s: &str) -> bool {
    let b = s.as_bytes();
    let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
    s.len() == 20
        && digits(0..4)
        && b[4] == b'-'
        && digits(5..7)
        && b[7] == b'-'
        && digits(8..10)
        && b[10] == b'T'
        && digits(11..13)
        && b[13] == b':'
        && digits(14..16)
        && b[16] == b':'
        && digits(17..19)
        && b[19] == b'Z'
}

/// The shape of a ledger row: one JSON object with the five keys ts, http, cost, latency_ms and id in this order.
fn assert_row(line: &str, http: u16, cost: &str) {
    assert!(line.starts_with('{') && line.ends_with('}'), "{line}");
    let parts: Vec<&str> = line[1..line.len() - 1].split(',').collect();
    assert_eq!(parts.len(), 5, "{line}");
    // parts[0] is `"ts":"` + the 20 signs of a UTC stamp + `"` (the outer braces are cut off).
    assert_eq!(parts[0].len(), 27, "{line}");
    assert!(parts[0].starts_with("\"ts\":\""), "{line}");
    assert!(utc_stamp(&parts[0][6..26]), "{line}");
    assert_eq!(parts[1], format!("\"http\":{http}"), "{line}");
    assert_eq!(parts[2], format!("\"cost\":{cost}"), "{line}");
    assert!(parts[3].strip_prefix("\"latency_ms\":").is_some_and(|n| n.parse::<u64>().is_ok()), "{line}");
    let id = parts[4].strip_prefix("\"id\":\"").and_then(|r| r.strip_suffix('"')).unwrap_or_default();
    assert!(id.len() == 16 && id.bytes().all(|c| c.is_ascii_hexdigit()), "{line}");
}

fn answer_200() -> String {
    r#"{"answers":{"group":{"type":"choice","choice":"A","probabilities":{"A":0.7,"B":0.2,"C":0.1}}},"usage":{"cost":0.0002}}"#.to_string()
}

// ---------------------------------------------------------------- the fake endpoint

#[derive(Clone)]
struct Reply {
    status: u16,
    body: String,
    wait_secs: u64,
}

#[derive(Clone, Debug)]
struct Req {
    line: String,
    headers: Vec<String>,
    body: Vec<u8>,
}

impl Req {
    fn header(&self, name: &str) -> Option<String> {
        let low = format!("{}: ", name.to_ascii_lowercase());
        self.headers.iter().find(|h| h.to_ascii_lowercase().starts_with(&low)).map(|h| h[low.len()..].to_string())
    }
}

/// A loopback HTTP server: it counts the connections it takes; for a connection it reads one request, writes down
/// the request line, the headers and the body (when they arrive), then answers with the set reply.
struct Server {
    url: String,
    log: Arc<Mutex<Vec<Req>>>,
    reply: Arc<Mutex<Reply>>,
    accepts: Arc<AtomicUsize>,
}

fn answer(mut c: TcpStream, reply: Arc<Mutex<Reply>>, log: Arc<Mutex<Vec<Req>>>) {
    let _ = c.set_read_timeout(Some(Duration::from_secs(20)));
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 65536];
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        let n = match c.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > 1 << 20 {
            return;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut lines = head.split("\r\n");
    let line = lines.next().unwrap_or_default().to_string();
    let headers: Vec<String> = lines.filter(|l| !l.is_empty()).map(|l| l.to_string()).collect();
    let value_of = |name: &str| -> Option<&str> {
        let low = format!("{}: ", name.to_ascii_lowercase());
        headers.iter().find(|h| h.to_ascii_lowercase().starts_with(&low)).map(|h| h[low.len()..].trim())
    };
    let len: usize = value_of("Content-Length").and_then(|v| v.parse().ok()).unwrap_or(0);
    // A client that sent an Expect header gets this line before it sends its body.
    if value_of("Expect").is_some() && c.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").is_err() {
        return;
    }
    let mut body = buf[head_end..].to_vec();
    while body.len() < len {
        let n = match c.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(len);
    log.lock().unwrap().push(Req { line, headers, body });
    let reply = reply.lock().unwrap().clone();
    thread::sleep(Duration::from_secs(reply.wait_secs));
    let head = format!("HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", reply.status, reply.body.len());
    let _ = c.write_all(head.as_bytes());
    let _ = c.write_all(reply.body.as_bytes());
    let _ = c.shutdown(Shutdown::Write);
}

impl Server {
    fn start(status: u16, body: &str) -> Server {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let log = Arc::new(Mutex::new(Vec::new()));
        let reply = Arc::new(Mutex::new(Reply { status, body: body.to_string(), wait_secs: 0 }));
        let accepts = Arc::new(AtomicUsize::new(0));
        let (log2, reply2, accepts2) = (Arc::clone(&log), Arc::clone(&reply), Arc::clone(&accepts));
        thread::spawn(move || {
            for c in listener.incoming().flatten() {
                accepts2.fetch_add(1, Ordering::SeqCst);
                let (log3, reply3) = (Arc::clone(&log2), Arc::clone(&reply2));
                thread::spawn(move || answer(c, reply3, log3));
            }
        });
        Server { url: format!("http://127.0.0.1:{port}/decisions"), log, reply, accepts }
    }

    fn set(&self, status: u16, body: &str, wait_secs: u64) {
        *self.reply.lock().unwrap() = Reply { status, body: body.to_string(), wait_secs };
    }

    fn requests(&self) -> Vec<Req> {
        self.log.lock().unwrap().clone()
    }

    /// The connections the server took since its start.
    fn connections(&self) -> usize {
        self.accepts.load(Ordering::SeqCst)
    }
}

/// A loopback port where a connection is refused. The ports below 10 are outside the ranges the system picks
/// from for a bind to port 0 and for client sockets. The first of them that refuses a connection when tried here
/// is used; the test panics with its own text when none does.
fn refused_url() -> String {
    for port in 1u16..10 {
        if let Err(e) = TcpStream::connect(("127.0.0.1", port)) {
            if e.kind() == std::io::ErrorKind::ConnectionRefused {
                return format!("http://127.0.0.1:{port}/decisions");
            }
        }
    }
    panic!("no loopback port below 10 refuses a connection on this machine");
}

/// A file of mode 0755 with the given text.
fn program_file(s: &S, name: &str, text: &str) -> PathBuf {
    let f = s.t.0.join(name);
    executable(&f, text);
    f
}

// ---------------------------------------------------------------- 1. the answer

#[test]
fn an_200_answer_is_written_and_booked_and_the_key_is_on_no_command_line() {
    // Shapes of the key file: a bare line, with `export`, with a double or a single quote, after a comment line with
    // CR LF line ends, with blanks before `export` and after the value, after a line of another name, and after an
    // earlier key line (the last one is used).
    let shapes = [
        format!("{KEY_NAME}={KEY}\n"),
        format!("export {KEY_NAME}={KEY}\n"),
        format!("export {KEY_NAME}=\"{KEY}\"\n"),
        format!("{KEY_NAME}='{KEY}'\n"),
        format!("# a comment\r\nexport {KEY_NAME}=\"{KEY}\"\r\n"),
        format!("  export {KEY_NAME}={KEY}  \n"),
        format!("OTHER_NAME=other\n{KEY_NAME}={KEY}\n"),
        format!("{KEY_NAME}=an-earlier-value\n{KEY_NAME}={KEY}\n"),
    ];
    for shape in &shapes {
        let s = scratch();
        fs::write(&s.key, shape).unwrap();
        let srv = Server::start(200, &answer_200());
        let r = run(&s, &standard(&s, &srv.url), &[], Some(&s.key));
        assert_eq!(r.code, 0, "{shape:?}: {}", r.stderr);
        assert_eq!(r.stderr, "", "{shape:?}");
        assert_eq!(fs::read(&s.out).unwrap(), answer_200().as_bytes(), "{shape:?}: the answer file");
        let reqs = srv.requests();
        assert_eq!(reqs.len(), 1, "{shape:?}");
        assert_eq!(srv.connections(), 1, "{shape:?}: the server took one connection");
        assert!(reqs[0].line.starts_with("POST /decisions HTTP/1."), "{shape:?}: {}", reqs[0].line);
        assert_eq!(reqs[0].body, fs::read(&s.payload).unwrap(), "{shape:?}: the body is the payload");
        assert_eq!(reqs[0].header("Authorization").as_deref(), Some(format!("Bearer {KEY}").as_str()), "{shape:?}");
        assert_eq!(reqs[0].header("Content-Type").as_deref(), Some("application/json"), "{shape:?}");
        let lines = ledger_lines(&s);
        assert_eq!(lines.len(), 1, "{shape:?}: {lines:?}");
        assert_row(&lines[0], 200, "0.0002");
        let argv = recorded_argv(&s);
        assert!(argv.iter().any(|a| a == &srv.url), "{shape:?}: the request tool ran with the endpoint");
        assert!(argv.iter().all(|a| !a.contains(KEY)), "{shape:?}: the key is on a command line");
        assert!(!lines[0].contains(KEY), "{shape:?}: the key is in the ledger row");
    }
}

#[test]
fn an_old_ledger_row_still_counts_and_the_second_run_lands() {
    let s = scratch();
    let old = "{\"ts\":\"2026-11-30T23:59:59Z\",\"http\":200,\"cost\":0.0001,\"latency_ms\":9,\"id\":\"0123456789abcdef\"}\n";
    fs::write(&s.ledger, old).unwrap();
    let srv = Server::start(200, &answer_200());
    // The other loopback form of the endpoint.
    let url = srv.url.replace("127.0.0.1", "localhost");
    let r = run(&s, &standard(&s, &url), &[], Some(&s.key));
    assert_eq!(r.code, 0, "{}", r.stderr);
    let body = String::from_utf8(ledger_bytes(&s)).unwrap();
    assert!(body.starts_with(old), "{body}");
    let lines = ledger_lines(&s);
    assert_eq!(lines.len(), 2, "{body}");
    assert_row(&lines[1], 200, "0.0002");
    assert_eq!(srv.requests().len(), 1);
    assert_eq!(srv.connections(), 1);
}

#[test]
fn a_payload_of_exactly_200000_bytes_is_sent() {
    let s = scratch();
    let padded = format!("{CLEAN}{}", " ".repeat(200000 - CLEAN.len()));
    fs::write(&s.payload, &padded).unwrap();
    let srv = Server::start(200, &answer_200());
    let r = run(&s, &standard(&s, &srv.url), &[], Some(&s.key));
    assert_eq!(r.code, 0, "{}", r.stderr);
    let reqs = srv.requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].body, padded.as_bytes());
}

// ---------------------------------------------------------------- 2. non-200 answers

#[test]
fn a_non_200_answer_exits_10_prints_the_code_last_and_books_its_row() {
    for status in [402u16, 500] {
        let s = scratch();
        let srv = Server::start(status, "{\"error\":\"no credits\"}");
        let r = run(&s, &standard(&s, &srv.url), &[], Some(&s.key));
        assert_eq!(r.code, 10, "{status}: {}", r.stderr);
        assert!(!r.stderr.contains(KEY), "{status}: the key is on stderr");
        assert_eq!(r.stderr.lines().last(), Some(format!("send.sh: HTTP {status}").as_str()), "{status}: {}", r.stderr);
        let lines = ledger_lines(&s);
        assert_eq!(lines.len(), 1, "{status}");
        assert_row(&lines[0], status, "0.0014");
        assert_eq!(srv.requests().len(), 1, "{status}");
    }
}

// ---------------------------------------------------------------- 3. late and refused

#[test]
fn a_late_answer_ends_as_transport_within_12s_with_a_worst_case_row() {
    let s = scratch();
    let srv = Server::start(200, &answer_200());
    srv.set(200, &answer_200(), 15);
    // The plain PATH, with no shim, so that no shim start is part of the run; the 12 s are counted from the spawn of
    // the program.
    let r = run(&s, &standard(&s, &srv.url), &[("PATH", real_path())], Some(&s.key));
    assert!(r.secs <= Duration::from_secs(12), "the program ended after {:?}", r.secs);
    assert_eq!(r.code, 9, "{}", r.stderr);
    assert!(!r.stderr.contains(KEY), "the key is on stderr");
    let lines = ledger_lines(&s);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_row(&lines[0], 0, "0.0014");
    assert_eq!(srv.requests().len(), 1);
    assert_eq!(srv.connections(), 1);
}

#[test]
fn a_refused_connection_is_transport_and_leaves_the_ledger_unchanged() {
    let s = scratch();
    write_rows(&s, &["0.0001"]);
    let before = ledger_bytes(&s);
    let srv = Server::start(200, &answer_200());
    let r = run(&s, &standard(&s, &refused_url()), &[], Some(&s.key));
    assert_eq!(r.code, 9, "{}", r.stderr);
    assert_eq!(ledger_bytes(&s), before);
    assert_eq!(srv.requests().len(), 0);
}

#[test]
fn the_request_limit_counts_from_the_program_start() {
    // The shim of `date` tells a clock of its own: `date +%s` says 1000 the first time and 1000 + gap later, so
    // the test needs no slow machine. The limit is 10 s less the gap, from 2 s up to 10 s.
    for (gap, limit) in [(0i64, "10"), (4, "6"), (7, "3"), (30, "2"), (-5, "10")] {
        let s = scratch();
        let first = s.t.0.join("date-first");
        let shim = format!(
            "#!/bin/sh\nif [ \"$1\" = '+%s' ]; then\n if [ -e '{f}' ]; then echo {later}; else printf '' > '{f}'; echo 1000; fi\n exit 0\nfi\nexec '{real}' \"$@\"\n",
            f = first.display(),
            later = 1000 + gap,
            real = real_tool("date").display()
        );
        executable(&s.bin.join("date"), &shim);
        let srv = Server::start(200, &answer_200());
        let r = run(&s, &standard(&s, &srv.url), &[], Some(&s.key));
        assert_eq!(r.code, 0, "gap {gap}: {}", r.stderr);
        let argv = recorded_argv(&s);
        let at = argv.iter().position(|a| a == "-m").expect("the request tool got a time limit");
        assert_eq!(argv[at + 1], limit, "gap {gap}: {argv:?}");
    }
}

#[test]
fn the_request_reads_no_curlrc_and_uses_no_proxy_of_the_environment() {
    // A curlrc in HOME and CURL_HOME that adds a header, and proxy variables that name a second server: the
    // request still goes to the endpoint, without that header, and the second server takes no connection.
    let s = scratch();
    let home = s.t.0.join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(home.join(".curlrc"), "header = \"X-From-Curlrc: yes\"\n").unwrap();
    let srv = Server::start(200, &answer_200());
    let proxy = Server::start(200, &answer_200());
    let env = [("HOME", p(&home)), ("CURL_HOME", p(&home)), ("http_proxy", proxy.url.as_str()), ("all_proxy", proxy.url.as_str())];
    let r = run(&s, &standard(&s, &srv.url), &env, Some(&s.key));
    assert_eq!(r.code, 0, "{}", r.stderr);
    let reqs = srv.requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].header("X-From-Curlrc"), None, "{:?}", reqs[0].headers);
    assert_eq!(proxy.connections(), 0, "the proxy took a connection");
}

#[test]
fn a_curl_that_ends_0_without_a_http_code_is_booked_as_transport() {
    for printed in ["000 0.001", "garbage", "600 0.001", "999 0.001", "099 0.001"] {
        let s = scratch();
        executable(&s.bin.join("curl"), &format!("#!/bin/sh\ncat >/dev/null\nprintf '%s' '{printed}'\nexit 0\n"));
        let r = run(&s, &standard(&s, "http://127.0.0.1:9/decisions"), &[], Some(&s.key));
        assert_eq!(r.code, 9, "{printed}: {}", r.stderr);
        assert_eq!(r.stderr, "send.sh: curl gave no HTTP code\n", "{printed}");
        let lines = ledger_lines(&s);
        assert_eq!(lines.len(), 1, "{printed}: {lines:?}");
        assert_row(&lines[0], 0, "0.0014");
    }
}

#[test]
fn the_booked_cost_is_the_cost_of_a_one_value_answer_else_the_worst_case() {
    // (answer body, cost booked). A number of 0 or more is booked as its value in whole 1e-12 USD, rounded up from
    // the digits jq prints for it: an exponent form too, a positive cost below one unit as one unit (1e-400 with its
    // digits; 1e-99999999999, which jq 1.7.1 prints as 0 with a negative exponent), 9007.19 as 9007.19 and not as a
    // float product, and a zero with a minus sign as 0. A cost below 0 that jq prints with a digit, two values in
    // one body, a string, a list, text that is not JSON and an empty body book the worst case. The ledger keeps one
    // line per call; the next call is refused by the cap when the booked cost is over 0.10 and runs when it is not.
    let cases: [(&str, &str); 29] = [
        ("{\"usage\":{\"cost\":1e+2}}", "100"),
        ("{\"usage\":{\"cost\":0.1e1}}", "1"),
        ("{\"usage\":{\"cost\":0.0000001}}", "0.0000001"),
        ("{\"usage\":{\"cost\":1E-7}}", "0.0000001"),
        ("{\"usage\":{\"cost\":2e-3}}", "0.002"),
        ("{\"usage\":{\"cost\":1e-13}}", "0.000000000001"),
        ("{\"usage\":{\"cost\":5e-13}}", "0.000000000001"),
        ("{\"usage\":{\"cost\":1e-400}}", "0.000000000001"),
        ("{\"usage\":{\"cost\":1e-99999999999}}", "0.000000000001"),
        ("{\"usage\":{\"cost\":0.0000000000015}}", "0.000000000002"),
        ("{\"usage\":{\"cost\":0.0000000000010}}", "0.000000000001"),
        ("{\"usage\":{\"cost\":100.000000000000001}}", "100.000000000001"),
        ("{\"usage\":{\"cost\":9007.19}}", "9007.19"),
        ("{\"usage\":{\"cost\":9007.199254740991}}", "9007.199254740991"),
        ("{\"usage\":{\"cost\":-0}}", "0"),
        ("{\"usage\":{\"cost\":-0.0}}", "0"),
        ("{\"usage\":{\"cost\":-1e-99999999999}}", "0"),
        ("{\"usage\":{\"cost\":-1e-400}}", "0.0014"),
        ("{\"usage\":{\"cost\":0.001}} {\"usage\":{\"cost\":0.002}}", "0.0014"),
        ("{\"usage\":{\"cost\":0.001}}\n{\"usage\":{\"cost\":0.002}}", "0.0014"),
        ("{\"usage\":{\"cost\":0.05}}", "0.05"),
        ("{\"usage\":{\"cost\":0}}", "0"),
        ("{\"usage\":{\"cost\":\"0.5\"}}", "0.0014"),
        ("{\"usage\":{\"cost\":-0.5}}", "0.0014"),
        ("{\"usage\":{}}", "0.0014"),
        ("[{\"usage\":{\"cost\":0.25}}]", "0.0014"),
        ("{\"usage\":{\"cost\":[0.25]}}", "0.0014"),
        ("not json", "0.0014"),
        ("", "0.0014"),
    ];
    for (body, cost) in cases {
        let s = scratch();
        let srv = Server::start(200, body);
        let a = standard(&s, &srv.url);
        let r = run(&s, &a, &[], Some(&s.key));
        assert_eq!(r.code, 0, "{body:?}: {}", r.stderr);
        let lines = ledger_lines(&s);
        assert_eq!(lines.len(), 1, "{body:?}: {lines:?}");
        assert_row(&lines[0], 200, cost);
        let r = run(&s, &a, &[], Some(&s.key));
        if cost.parse::<f64>().unwrap() > 0.10 {
            assert_eq!(r.code, 8, "{body:?}: the second run: {}", r.stderr);
            assert!(r.stderr.contains("SPEND-CAP reached"), "{body:?}: {}", r.stderr);
            assert_eq!(ledger_lines(&s).len(), 1, "{body:?}");
        } else {
            assert_eq!(r.code, 0, "{body:?}: the second run: {}", r.stderr);
            assert_eq!(ledger_lines(&s).len(), 2, "{body:?}");
        }
    }
}

#[test]
fn a_cost_over_9007_199254740991_usd_is_booked_at_the_most_the_program_holds_and_ends_9() {
    // 9007.199254740991 USD is 2^53-1 units of 1e-12, the most the program holds (a cost of exactly that is booked
    // as it is, in the table above); the third body is one digit past it.
    for body in ["{\"usage\":{\"cost\":1e5}}", "{\"usage\":{\"cost\":9007.2}}", "{\"usage\":{\"cost\":9007.1992547409911}}", "{\"usage\":{\"cost\":1e999}}"] {
        let s = scratch();
        let srv = Server::start(200, body);
        let r = run(&s, &standard(&s, &srv.url), &[], Some(&s.key));
        assert_eq!(r.code, 9, "{body}: {}", r.stderr);
        assert!(r.stderr.contains("over 9007.199254740991 USD"), "{body}: {}", r.stderr);
        let lines = ledger_lines(&s);
        assert_eq!(lines.len(), 1, "{body}: {lines:?}");
        assert_row(&lines[0], 200, "9007.199254740991");
    }
}

#[test]
fn a_booking_that_cannot_be_proved_is_exit_11() {
    // A shim of `jq` that fails the one call that looks for the id of the new row: the row is in the ledger,
    // the proof is not, and the run ends 11.
    let s = scratch();
    let shim = format!("#!/bin/sh\nfor a in \"$@\"; do\n [ \"$a\" = id ] && exit 1\ndone\nexec '{}' \"$@\"\n", real_tool("jq").display());
    executable(&s.bin.join("jq"), &shim);
    let srv = Server::start(200, &answer_200());
    let r = run(&s, &standard(&s, &srv.url), &[], Some(&s.key));
    assert_eq!(r.code, 11, "{}", r.stderr);
    assert!(r.stderr.lines().last().is_some_and(|l| l.starts_with("send.sh: ledger booking failed") && l.contains("did not land")), "{}", r.stderr);
    let lines = ledger_lines(&s);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_row(&lines[0], 200, "0.0002");
}

// ---------------------------------------------------------------- 4. the privacy scan

#[test]
fn a_body_with_a_phrase_of_the_list_is_refused_before_any_connection() {
    let s = scratch();
    empty_ledger(&s);
    let with_phrase = CLEAN.replace("a plain harmless sentence", &format!("a {PHRASE} sentence"));
    fs::write(&s.payload, &with_phrase).unwrap();
    let srv = Server::start(200, &answer_200());
    let a = standard(&s, &srv.url);
    let line = assert_refusal(&s, &srv, "the phrase", &a, &[], Some(&s.key), 7);
    assert!(line.contains("PRIVACY-BLOCK"), "{line}");
    // The same run with a clean body reaches the endpoint.
    fs::write(&s.payload, CLEAN).unwrap();
    let r = run(&s, &a, &[], Some(&s.key));
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(srv.requests().len(), 1);
}

#[test]
fn the_list_flag_is_the_one_list_source_of_the_scan() {
    // The list variable of the environment holds a list without the phrase: the flag still decides.
    let s = scratch();
    empty_ledger(&s);
    let with_phrase = CLEAN.replace("a plain harmless sentence", &format!("a {PHRASE} sentence"));
    fs::write(&s.payload, &with_phrase).unwrap();
    let srv = Server::start(200, &answer_200());
    let a = standard(&s, &srv.url);
    let env = [("HARNESS_PRIVACY_LIST_SECRET", DENY)];
    let line = assert_refusal(&s, &srv, "the list variable", &a, &env, Some(&s.key), 7);
    assert!(line.contains("PRIVACY-BLOCK"), "{line}");
    fs::write(&s.payload, CLEAN).unwrap();
    let r = run(&s, &a, &env, Some(&s.key));
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(srv.requests().len(), 1);
}

#[test]
fn the_old_list_variable_does_not_reach_the_scan() {
    // The engine ends a scan with `list drift` when this variable names a file that differs from its list.
    let s = scratch();
    let other = s.t.file("other-list.txt", "something else entirely\n");
    let srv = Server::start(200, &answer_200());
    let r = run(&s, &standard(&s, &srv.url), &[("HARNESS_PRIVACY_OLD_LIST", p(&other))], Some(&s.key));
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(srv.requests().len(), 1);
}

#[test]
fn a_scan_that_cannot_run_refuses_before_any_connection() {
    let s = scratch();
    empty_ledger(&s);
    let srv = Server::start(200, &answer_200());
    let a = standard(&s, &srv.url);
    let text_file = s.t.file("text.txt", "some text\n");
    let not_a_program = program_file(&s, "not-a-program", "not a program\n");
    let folder = s.t.0.join("a-folder");
    fs::create_dir_all(&folder).unwrap();
    let missing = s.t.0.join("no-such-list.txt");
    let key = Some(s.key.as_path());
    // Each case: the arguments and a text its stderr line must hold; the program bits are checked before the scan runs.
    let cases: Vec<(&str, Vec<String>, &str)> = vec![
        ("no --privacy-list flag", without(&a, "--privacy-list"), "--privacy-list was not given"),
        ("no --privacy-harness flag", without(&a, "--privacy-harness"), "--privacy-harness was not given"),
        ("a missing list file", with_value(&a, "--privacy-list", p(&missing)), "names no readable file"),
        ("a folder as the list file", with_value(&a, "--privacy-list", p(&folder)), "names no readable file"),
        ("a file without the program bits", with_value(&a, "--privacy-harness", p(&text_file)), "names no program"),
        ("a file that is not a program", with_value(&a, "--privacy-harness", p(&not_a_program)), "the engine ended"),
        ("a relative list path", with_value(&a, "--privacy-list", "list.txt"), "--privacy-list must be an absolute path"),
        ("a relative harness path", with_value(&a, "--privacy-harness", "bin/curl"), "--privacy-harness must be an absolute path"),
    ];
    for (name, args, text) in &cases {
        let line = assert_refusal(&s, &srv, name, args, &[], key, 7);
        assert!(line.contains("privacy scan"), "{name}: {line}");
        assert!(line.contains(text), "{name}: {line}");
    }
}

// ---------------------------------------------------------------- 5. the spend cap

#[test]
fn a_ledger_at_the_call_cap_or_the_usd_cap_refuses_with_the_cap_text() {
    let s = scratch();
    let srv = Server::start(200, &answer_200());
    let a = standard(&s, &srv.url);
    write_rows(&s, &vec!["0.0001"; 200]);
    let line = assert_refusal(&s, &srv, "200 rows", &a, &[], Some(&s.key), 8);
    assert!(line.contains("SPEND-CAP reached"), "{line}");
    write_rows(&s, &["0.04", "0.04", "0.03"]);
    let line = assert_refusal(&s, &srv, "0.11 in three rows", &a, &[], Some(&s.key), 8);
    assert!(line.contains("SPEND-CAP reached"), "{line}");
    // Three rows are at a call cap of three.
    write_rows(&s, &["0.0001", "0.0001", "0.0001"]);
    let line = assert_refusal(&s, &srv, "a call cap of three", &plus(&a, &[("--cap-calls", "3")]), &[], Some(&s.key), 8);
    assert!(line.contains("SPEND-CAP reached"), "{line}");
}

#[test]
fn a_ledger_one_call_under_the_cap_and_a_total_equal_to_the_cap_reach_the_server() {
    // 102 rows of 2^-10 and 97 rows of no cost: 199 rows, 0.099609375 in all.
    let s = scratch();
    let srv = Server::start(200, &answer_200());
    let a = standard(&s, &srv.url);
    let mut costs: Vec<&str> = vec!["0.0009765625"; 102];
    costs.extend(vec!["0"; 97]);
    write_rows(&s, &costs);
    let r = run(&s, &a, &[], Some(&s.key));
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(srv.requests().len(), 1);
    assert_eq!(ledger_lines(&s).len(), 200);
    // A total equal to the cap is not over it: 0.4375 in three rows, and 0.1 + 0.2 against 0.3 (a sum of the
    // binary floating numbers of these two is 0.30000000000000004).
    write_rows(&s, &["0.25", "0.125", "0.0625"]);
    let r = run(&s, &plus(&a, &[("--cap-usd", "0.4375")]), &[], Some(&s.key));
    assert_eq!(r.code, 0, "{}", r.stderr);
    write_rows(&s, &["0.1", "0.2"]);
    let r = run(&s, &plus(&a, &[("--cap-usd", "0.3")]), &[], Some(&s.key));
    assert_eq!(r.code, 0, "0.1 + 0.2 against 0.3: {}", r.stderr);
    // The same three rows again (the run above booked one more): a cap of 0.4374, just under their total, refuses.
    write_rows(&s, &["0.25", "0.125", "0.0625"]);
    let line = assert_refusal(&s, &srv, "a total over the cap", &plus(&a, &[("--cap-usd", "0.4374")]), &[], Some(&s.key), 8);
    assert!(line.contains("SPEND-CAP reached"), "{line}");
}

#[test]
fn a_bad_cap_override_is_a_bad_argument() {
    let s = scratch();
    let srv = Server::start(200, &answer_200());
    let a = standard(&s, &srv.url);
    for (flag, value) in [("--cap-usd", "0.51"), ("--cap-usd", "abc"), ("--cap-calls", "0"), ("--cap-usd", ".5"), ("--cap-calls", "1.5"), ("--cap-calls", "-1")] {
        let args = plus(&a, &[(flag, value)]);
        assert_refusal(&s, &srv, &format!("{flag} {value}"), &args, &[], Some(&s.key), 6);
    }
}

#[test]
fn a_ledger_line_that_is_not_one_json_object_refuses_without_the_cap_text() {
    let s = scratch();
    let srv = Server::start(200, &answer_200());
    let a = standard(&s, &srv.url);
    // The last case is a good row, then a blank line: the blank line is the only bad line.
    let blank_after_row = format!("{}\n\n", old_row(0, "0.0001"));
    for bad in ["not json at all\n", "[1,2]\n", "\"a string\"\n", "\n", blank_after_row.as_str()] {
        fs::write(&s.ledger, bad).unwrap();
        let line = assert_refusal(&s, &srv, "a ledger line that is not one JSON object", &a, &[], Some(&s.key), 8);
        assert!(!line.contains("SPEND-CAP reached"), "{bad:?}: {line}");
    }
}

#[test]
fn a_ledger_row_without_a_cost_of_0_or_more_refuses_without_the_cap_text() {
    let s = scratch();
    let srv = Server::start(200, &answer_200());
    let a = standard(&s, &srv.url);
    let good = old_row(0, "0.0001");
    // The rows hold ts, http, latency_ms and id; only the cost differs: a string, null, none (the key is left out),
    // negative, an object, a list, a flag.
    let rows = [
        "{\"ts\":\"x\",\"http\":200,\"cost\":\"0.5\",\"latency_ms\":1,\"id\":\"a\"}",
        "{\"ts\":\"x\",\"http\":200,\"cost\":null,\"latency_ms\":1,\"id\":\"a\"}",
        "{\"ts\":\"x\",\"http\":200,\"latency_ms\":1,\"id\":\"a\"}",
        "{\"ts\":\"x\",\"http\":200,\"cost\":-0.0001,\"latency_ms\":1,\"id\":\"a\"}",
        "{\"ts\":\"x\",\"http\":200,\"cost\":{},\"latency_ms\":1,\"id\":\"a\"}",
        "{\"ts\":\"x\",\"http\":200,\"cost\":[1],\"latency_ms\":1,\"id\":\"a\"}",
        "{\"ts\":\"x\",\"http\":200,\"cost\":true,\"latency_ms\":1,\"id\":\"a\"}",
    ];
    for row in rows {
        // Alone, and after a good row.
        for text in [format!("{row}\n"), format!("{good}\n{row}\n")] {
            fs::write(&s.ledger, &text).unwrap();
            let line = assert_refusal(&s, &srv, "a row without a cost of 0 or more", &a, &[], Some(&s.key), 8);
            assert!(!line.contains("SPEND-CAP reached"), "{text:?}: {line}");
            assert!(line.contains("cost of 0 or more"), "{text:?}: {line}");
        }
    }
    // A cost of exactly 0 counts as a cost.
    write_rows(&s, &["0"]);
    let r = run(&s, &a, &[], Some(&s.key));
    assert_eq!(r.code, 0, "{}", r.stderr);
}

#[test]
fn a_ledger_that_is_not_a_regular_file_refuses_without_the_cap_text() {
    // A link to the null device reads empty for good: no call would ever count.
    let s = scratch();
    let srv = Server::start(200, &answer_200());
    let a = standard(&s, &srv.url);
    let null_link = s.t.0.join("ledger-null");
    symlink("/dev/null", &null_link).unwrap();
    let folder = s.t.0.join("ledger-folder");
    fs::create_dir_all(&folder).unwrap();
    for (name, path) in [("a link to the null device", &null_link), ("a folder", &folder)] {
        let line = assert_refusal(&s, &srv, name, &with_value(&a, "--spend-ledger", p(path)), &[], Some(&s.key), 8);
        assert!(line.contains("not a regular file"), "{name}: {line}");
        assert!(!line.contains("SPEND-CAP reached"), "{name}: {line}");
    }
    // A dangling link is refused and its target is not made.
    let target = s.t.0.join("ledger-target.jsonl");
    let dangling = s.t.0.join("ledger-dangling");
    symlink(&target, &dangling).unwrap();
    let line = assert_refusal(&s, &srv, "a dangling link", &with_value(&a, "--spend-ledger", p(&dangling)), &[], Some(&s.key), 8);
    assert!(line.contains("link to nothing"), "{line}");
    assert!(!target.exists(), "the target of the link was made");
    // A link to a regular file is the file.
    let real = s.t.file("real-ledger.jsonl", format!("{}\n", old_row(0, "0.0001")));
    let link = s.t.0.join("ledger-link");
    symlink(&real, &link).unwrap();
    let r = run(&s, &with_value(&a, "--spend-ledger", p(&link)), &[], Some(&s.key));
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(fs::read_to_string(&real).unwrap().lines().count(), 2);
}

// ---------------------------------------------------------------- 6. the other refusals

#[test]
fn a_bad_argument_exits_6_before_any_connection() {
    let s = scratch();
    let srv = Server::start(200, &answer_200());
    let a = standard(&s, &srv.url);
    let folder = s.t.0.join("a-folder");
    fs::create_dir_all(&folder).unwrap();
    let missing = s.t.0.join("no-such-payload.json");
    let key = Some(s.key.as_path());
    // The at sign is added at run time.
    let userinfo = format!("http://127.0.0.1:80{}example.invalid/", '\u{40}');
    // The --out folder of the scratch, and the same with a slash at its end.
    let out_folder = s.t.0.join("out");
    let out_slash = format!("{}/", p(&out_folder));
    // Each case: the arguments and a text its one stderr line must hold.
    let cases: Vec<(&str, Vec<String>, &str)> = vec![
        ("no arguments", vec![], "are required"),
        ("an unknown argument", plus(&a, &[("--nope", "x")]), "unknown argument"),
        ("an https endpoint", with_value(&a, "--endpoint", "https://example.invalid/"), "loopback"),
        ("a host that starts like the loopback address", with_value(&a, "--endpoint", "http://127.0.0.1.example.invalid/"), "loopback"),
        ("a user part before another host", with_value(&a, "--endpoint", &userinfo), "loopback"),
        ("no port", with_value(&a, "--endpoint", "http://127.0.0.1/decisions"), "loopback"),
        ("port 0", with_value(&a, "--endpoint", "http://127.0.0.1:0/decisions"), "loopback"),
        ("a port of six digits", with_value(&a, "--endpoint", "http://localhost:100000/decisions"), "loopback"),
        ("a port of six digits with leading zeros", with_value(&a, "--endpoint", "http://127.0.0.1:000080/decisions"), "loopback"),
        ("a port too long for the shell's integers", with_value(&a, "--endpoint", "http://127.0.0.1:99999999999999999999999/"), "loopback"),
        ("no --payload flag", without(&a, "--payload"), "are required"),
        ("no --spend-ledger flag", without(&a, "--spend-ledger"), "are required"),
        ("no --surface flag", without(&a, "--surface"), "--surface must be"),
        ("a surface that is neither prose nor file", with_value(&a, "--surface", "code"), "--surface must be"),
        ("no --out flag", without(&a, "--out"), "are required"),
        ("a flag with an empty value", plus(&a, &[("--cap-usd", "")]), "needs a value"),
        ("an --out file in a folder that is missing", with_value(&a, "--out", p(&s.t.0.join("no-out-folder").join("answer.json"))), "--out must name"),
        ("an --out name with no folder part", with_value(&a, "--out", "answer.json"), "--out must name"),
        ("an --out name in the root folder", with_value(&a, "--out", "/answer.json"), "--out must name"),
        ("an --out name that is a folder", with_value(&a, "--out", p(&out_folder)), "--out must name"),
        ("an --out name that ends in a slash", with_value(&a, "--out", &out_slash), "--out must name"),
        ("an --out folder that is two slashes", with_value(&a, "--out", "//answer.json"), "--out must name"),
        ("an --out folder that resolves to the root", with_value(&a, "--out", "/./answer.json"), "--out must name"),
        ("a url glob of braces in the endpoint", with_value(&a, "--endpoint", &format!("{}/{{a,b,c}}", srv.url)), "loopback"),
        ("a url glob of brackets in the endpoint", with_value(&a, "--endpoint", &format!("{}/[1-3]", srv.url)), "loopback"),
    ];
    // These cases refuse before the ledger step, so a ledger that does not exist yet is still missing after each run.
    assert!(!s.ledger.exists());
    for (name, args, text) in &cases {
        let line = assert_refusal(&s, &srv, name, args, &[], key, 6);
        assert!(line.contains(text), "{name}: {line}");
    }
    assert!(!s.ledger.exists(), "an early refusal made the ledger");
    // The payload cases come after the ledger step, which makes a missing ledger: they start from an empty one.
    empty_ledger(&s);
    for (name, args) in [("a missing payload file", with_value(&a, "--payload", p(&missing))), ("a folder as the payload", with_value(&a, "--payload", p(&folder)))] {
        let line = assert_refusal(&s, &srv, name, &args, &[], key, 6);
        assert!(line.contains("regular file"), "{name}: {line}");
    }
    fs::write(&s.payload, "").unwrap();
    let line = assert_refusal(&s, &srv, "an empty payload", &a, &[], key, 6);
    assert!(line.contains("payload empty or over"), "{line}");
    fs::write(&s.payload, CLEAN).unwrap();
    // A payload of 200001 bytes.
    fs::write(&s.payload, format!("{CLEAN}{}", " ".repeat(200001 - CLEAN.len()))).unwrap();
    let line = assert_refusal(&s, &srv, "a payload of 200001 bytes", &a, &[], key, 6);
    assert!(line.contains("payload empty or over"), "{line}");
}

#[test]
fn an_out_file_that_is_an_input_file_is_refused_and_the_input_keeps_its_bytes() {
    // --out as the ledger, the key file, the privacy list or the payload, by its own name, by a link and by a hard
    // link: each refuses with 6, takes no connection and leaves every one of the four files as it was.
    let s = scratch();
    write_rows(&s, &["0.01", "0.02", "0.03"]);
    let srv = Server::start(200, "{\"usage\":{\"cost\":0}}");
    let a = standard(&s, &srv.url);
    let files = [("ledger", s.ledger.clone()), ("key file", s.key.clone()), ("privacy list", s.list.clone()), ("payload", s.payload.clone())];
    let before: Vec<Vec<u8>> = files.iter().map(|(_, f)| fs::read(f).unwrap()).collect();
    for (name, file) in &files {
        let soft = s.t.0.join("out").join(format!("soft-{}", name.replace(' ', "-")));
        symlink(file, &soft).unwrap();
        let hard = s.t.0.join("out").join(format!("hard-{}", name.replace(' ', "-")));
        fs::hard_link(file, &hard).unwrap();
        for (how, out_path) in [("its name", file.clone()), ("a link", soft), ("a hard link", hard)] {
            let line = assert_refusal(&s, &srv, &format!("--out as the {name} by {how}"), &with_value(&a, "--out", p(&out_path)), &[], Some(&s.key), 6);
            assert!(line.contains("--out names the same file"), "{name}: {how}: {line}");
        }
    }
    let after: Vec<Vec<u8>> = files.iter().map(|(_, f)| fs::read(f).unwrap()).collect();
    assert_eq!(before, after, "an input file changed");
    // A ledger at the call cap does not turn the refusal into 8: the check is among the argument checks, before the
    // spend cap.
    write_rows(&s, &vec!["0.0001"; 200]);
    let line = assert_refusal(&s, &srv, "the key file with a ledger at the call cap", &with_value(&a, "--out", p(&s.key)), &[], Some(&s.key), 6);
    assert!(line.contains("--out names the same file"), "{line}");
    // The same run with a file of its own for --out is answered.
    write_rows(&s, &["0.01", "0.02", "0.03"]);
    let r = run(&s, &a, &[], Some(&s.key));
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(srv.requests().len(), 1);
}

#[test]
fn an_out_file_that_is_the_program_or_the_privacy_harness_is_refused() {
    // Two copies of the program in the scratch: one is started as the program and named by --out, the other is named
    // by --privacy-harness and by --out. Each refuses with 6 before the ledger step, and both copies keep their bytes.
    let s = scratch();
    let started = s.t.0.join("started-copy.sh");
    let harness = s.t.0.join("harness-copy.sh");
    fs::copy(SEND, &started).unwrap();
    fs::copy(SEND, &harness).unwrap();
    let text = fs::read_to_string(SEND).unwrap();
    let srv = Server::start(200, &answer_200());
    let a = standard(&s, &srv.url);
    PROGRAM.with(|p| *p.borrow_mut() = Some(started.clone()));
    let line = assert_refusal(&s, &srv, "--out as the program", &with_value(&a, "--out", p(&started)), &[], Some(&s.key), 6);
    PROGRAM.with(|p| *p.borrow_mut() = None);
    assert!(line.contains("--out names the same file"), "{line}");
    let args = with_value(&with_value(&a, "--privacy-harness", p(&harness)), "--out", p(&harness));
    let line = assert_refusal(&s, &srv, "--out as the privacy harness", &args, &[], Some(&s.key), 6);
    assert!(line.contains("--out names the same file"), "{line}");
    assert_eq!(fs::read_to_string(&started).unwrap(), text);
    assert_eq!(fs::read_to_string(&harness).unwrap(), text);
}

#[test]
fn a_program_that_the_shell_finds_on_path_is_refused_as_the_out_file() {
    // The hand start `sh send.sh` from another folder, with the folder of the copy first on PATH. A shell that looks
    // a bare name up on PATH (the bash of macOS) runs the copy, with or without the program bits, and gives the
    // program the bare name as $0: --out as the copy then refuses with 6 before the ledger step and the copy keeps
    // its bytes, and --out as a file of its own is answered. A shell that does not (dash) ends before the program
    // runs, which the runs from the other folder take as their other outcome; they are made under the shell of the
    // thread and under bash when that is another program. In the folder of a copy both shells run the bare name,
    // and the program refuses, also while PATH holds another copy.
    // The last two starts under a shell put a copy of mode 000 before the folder of the copy on PATH.
    let text = fs::read_to_string(SEND).unwrap();
    let own_shell = interp();
    // The shells of the runs from the other folder.
    let mut shells = vec![own_shell.clone()];
    if let Some(bash) = shell_path("bash") {
        if !shells.contains(&bash) {
            shells.push(bash);
        }
    }
    // Whether stderr holds a line that starts with the program's name: the program writes one when it refuses, and
    // none when it is answered.
    let ran = |stderr: &str| stderr.lines().any(|l| l.starts_with("send.sh: "));
    for mode in [0o755u32, 0o644] {
        let s = scratch();
        let hand = s.t.0.join("hand");
        fs::create_dir_all(&hand).unwrap();
        let copy = hand.join("send.sh");
        fs::write(&copy, &text).unwrap();
        fs::set_permissions(&copy, fs::Permissions::from_mode(mode)).unwrap();
        // A copy that cannot be read, in a folder that is put before `hand` on PATH in the last two starts under a
        // shell.
        let blind = s.t.0.join("blind");
        fs::create_dir_all(&blind).unwrap();
        fs::write(blind.join("send.sh"), &text).unwrap();
        fs::set_permissions(blind.join("send.sh"), fs::Permissions::from_mode(0o000)).unwrap();
        let elsewhere = s.t.0.join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        // A second copy, without the program bits, in a folder that is not on PATH.
        let second = s.t.0.join("second");
        fs::create_dir_all(&second).unwrap();
        let second_copy = second.join("send.sh");
        fs::write(&second_copy, &text).unwrap();
        let srv = Server::start(200, &answer_200());
        let a = standard(&s, &srv.url);
        let path = format!("{}:{}", hand.display(), s.path());
        let blind_path = format!("{}:{}", blind.display(), path);
        // One start of the program by its bare name under `shell`, with `path` as PATH, in the folder `cwd` and with
        // `out` as --out: the exit code and the stderr.
        let start = |out: &Path, cwd: &Path, shell: &Path, path: &str| {
            PROGRAM.with(|p| *p.borrow_mut() = Some(PathBuf::from("send.sh")));
            CWD.with(|d| *d.borrow_mut() = Some(cwd.to_path_buf()));
            let was = INTERP.with(|i| i.borrow().clone());
            INTERP.with(|i| *i.borrow_mut() = Some(shell.to_path_buf()));
            let r = run(&s, &with_value(&a, "--out", p(out)), &[("PATH", path)], Some(&s.key));
            PROGRAM.with(|p| *p.borrow_mut() = None);
            CWD.with(|d| *d.borrow_mut() = None);
            INTERP.with(|i| *i.borrow_mut() = was);
            (r.code, r.stderr)
        };
        for shell in &shells {
            let tag = format!("mode {mode:o} under {}: ", shell.display());
            let taken = srv.connections();
            let ledger = ledger_state(&s);
            // --out as the copy.
            let (code, stderr) = start(&copy, &elsewhere, shell, &path);
            if ran(&stderr) {
                assert_eq!(code, 6, "{tag}{stderr}");
                assert_eq!(stderr.lines().count(), 1, "{tag}{stderr}");
                assert!(stderr.contains("--out names the same file"), "{tag}{stderr}");
            } else {
                assert_ne!(code, 0, "{tag}the program ran and did not refuse: {stderr}");
            }
            assert_eq!(srv.connections(), taken, "{tag}a connection was made");
            assert_eq!(ledger_state(&s), ledger, "{tag}the ledger changed");
            assert_eq!(fs::read_to_string(&copy).unwrap(), text, "{tag}the copy changed");
            // --out as a file of its own: answered by a shell that ran the program.
            let (code, stderr) = start(&s.out, &elsewhere, shell, &path);
            if code == 0 || ran(&stderr) {
                assert_eq!(code, 0, "{tag}{stderr}");
                assert_eq!(fs::read(&s.out).unwrap(), answer_200().as_bytes(), "{tag}the answer file");
                assert_eq!(srv.connections(), taken + 1, "{tag}");
            } else {
                assert_ne!(code, 0, "{tag}{stderr}");
                assert_eq!(srv.connections(), taken, "{tag}a connection was made");
            }
            assert_eq!(fs::read_to_string(&copy).unwrap(), text, "{tag}the copy changed");
            // The same two starts with the copy of mode 000 first on PATH. The first start is answered when the shell
            // passed over the copy it cannot read and ran the copy in `hand`: the second start then refuses with 6.
            // Without an answer and without a line of the program on the second start, that start is not answered
            // either: the outcome of a shell that starts nothing there (dash, which cannot open the bare name).
            // The second start takes no connection and does not change the ledger or the copy.
            let tag = format!("mode {mode:o} under {}, a copy of mode 000 first on PATH: ", shell.display());
            let (code, _) = start(&s.out, &elsewhere, shell, &blind_path);
            let answered = code == 0;
            let held = (srv.connections(), ledger_state(&s));
            let (code, stderr) = start(&copy, &elsewhere, shell, &blind_path);
            if answered || ran(&stderr) {
                assert_eq!(code, 6, "{tag}{stderr}");
                assert_eq!(stderr.lines().count(), 1, "{tag}{stderr}");
                assert!(stderr.contains("--out names the same file"), "{tag}{stderr}");
            } else {
                assert_ne!(code, 0, "{tag}the program ran and did not refuse: {stderr}");
            }
            assert_eq!((srv.connections(), ledger_state(&s)), held, "{tag}a connection was made or the ledger changed");
            assert_eq!(fs::read_to_string(&copy).unwrap(), text, "{tag}the copy changed");
        }
        // In the folder of the copy, and in the folder of the second copy while PATH holds the first: the bare name
        // is the file of the current folder, under the shell of the thread.
        for (folder, started) in [(&hand, &copy), (&second, &second_copy)] {
            let tag = format!("mode {mode:o} in the folder of a copy: ");
            let taken = srv.connections();
            let ledger = ledger_state(&s);
            let (code, stderr) = start(started, folder, &own_shell, &path);
            assert_eq!(code, 6, "{tag}{stderr}");
            assert!(stderr.contains("--out names the same file"), "{tag}{stderr}");
            assert_eq!(srv.connections(), taken, "{tag}a connection was made");
            assert_eq!(ledger_state(&s), ledger, "{tag}the ledger changed");
        }
        assert_eq!(fs::read_to_string(&copy).unwrap(), text, "mode {mode:o}: the copy changed");
        assert_eq!(fs::read_to_string(&second_copy).unwrap(), text, "mode {mode:o}: the second copy changed");
    }
}

#[test]
fn a_payload_file_named_dash_is_sent_as_that_file() {
    // The program starts in the folder that holds the file `-`: curl must read that file, not its stdin.
    let s = scratch();
    let dir = s.t.0.join("pd");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("-"), CLEAN).unwrap();
    let srv = Server::start(200, &answer_200());
    let a = with_value(&standard(&s, &srv.url), "--payload", "-");
    CWD.with(|d| *d.borrow_mut() = Some(dir));
    let r = run(&s, &a, &[], Some(&s.key));
    CWD.with(|d| *d.borrow_mut() = None);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let reqs = srv.requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].body, CLEAN.as_bytes(), "the body is the file named -");
    assert_eq!(reqs[0].header("Authorization").as_deref(), Some(format!("Bearer {KEY}").as_str()));
}

#[test]
fn a_ledger_in_a_missing_folder_is_8_and_an_unwritable_one_is_12() {
    let s = scratch();
    let srv = Server::start(200, &answer_200());
    let a = standard(&s, &srv.url);
    let deep = s.t.0.join("no-folder").join("spend.jsonl");
    let line = assert_refusal(&s, &srv, "a ledger in a missing folder", &with_value(&a, "--spend-ledger", p(&deep)), &[], Some(&s.key), 8);
    assert!(!line.contains("SPEND-CAP reached"), "{line}");
    assert!(!deep.exists(), "nothing was made");
    // An existing empty file of mode 0444, which takes no append from a user that is not root.
    fs::write(&s.ledger, "").unwrap();
    fs::set_permissions(&s.ledger, fs::Permissions::from_mode(0o444)).unwrap();
    let line = assert_refusal(&s, &srv, "a ledger of mode 0444", &a, &[], Some(&s.key), 12);
    fs::set_permissions(&s.ledger, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(line.contains("not writable"), "{line}");
}

#[test]
fn a_key_value_with_a_quote_sign_or_a_blank_left_is_refused() {
    // Values with a lone quote sign, a quote sign inside a value or inside an outer pair, and a blank inside.
    let s = scratch();
    empty_ledger(&s);
    let srv = Server::start(200, &answer_200());
    let a = standard(&s, &srv.url);
    let values = [
        "\"zzqa\"zzqb",
        "\"zzqa\"zzqb\"",
        "'zzqa'zzqb'",
        "zzqa\"zzqb",
        "zzqa'zzqb",
        "\"zzqa",
        "zzqa\"",
        "'zzqa",
        "zzqa'",
        "\"'zzqa'\"",
        "zzqa zzqb",
    ];
    for (n, value) in values.iter().enumerate() {
        let file = s.t.file(&format!("quote-key-{n}.env"), format!("{KEY_NAME}={value}\n"));
        let line = assert_refusal(&s, &srv, &format!("the value {value}"), &a, &[], Some(&file), 5);
        assert!(line.contains("no usable key value"), "{value}: {line}");
        assert!(!line.contains("zzq"), "{value}: {line}");
    }
}

#[test]
fn a_bad_key_file_is_5_and_its_text_is_not_on_stderr() {
    let s = scratch();
    empty_ledger(&s);
    let srv = Server::start(200, &answer_200());
    let a = standard(&s, &srv.url);
    let folder = s.t.0.join("key-folder");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("key"), format!("{SENTINEL}\n")).unwrap();
    let other_name = s.t.file("other-name.env", format!("OTHER_NAME={SENTINEL}\n"));
    let empty = s.t.file("empty-value.env", format!("{KEY_NAME}=\n# {SENTINEL}\n"));
    let quoted = s.t.file("quoted-empty.env", format!("export {KEY_NAME}=\"\"\n# {SENTINEL}\n"));
    let missing = s.t.0.join("no-such-key.env");
    let dangling = s.t.0.join("dangling.env");
    symlink(&missing, &dangling).unwrap();
    let cases: Vec<(&str, Option<PathBuf>)> = vec![
        ("no key file variable", None),
        ("a missing file", Some(missing.clone())),
        ("a dangling link", Some(dangling)),
        ("a folder", Some(folder)),
        ("no key line", Some(other_name)),
        ("an empty value", Some(empty)),
        ("a quoted empty value", Some(quoted)),
    ];
    for (name, key) in &cases {
        let line = assert_refusal(&s, &srv, name, &a, &[], key.as_deref(), 5);
        assert!(line.contains("key"), "{name}: {line}");
        assert!(!line.contains(SENTINEL), "{name}: {line}");
    }
    // A key file that is a link to a real one counts.
    let link = s.t.0.join("key-link");
    symlink(&s.key, &link).unwrap();
    let r = run(&s, &a, &[], Some(&link));
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(srv.requests().len(), 1);
}

#[test]
fn a_key_file_is_read_as_text_and_is_not_run_as_shell() {
    let s = scratch();
    let marker = s.t.0.join("marker");
    let srv = Server::start(200, &answer_200());
    fs::write(&s.key, format!("touch '{}'\n{KEY_NAME}={KEY}\n", marker.display())).unwrap();
    let r = run(&s, &standard(&s, &srv.url), &[], Some(&s.key));
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(!marker.exists(), "a line of the key file ran");
    let reqs = srv.requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].header("Authorization").as_deref(), Some(format!("Bearer {KEY}").as_str()));
}

// ---------------------------------------------------------------- 7. the engine end to end

/// The (letter, raw value) pairs of the criteria object of a request.
fn criteria(req: &str) -> Vec<(String, String)> {
    let b = req.as_bytes();
    let mut i = req.find("\"criteria\":{").expect("a criteria object") + 12;
    let mut out = Vec::new();
    loop {
        assert_eq!(b[i], b'"', "a key");
        let ks = i + 1;
        let ke = ks + req[ks..].find('"').expect("key end");
        let mut k = ke + 3;
        while k < b.len() && b[k] != b'"' {
            if b[k] == b'\\' {
                k += 1;
            }
            k += 1;
        }
        out.push((req[ks..ke].to_string(), req[ke + 3..k].to_string()));
        i = k + 1;
        if b[i] == b',' {
            i += 1;
            continue;
        }
        return out;
    }
}

fn engine_cmd(s: &S, wrapper: &Path) -> Command {
    let cfg = s.t.config();
    let mut c = base();
    c.env("HARNESS_PRIVACY_LIST_SECRET", DENY)
        .env("TMPDIR", p(&s.t.0))
        .args(["friction", "suggest", "--text", "cache warm zeta", "--config", p(&cfg), "--jev-send", p(wrapper), "--jev-key-file", p(&s.key), "--jev-ledger-dir", p(&s.t.0.join("engine-ledger"))])
        .stdin(Stdio::null());
    c
}

#[test]
fn the_engine_prints_no_credit_for_a_402_of_the_program_and_the_pick_of_a_200() {
    let s = scratch();
    s.t.write_inbox(&[
        row("ga-1", "2026-11-01", "", "cache warm mkga", &[]),
        row("gb-1", "2026-11-02", "", "cache other mkgb", &[]),
        row("gc-1", "2026-11-03", "", "zeta third mkgc", &[]),
    ]);
    let srv = Server::start(402, "{\"error\":\"no credits\"}");
    // A wrapper that gives the endpoint and the two privacy flags, then the engine's arguments.
    let wrapper = s.t.0.join("wrapper.sh");
    let text = format!("#!/bin/sh\nexec '{}' '{SEND}' --endpoint '{}' --privacy-harness '{BIN}' --privacy-list '{}' \"$@\"\n", interp().display(), srv.url, p(&s.list));
    executable(&wrapper, &text);
    // The BM25 lines of the same input with no --jev flag.
    let cfg = s.t.config();
    let mut plain = base();
    plain.env("HARNESS_PRIVACY_LIST_SECRET", DENY).args(["friction", "suggest", "--text", "cache warm zeta", "--config", p(&cfg)]).stdin(Stdio::null());
    let bm25 = plain.output().unwrap();
    assert_eq!(code(&bm25), 0, "{}", err(&bm25));
    // 402: the BM25 lines, then the skip line.
    let o = engine_cmd(&s, &wrapper).output().unwrap();
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(out(&o), format!("{}jev: skipped reason=no-credit\n", out(&bm25)));
    let reqs = srv.requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].header("Authorization").as_deref(), Some(format!("Bearer {KEY}").as_str()));
    // The letter of the group whose best row holds the marker, for an answer that favours it.
    let req = String::from_utf8(reqs[0].body.clone()).unwrap();
    let pairs = criteria(&req);
    let letter = pairs.iter().find(|(_, v)| v.contains("mkga")).expect("the marker is in a criterion").0.clone();
    let probs: Vec<String> = pairs.iter().map(|(k, _)| format!("\"{k}\":{}", if *k == letter { "0.9" } else { "0.05" })).collect();
    srv.set(200, &format!("{{\"answers\":{{\"group\":{{\"type\":\"choice\",\"choice\":\"A\",\"probabilities\":{{{}}}}}}},\"usage\":{{\"cost\":0.0002}}}}", probs.join(",")), 0);
    let o = engine_cmd(&s, &wrapper).output().unwrap();
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(err(&o), "");
    let last = out(&o).lines().last().unwrap_or_default().to_string();
    assert!(last.starts_with("suggest: jev pick="), "{last}");
    assert!(out(&o).starts_with(&out(&bm25)), "{}", out(&o));
    // Two runs, two rows in the one ledger file of the folder the engine named.
    let mut files = fs::read_dir(s.t.0.join("engine-ledger")).unwrap();
    let file = files.next().unwrap().unwrap().path();
    assert!(files.next().is_none());
    let lines: Vec<String> = fs::read_to_string(&file).unwrap().lines().map(|l| l.to_string()).collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_row(&lines[0], 402, "0.0014");
    assert_row(&lines[1], 200, "0.0002");
}

// ---------------------------------------------------------------- 8. the program file

#[test]
fn the_program_is_executable_and_starts_under_its_own_shebang() {
    let mode = fs::metadata(SEND).unwrap().permissions().mode();
    assert!(mode & 0o111 != 0, "the engine runs the file directly: its mode is {:o}", mode & 0o777);
    let o = Command::new(SEND).arg("--nope").env_clear().env("PATH", real_path()).stdin(Stdio::null()).output().unwrap();
    assert_eq!(code(&o), 6, "{}", err(&o));
    assert_eq!(err(&o), "send.sh: unknown argument\n");
}

#[test]
fn the_head_comment_names_the_flags_the_outside_tools_and_the_exit_codes() {
    let text = fs::read_to_string(SEND).unwrap();
    let tools = text.lines().find(|l| l.starts_with("# Outside tools, found on PATH: ")).expect("the tool line");
    assert_eq!(tools, format!("# Outside tools, found on PATH: {}.", TOOLS.join(", ")));
    // One usage line per flag.
    let usage: Vec<&str> = text.lines().filter(|l| l.starts_with("#   --")).map(|l| l.split_whitespace().nth(1).unwrap_or("")).collect();
    assert_eq!(usage, FLAGS);
    // The exit code lines hold the text of the codes 0, 5 to 12.
    let codes: Vec<&str> = text.lines().filter(|l| l.starts_with("# Exit codes:") || l.starts_with("#             |")).collect();
    assert_eq!(codes.len(), 4, "{codes:?}");
    let joined = codes.join(" ");
    for token in ["0 answer", "5 key", "6 bad", "7 scan", "8 spend", "9 transport", "10 non-200", "11 ledger", "12 ledger"] {
        assert!(joined.contains(token), "no exit code text for {token}");
    }
}

#[test]
fn the_program_holds_loopback_urls_and_the_default_endpoint_line_only() {
    let text = fs::read_to_string(SEND).unwrap();
    let mut url_lines = 0;
    for line in text.lines().filter(|l| l.contains("://")) {
        url_lines += 1;
        if line.starts_with("DEFAULT_ENDPOINT=") {
            continue;
        }
        let urls = line.matches("://").count();
        let loopback = line.matches("http://127.0.0.1:").count() + line.matches("http://localhost:").count();
        assert_eq!(urls, loopback, "{line}");
    }
    assert!(url_lines >= 4, "{url_lines} lines hold a url");
}

// ---------------------------------------------------------------- 9. dash

/// The special builtins of the shell: a failed redirection on one ends a non-interactive POSIX shell such as dash.
const SPECIAL: [&str; 15] = [":", "exec", ".", "eval", "set", "export", "readonly", "shift", "trap", "unset", "return", "exit", "break", "continue", "times"];

#[test]
fn no_special_builtin_carries_a_redirection_in_the_program() {
    let text = fs::read_to_string(SEND).unwrap();
    let mut hits = Vec::new();
    for (n, line) in text.lines().enumerate() {
        if line.trim_start().starts_with('#') {
            continue;
        }
        // The first word of each part of the line: split at `;`, braces, parentheses and pipes (`&&` and `||`
        // are first turned into `;`).
        let flat = line.replace("||", ";").replace("&&", ";");
        for seg in flat.split([';', '{', '}', '(', ')', '|']) {
            let mut words = seg.split_whitespace().skip_while(|w| matches!(*w, "then" | "do" | "else" | "!"));
            let Some(first) = words.next() else { continue };
            // A dot that is the left side of a jq comparison is no command.
            let jq_dot = first == "." && words.next().is_some_and(|w| [">=", "<=", "==", "!="].iter().any(|op| w.starts_with(op)));
            if SPECIAL.contains(&first) && !jq_dot && seg.contains(['<', '>']) {
                hits.push(format!("line {}: {}", n + 1, line.trim()));
            }
        }
    }
    assert!(hits.is_empty(), "a special builtin with a redirection: {hits:?}");
}

macro_rules! cases {
    ($($f:ident),* $(,)?) => { vec![$((stringify!($f), $f as fn())),*] };
}

/// The tests that start the program through the shell of their thread (`interp`): they run with `/bin/sh`, and again
/// under dash when dash is found.
fn dash_cases() -> Vec<(&'static str, fn())> {
    cases![
        an_200_answer_is_written_and_booked_and_the_key_is_on_no_command_line,
        an_old_ledger_row_still_counts_and_the_second_run_lands,
        a_payload_of_exactly_200000_bytes_is_sent,
        a_non_200_answer_exits_10_prints_the_code_last_and_books_its_row,
        a_late_answer_ends_as_transport_within_12s_with_a_worst_case_row,
        a_refused_connection_is_transport_and_leaves_the_ledger_unchanged,
        the_request_limit_counts_from_the_program_start,
        the_request_reads_no_curlrc_and_uses_no_proxy_of_the_environment,
        a_curl_that_ends_0_without_a_http_code_is_booked_as_transport,
        the_booked_cost_is_the_cost_of_a_one_value_answer_else_the_worst_case,
        a_cost_over_9007_199254740991_usd_is_booked_at_the_most_the_program_holds_and_ends_9,
        a_booking_that_cannot_be_proved_is_exit_11,
        a_body_with_a_phrase_of_the_list_is_refused_before_any_connection,
        the_list_flag_is_the_one_list_source_of_the_scan,
        the_old_list_variable_does_not_reach_the_scan,
        a_scan_that_cannot_run_refuses_before_any_connection,
        a_ledger_at_the_call_cap_or_the_usd_cap_refuses_with_the_cap_text,
        a_ledger_one_call_under_the_cap_and_a_total_equal_to_the_cap_reach_the_server,
        a_bad_cap_override_is_a_bad_argument,
        a_ledger_line_that_is_not_one_json_object_refuses_without_the_cap_text,
        a_ledger_row_without_a_cost_of_0_or_more_refuses_without_the_cap_text,
        a_ledger_that_is_not_a_regular_file_refuses_without_the_cap_text,
        a_bad_argument_exits_6_before_any_connection,
        an_out_file_that_is_an_input_file_is_refused_and_the_input_keeps_its_bytes,
        an_out_file_that_is_the_program_or_the_privacy_harness_is_refused,
        a_program_that_the_shell_finds_on_path_is_refused_as_the_out_file,
        a_payload_file_named_dash_is_sent_as_that_file,
        a_ledger_in_a_missing_folder_is_8_and_an_unwritable_one_is_12,
        a_key_value_with_a_quote_sign_or_a_blank_left_is_refused,
        a_bad_key_file_is_5_and_its_text_is_not_on_stderr,
        a_key_file_is_read_as_text_and_is_not_run_as_shell,
        the_engine_prints_no_credit_for_a_402_of_the_program_and_the_pick_of_a_200,
    ]
}

/// The tests outside `dash_cases`: three read the program file, one runs it once through its own shebang, and two
/// run or list the dash cases.
const NOT_IN_DASH: [&str; 6] = [
    "the_program_is_executable_and_starts_under_its_own_shebang",
    "the_head_comment_names_the_flags_the_outside_tools_and_the_exit_codes",
    "the_program_holds_loopback_urls_and_the_default_endpoint_line_only",
    "no_special_builtin_carries_a_redirection_in_the_program",
    "the_program_tests_pass_again_under_dash_when_dash_is_found",
    "each_test_of_the_file_runs_under_dash_or_is_named_as_not_doing_so",
];

#[test]
fn each_test_of_the_file_runs_under_dash_or_is_named_as_not_doing_so() {
    let text = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/jev_send_cli.rs")).unwrap();
    let in_dash: Vec<&str> = dash_cases().iter().map(|c| c.0).collect();
    let mut seen = 0;
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if line != "#[test]" {
            continue;
        }
        let head = lines.next().unwrap_or_default();
        let name = head.strip_prefix("fn ").and_then(|r| r.split('(').next()).unwrap_or_default();
        assert!(in_dash.contains(&name) || NOT_IN_DASH.contains(&name), "{name} is in neither list");
        seen += 1;
    }
    assert_eq!(seen, in_dash.len() + NOT_IN_DASH.len());
}

#[test]
fn the_program_tests_pass_again_under_dash_when_dash_is_found() {
    // dash ends a script when the redirection of a special builtin fails. The tests of `dash_cases` run here with
    // dash as the shell of their thread, so a program that relied on the shell going on after such a failure fails.
    // When dash is not found this test runs none of them and says so on stderr.
    let Some(dash) = dash_path() else {
        eprintln!("dash was not found through /bin/sh: the dash run is skipped");
        return;
    };
    let handles: Vec<(&str, thread::JoinHandle<()>)> = dash_cases()
        .into_iter()
        .map(|(name, case)| {
            let shell = dash.clone();
            (name, thread::spawn(move || {
                INTERP.with(|i| *i.borrow_mut() = Some(shell));
                case();
            }))
        })
        .collect();
    let failed: Vec<&str> = handles.into_iter().filter_map(|(name, h)| h.join().err().map(|_| name)).collect();
    assert!(failed.is_empty(), "under {}: these failed: {failed:?}", dash.display());
}
