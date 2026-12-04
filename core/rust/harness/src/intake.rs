//! Ticket intake logic (std only, read-only). A ticket names its repo by id; this turns the id into a verified repo and its head commit.
//! The repo comes from the ticket and the repo map only, never from the folder the process runs in. Nothing here writes anything.
//! No error string carries a folder path: a refusal names the repo id at most, so a later log cannot leak a private path.
//! The goal step (`--goal-store`, `--goal-before`) is `goal_step` below, built on Unix only like the goal store.

use crate::repo_id::RepoId;
use crate::ticket::Ticket;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The stand-in repo map: repo id to an absolute folder. Built entry by entry from `id=dir` text.
#[derive(Debug, Default, Clone)]
pub struct RepoMap {
    entries: Vec<(RepoId, PathBuf)>,
}

impl RepoMap {
    pub fn new() -> RepoMap {
        RepoMap::default()
    }

    /// Add one `id=dir` entry. A usage error if there is no `=`, the id is not a valid repo id, the dir is empty or relative, or the id is already present.
    /// The message never repeats the entry, so a bad dir cannot leak through it.
    pub fn add(&mut self, spec: &str) -> Result<(), String> {
        let (id_text, dir_text) = spec.split_once('=').ok_or_else(|| "repo map entry must look like id=dir".to_string())?;
        let id = RepoId::parse(id_text).map_err(|_| "repo map entry has a malformed repo id".to_string())?;
        if dir_text.is_empty() {
            return Err("repo map entry has an empty folder".to_string());
        }
        let dir = PathBuf::from(dir_text);
        if !dir.is_absolute() {
            return Err("repo map entry folder must be an absolute path".to_string());
        }
        if self.lookup(&id).is_some() {
            return Err(format!("repo map lists repo id `{}` more than once", id.as_str()));
        }
        self.entries.push((id, dir));
        Ok(())
    }

    /// The one lookup: the folder mapped to this id, if any. The current folder is never consulted.
    pub fn lookup(&self, id: &RepoId) -> Option<&Path> {
        self.entries.iter().find(|(k, _)| k == id).map(|(_, d)| d.as_path())
    }
}

/// An accepted ticket: its id, the repo id and the repo's head commit sha.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accepted {
    pub ticket_id: String,
    pub repo_id: RepoId,
    pub head_sha: String,
}

/// Why intake refused a ticket. Each variant names the repo id only, never a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    UnknownRepo(String),
    RepoNotFound(String),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::UnknownRepo(id) => write!(f, "repo id `{id}` is not in the repo map"),
            Refusal::RepoNotFound(id) => write!(f, "repo not found for repo id `{id}`"),
        }
    }
}

/// One git call: no hooks, no inherited `GIT_*` name (so an inherited `GIT_DIR` cannot redirect the check), no stdin.
fn git_out(dir: &Path, args: &[&str]) -> Option<String> {
    let mut c = Command::new("git");
    c.arg("-C").arg(dir).args(["-c", "core.hooksPath=/dev/null"]).args(args);
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("GIT_") {
            c.env_remove(k);
        }
    }
    let out = c.stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The head commit sha of the repo whose top-level folder is exactly `dir`. None if `dir` is missing, not a folder, not a git work tree,
/// only a subfolder inside one, or has no commit yet.
fn head_sha(dir: &Path) -> Option<String> {
    let canon = dir.canonicalize().ok()?;
    if !canon.is_dir() {
        return None;
    }
    let top = git_out(&canon, &["rev-parse", "--show-toplevel"])?;
    if Path::new(&top).canonicalize().ok()? != canon {
        return None;
    }
    let sha = git_out(&canon, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])?;
    let hex = sha.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if (sha.len() == 40 || sha.len() == 64) && hex {
        Some(sha)
    } else {
        None
    }
}

/// The plan link step, run only when an index is given. A ticket with neither key is refused; each `main_plan_ref` element must be an
/// id of the index and not a row in state dropped (read in list order, one pass: the first bad element is named); an `off_plan`
/// ticket passes. The Err is the text after `ticket refused: `.
pub fn plan_link(ticket: &Ticket, rows: &[crate::plan_index::Row]) -> Result<(), String> {
    use crate::plan_index::State;
    match (&ticket.main_plan_ref, &ticket.off_plan) {
        (None, None) => Err("no plan link: main_plan_ref or off_plan is required".to_string()),
        (Some(list), _) => {
            for el in list {
                if !rows.iter().any(|r| &r.id == el) {
                    return Err(format!("main_plan_ref names {el}, which is not in the plan index"));
                }
                if rows.iter().any(|r| &r.id == el && r.state == State::Dropped) {
                    return Err(format!("main_plan_ref names {el}, which is a dropped row of the plan index"));
                }
            }
            Ok(())
        }
        (None, Some(_)) => Ok(()),
    }
}

/// Settle which repo a parsed ticket is about. Read-only; refuses rather than guesses.
pub fn intake(ticket: &Ticket, map: &RepoMap) -> Result<Accepted, Refusal> {
    let id = ticket.repo_id.as_str().to_string();
    let dir = map.lookup(&ticket.repo_id).ok_or_else(|| Refusal::UnknownRepo(id.clone()))?;
    let head_sha = head_sha(dir).ok_or(Refusal::RepoNotFound(id))?;
    Ok(Accepted { ticket_id: ticket.id.clone(), repo_id: ticket.repo_id.clone(), head_sha })
}

// ---------------------------------------------------------------- the goal step (Unix only, like the goal store)

/// The goal step of `harness ticket intake --goal-store <file> [--goal-before <file>]`. A ticket built under the goal switch-on names its
/// goal in `goal`, and the goal must be open in the store; a ticket with no goal passes only as an old ticket, one listed in the
/// before-list with the sha256 of its unchanged bytes (`docs/goal.md`). The store is read here once, before the ticket is judged, as
/// `goal check` reads it: the privacy list first, else nothing is read; the stat, the read-only open, the shared lock and the store lint.
/// A problem with the store, the before-list or the privacy list is a usage error whatever the ticket. Nothing here writes anything, and
/// no error string carries a folder path or echoes the goal value.
#[cfg(unix)]
pub mod goal_step {
    use crate::goal::Goal;
    use crate::launcher::sha256_hex;
    use crate::open_flags::OPEN_NOFOLLOW_NONBLOCK;
    use crate::ticket::Ticket;
    use std::collections::BTreeMap;
    use std::fs;
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::Path;

    /// At most this many bytes of the before-list are read plus one; a list over this is damaged.
    const BEFORE_CAP: u64 = 1024 * 1024;
    /// Longest ticket id on the before-list, in bytes.
    const MAX_BEFORE_ID_BYTES: usize = 300;

    /// The store and the before-list, read once for one intake. `before` is `None` when `--goal-before` was not given.
    pub struct Gate {
        list: crate::overlay::List,
        testmode: bool,
        goals: Vec<Goal>,
        before: Option<BTreeMap<String, String>>,
    }

    /// One line of the before-list: `<ticket id> <sha256>`. `None` for a line of any other shape.
    fn before_line(line: &str) -> Option<(&str, &str)> {
        let (id, sha) = line.split_once(' ')?;
        let id_ok = !id.is_empty() && id.len() <= MAX_BEFORE_ID_BYTES && !id.chars().any(|c| c.is_whitespace() || c.is_control());
        let hex = sha.len() == 64 && sha.bytes().all(|b| matches!(b, b'a'..=b'f' | b'0'..=b'9'));
        (id_ok && hex).then_some((id, sha))
    }

    /// The before-list, read whole: a regular file (its last part is not a link), utf-8, every line ending in a newline, each line
    /// `<ticket id> <64 lowercase hex>`, an id once. An empty file is a list of zero ids. `Err` is the message after `harness: error: `.
    fn read_before(path: &Path) -> Result<BTreeMap<String, String>, String> {
        let m = fs::symlink_metadata(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => "the goal before-list does not exist".to_string(),
            _ => "the goal before-list cannot be opened".to_string(),
        })?;
        if !m.file_type().is_file() {
            return Err("the goal before-list is not a regular file".to_string());
        }
        // O_NOFOLLOW and O_NONBLOCK as for the store: a link swapped in after the stat fails the open, a fifo returns at once.
        let f = fs::OpenOptions::new().read(true).custom_flags(OPEN_NOFOLLOW_NONBLOCK).open(path).map_err(|_| "the goal before-list cannot be opened".to_string())?;
        if !f.metadata().map(|m| m.is_file()).unwrap_or(false) {
            return Err("the goal before-list is not a regular file".to_string());
        }
        let mut buf = Vec::new();
        f.take(BEFORE_CAP + 1).read_to_end(&mut buf).map_err(|_| "the goal before-list cannot be read".to_string())?;
        if buf.len() as u64 > BEFORE_CAP {
            return Err(format!("the goal before-list is over {BEFORE_CAP} bytes"));
        }
        let text = String::from_utf8(buf).map_err(|_| "the goal before-list is not utf-8".to_string())?;
        if !text.is_empty() && !text.ends_with('\n') {
            let n = text.bytes().filter(|b| *b == b'\n').count() + 1;
            return Err(format!("the goal before-list has a torn last line at line {n}"));
        }
        let mut out: BTreeMap<String, String> = BTreeMap::new();
        let body = text.strip_suffix('\n').unwrap_or(&text);
        // An empty file (or one newline) is a list of zero ids.
        if body.is_empty() {
            return Ok(out);
        }
        for (i, line) in body.split('\n').enumerate() {
            let Some((id, sha)) = before_line(line) else { return Err(format!("the goal before-list has a bad line at line {}", i + 1)) };
            if out.contains_key(id) {
                return Err(format!("the goal before-list lists an id twice at line {}", i + 1));
            }
            out.insert(id.to_string(), sha.to_string());
        }
        Ok(out)
    }

    impl Gate {
        /// The privacy list, the store and the before-list, in that order. `Err` is the message after `harness: error: `.
        pub fn load(store: &Path, before: Option<&Path>, testmode: bool) -> Result<Gate, String> {
            // The privacy list comes first: a store or a goal value is never read unscanned.
            let list = crate::overlay::load().map_err(|_| "no privacy list configured: an unscanned store is never read".to_string())?;
            let ctx = crate::scan::Ctx { list: &list, testmode };
            let goals = crate::goal::intake_store(store, &ctx)?;
            let before = match before {
                Some(p) => Some(read_before(p)?),
                None => None,
            };
            Ok(Gate { list, testmode, goals, before })
        }

        /// Judge one parsed ticket against what was read. A ticket with a goal is judged by the store, whatever the before-list holds;
        /// a ticket with no goal is judged by the before-list, by the id inside the ticket, never by its file name. `bytes` are the
        /// bytes of the ticket file. `Err` is the text after `harness: ticket refused: `.
        pub fn judge(&self, ticket: &Ticket, bytes: &[u8]) -> Result<(), String> {
            let ctx = crate::scan::Ctx { list: &self.list, testmode: self.testmode };
            match ticket.goal.as_deref() {
                Some(goal) => {
                    let hits = crate::scan::scan_text(&ctx, "ticket.goal", goal);
                    if !hits.is_empty() {
                        let classes: Vec<&str> = hits.iter().map(|h| h.class).collect();
                        return Err(format!("goal: privacy hit ({})", classes.join(", ")));
                    }
                    match self.goals.iter().find(|g| g.id == goal) {
                        None => Err("goal: unknown".to_string()),
                        Some(g) if g.status != "open" => Err("goal: closed".to_string()),
                        Some(_) => Ok(()),
                    }
                }
                None => {
                    let Some(before) = &self.before else { return Err("goal: none given".to_string()) };
                    match before.get(ticket.id.as_str()) {
                        None => Err("goal: not on the before-list".to_string()),
                        Some(sha) if *sha != sha256_hex(bytes) => Err("goal: changed since the before-list".to_string()),
                        Some(_) => Ok(()),
                    }
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::path::PathBuf;

        /// The test hash of this module is the launcher's, pinned elsewhere against two known answers; here one more, so a list line
        /// built from it is a line of the stated shape.
        #[test]
        fn a_before_line_has_the_stated_shape() {
            let sha = "a".repeat(64);
            assert_eq!(before_line(&format!("ticket-goal-intake {sha}")), Some(("ticket-goal-intake", sha.as_str())));
            assert_eq!(before_line(&format!("T-1 {sha}")), Some(("T-1", sha.as_str())));
            for bad in [
                "T-1".to_string(),
                format!("T-1 {}", &sha[..63]),
                format!("T-1 {}", sha.to_uppercase()),
                format!("T-1  {sha}"),
                format!("T-1 {sha} "),
                format!("T-1 {sha}x"),
                format!(" {sha}"),
                format!("a b {sha}"),
                format!("T-1 {}", sha.replace('a', "g")),
                format!("T-1 {sha}\r"),
                format!("{} {sha}", "i".repeat(301)),
            ] {
                assert_eq!(before_line(&bad), None, "{bad:?}");
            }
        }

        #[test]
        fn the_list_hash_is_the_known_sha256_of_abc() {
            assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        }

        struct Tmp(PathBuf);

        impl Drop for Tmp {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        fn list(body: &[u8]) -> Result<BTreeMap<String, String>, String> {
            static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!("intake-before-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
            fs::create_dir_all(&dir).unwrap();
            let t = Tmp(dir.canonicalize().unwrap());
            let p = t.0.join("before.txt");
            fs::write(&p, body).unwrap();
            read_before(&p)
        }

        /// An empty list is a list of zero ids; one and two good lines read; each other shape is damage naming the line.
        #[test]
        fn the_before_list_reads_or_is_damage() {
            let (a, b) = ("a".repeat(64), "b".repeat(64));
            assert_eq!(list(b"").unwrap().len(), 0);
            assert_eq!(list(b"\n").unwrap().len(), 0, "one newline is a list of zero ids");
            assert_eq!(list(format!("t-1 {a}\n").as_bytes()).unwrap().len(), 1);
            let two = list(format!("t-1 {a}\nt-2 {b}\n").as_bytes()).unwrap();
            assert_eq!((two["t-1"].as_str(), two["t-2"].as_str()), (a.as_str(), b.as_str()));
            let cases: Vec<(&str, Vec<u8>)> = vec![
                ("a torn last line at line 1", format!("t-1 {a}").into_bytes()),
                ("a bad line at line 2", format!("t-1 {a}\n{}\n", "x".repeat(64)).into_bytes()),
                ("a bad line at line 2", format!("t-1 {a}\n\n").into_bytes()),
                ("lists an id twice at line 2", format!("t-1 {a}\nt-1 {b}\n").into_bytes()),
                ("is not utf-8", [format!("t-1 {a}\n").into_bytes(), vec![0xff, b'\n']].concat()),
                ("is over 1048576 bytes", vec![b'\n'; 1024 * 1024 + 1]),
            ];
            for (want, body) in cases {
                let err = list(&body).expect_err(want);
                assert!(err.contains(want), "{want}: {err}");
            }
            let big = "t".repeat(300);
            assert_eq!(list(format!("{big} {a}\n").as_bytes()).unwrap().len(), 1, "300 bytes is the id limit");
        }

        /// A missing file, a folder and a link in the last part are damage, and the message names no path.
        #[test]
        fn a_before_list_that_is_no_regular_file_is_damage() {
            let dir = std::env::temp_dir().join(format!("intake-before-shape-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let t = Tmp(dir.canonicalize().unwrap());
            let missing = t.0.join("missing.txt");
            assert!(read_before(&missing).unwrap_err().contains("does not exist"));
            let folder = t.0.join("folder.txt");
            fs::create_dir_all(&folder).unwrap();
            let err = read_before(&folder).unwrap_err();
            assert!(err.contains("not a regular file") && !err.contains("folder.txt"), "{err}");
            let real = t.0.join("real.txt");
            fs::write(&real, "").unwrap();
            let link = t.0.join("link.txt");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            let err = read_before(&link).unwrap_err();
            assert!(err.contains("not a regular file") && !err.contains("link.txt"), "{err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static N: AtomicU64 = AtomicU64::new(0);

    /// A fresh scratch folder under the system temp dir, named by pid and a counter.
    fn scratch(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("intake-{}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst), tag));
        std::fs::create_dir_all(&p).unwrap();
        p.canonicalize().unwrap()
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let mut c = Command::new("git");
        let contact = format!("user.email=t{}scratch", '@');
        c.arg("-C").arg(dir).args(["-c", "core.hooksPath=/dev/null", "-c", "user.name=t", "-c", contact.as_str()]).args(args);
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().starts_with("GIT_") {
                c.env_remove(k);
            }
        }
        let out = c.stdin(Stdio::null()).output().unwrap();
        assert!(out.status.success(), "scratch git call failed");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// A scratch repo with one commit whose message is `msg`, so two repos get different head shas.
    fn repo(tag: &str, msg: &str) -> PathBuf {
        let d = scratch(tag);
        git(&d, &["init", "-q"]);
        // Stop git's detached upkeep from writing under .git mid-test (same fix as the intake fixture).
        for (k, v) in [("maintenance.auto", "false"), ("gc.auto", "0"), ("gc.autoDetach", "false")] {
            git(&d, &["config", k, v]);
        }
        git(&d, &["commit", "-q", "--allow-empty", "-m", msg]);
        d
    }

    fn ticket(repo_id: &str) -> Ticket {
        Ticket {
            id: "T-1".to_string(),
            repo_id: RepoId::parse(repo_id).unwrap(),
            title: "t".to_string(),
            group: "g".to_string(),
            size: "S".to_string(),
            objective: "o".to_string(),
            acceptance_criteria: vec!["a".to_string()],
            dependencies: vec![],
            risk: "normal".to_string(),
            owner_role: "execution_verification".to_string(),
            evidence_links: vec![],
            main_plan_ref: None,
            off_plan: None,
            removed_tests: None,
            goal: None,
        }
    }

    fn map_of(entries: &[(&str, &Path)]) -> RepoMap {
        let mut m = RepoMap::new();
        for (id, d) in entries {
            m.add(&format!("{id}={}", d.display())).unwrap();
        }
        m
    }

    /// True if `msg` repeats the folder: the AC 10 assertion, planted below against a known leak.
    fn leaks(msg: &str, dir: &Path) -> bool {
        msg.contains(dir.to_string_lossy().as_ref())
    }

    // AC 10 twin: the leak check really does catch an error string that echoes the folder.
    #[test]
    fn the_leak_check_catches_a_message_that_echoes_the_folder() {
        let _spawn_gate = crate::caps::spawn_gate::read();
        let d = scratch("leakcheck");
        assert!(leaks(&format!("repo not found at {}", d.display()), &d), "a leaking message must be caught");
        assert!(!leaks("repo not found for repo id `b`", &d), "a clean message passes");
    }

    // AC 1 (function level): the ticket's repo is used, and the answer carries that repo's head, not another repo's.
    #[test]
    fn intake_reports_the_head_of_the_ticket_repo_not_another_repo() {
        let _spawn_gate = crate::caps::spawn_gate::read();
        let a = repo("a", "commit in a");
        let b = repo("b", "commit in b");
        let (sha_a, sha_b) = (git(&a, &["rev-parse", "HEAD"]), git(&b, &["rev-parse", "HEAD"]));
        assert_ne!(sha_a, sha_b, "the two scratch repos must differ");
        let got = intake(&ticket("b"), &map_of(&[("a", &a), ("b", &b)])).expect("b is mapped and real");
        assert_eq!(got.head_sha, sha_b, "the head sha is b's");
        assert_ne!(got.head_sha, sha_a, "the head sha is not a's");
        assert_eq!((got.ticket_id.as_str(), got.repo_id.as_str()), ("T-1", "b"));
    }

    // AC 3 (function level): an id missing from the map is refused by name; adding it flips the result; a same-named folder is not a map.
    #[test]
    fn an_unknown_repo_id_is_refused_and_the_same_id_mapped_is_accepted() {
        let _spawn_gate = crate::caps::spawn_gate::read();
        let b = repo("b", "in b");
        let c = repo("c", "in c");
        let refused = intake(&ticket("c"), &map_of(&[("b", &b)])).expect_err("c is not mapped");
        assert_eq!(refused, Refusal::UnknownRepo("c".to_string()));
        assert!(refused.to_string().contains('c'), "the refusal names the id");
        assert!(intake(&ticket("c"), &map_of(&[("b", &b), ("c", &c)])).is_ok(), "twin A: mapped, accepted");
        // Twin B: a real repo whose folder is named like the id exists, but the map still lacks it.
        let parent = scratch("named");
        let named = parent.join("c");
        std::fs::create_dir_all(&named).unwrap();
        git(&named, &["init", "-q"]);
        // Stop git's detached upkeep from writing under .git mid-test (same fix as the intake fixture).
        for (k, v) in [("maintenance.auto", "false"), ("gc.auto", "0"), ("gc.autoDetach", "false")] {
            git(&named, &["config", k, v]);
        }
        git(&named, &["commit", "-q", "--allow-empty", "-m", "x"]);
        assert_eq!(intake(&ticket("c"), &map_of(&[("b", &b)])), Err(Refusal::UnknownRepo("c".to_string())), "a folder name is not a map");
    }

    // AC 5 and AC 10 (function level): missing dir, plain dir, subfolder of a repo are refused without leaking the folder; the top level is accepted.
    #[test]
    fn a_folder_that_is_not_the_top_of_a_repo_is_refused_without_naming_it() {
        let _spawn_gate = crate::caps::spawn_gate::read();
        let b = repo("b", "in b");
        let sub = b.join("subdir");
        std::fs::create_dir_all(&sub).unwrap();
        let plain = scratch("plain");
        let missing = scratch("gone").join("nothing-here");
        let file_parent = scratch("file");
        let a_file = file_parent.join("f.txt");
        std::fs::write(&a_file, "x").unwrap();
        for (label, dir) in [("missing", &missing), ("plain", &plain), ("subfolder", &sub), ("file", &a_file)] {
            let err = intake(&ticket("b"), &map_of(&[("b", dir)])).expect_err(&format!("{label} must be refused"));
            assert_eq!(err, Refusal::RepoNotFound("b".to_string()), "{label}");
            let text = err.to_string();
            assert!(text.contains('b'), "{label}: names the id");
            assert!(!leaks(&text, dir), "{label}: the refusal must not echo the folder: {text}");
        }
        assert!(intake(&ticket("b"), &map_of(&[("b", &b)])).is_ok(), "twin: the top level of the repo is accepted");
    }

    // AC 5: a repo with no commit yet has no head to report, so it is refused rather than given an empty sha.
    #[test]
    fn a_repo_with_no_commit_is_refused() {
        let _spawn_gate = crate::caps::spawn_gate::read();
        let d = scratch("empty");
        git(&d, &["init", "-q"]);
        // Stop git's detached upkeep from writing under .git mid-test (same fix as the intake fixture).
        for (k, v) in [("maintenance.auto", "false"), ("gc.auto", "0"), ("gc.autoDetach", "false")] {
            git(&d, &["config", k, v]);
        }
        assert_eq!(intake(&ticket("b"), &map_of(&[("b", &d)])), Err(Refusal::RepoNotFound("b".to_string())));
        git(&d, &["commit", "-q", "--allow-empty", "-m", "first"]);
        assert!(intake(&ticket("b"), &map_of(&[("b", &d)])).is_ok(), "twin: after a commit it is accepted");
    }

    // AC 7 (function level) and the map rules: each bad entry is a usage error that does not echo the folder; the valid entry is accepted.
    #[test]
    fn bad_map_entries_are_usage_errors_and_never_echo_the_folder() {
        let _spawn_gate = crate::caps::spawn_gate::read();
        let marker = "/marker-dir-xyz";
        let long_id = format!("Bad{marker}");
        let bad: Vec<(&str, String)> = vec![
            ("no equals sign", format!("b{marker}")),
            ("relative folder", "b=relative/marker-dir-xyz".to_string()),
            ("dot-relative folder", "b=./marker-dir-xyz".to_string()),
            ("empty folder", "b=".to_string()),
            ("capital id", format!("Repo={marker}")),
            ("path as id", format!("../b={marker}")),
            ("empty id", format!("={marker}")),
            ("id with slash", long_id.clone() + "=" + marker),
        ];
        for (label, spec) in &bad {
            let err = RepoMap::new().add(spec).expect_err(&format!("{label} must be refused"));
            assert!(!err.contains("marker-dir-xyz"), "{label}: the message must not echo the folder: {err}");
        }
        assert!(RepoMap::new().add(&format!("b={marker}")).is_ok(), "twin: the valid entry is accepted");
    }

    // AC 7 (function level): the same id twice is ambiguous and refused; a different id is fine.
    #[test]
    fn the_same_repo_id_twice_is_refused() {
        let _spawn_gate = crate::caps::spawn_gate::read();
        let mut m = RepoMap::new();
        m.add("b=/one-dir").unwrap();
        let err = m.add("b=/two-dir").expect_err("duplicate id");
        assert!(err.contains('b') && !err.contains("two-dir") && !err.contains("one-dir"), "names the id, not a folder: {err}");
        assert!(m.add("c=/two-dir").is_ok(), "twin: a different id is accepted");
        assert_eq!(m.lookup(&RepoId::parse("b").unwrap()), Some(Path::new("/one-dir")), "the first entry is kept");
    }
}
