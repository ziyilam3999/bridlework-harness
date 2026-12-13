//! `harness quarantine reap <ticket>` (P2-rest part (c), tickets p2c-reap-b1, p2c-reap-b2a and p2c-reap-b2b): the
//! orphan reaper's half that moves. What the manifest of a CRASHED ticket lists is carried to
//! `<quarantine-dir>/<ticket>/r-<ts_ms>-<pid>-<seq>/i-<n>`: its `temp_dir`, `log` and `evidence` entries by a rename,
//! whole and untouched; its listed `worktree` entry by `git worktree move`, so git keeps naming the tree, its branch
//! and its uncommitted files. A dead `process` entry, its `port` entry and a listed path that is not there are crossed
//! off the manifest with a remove line. The sweep carries what the manifest does NOT list; reap carries what it DOES
//! list and it walks nothing, so a path the manifest does not name is not looked at. Reap moves. The module holds no
//! delete call and sends nothing to a process (the state rule probes with `kill -0` through `recover::KILL_HELPER`);
//! its one git call is `worktree move`. The content of a listed work tree and the config of the repo it reads are
//! UNTRUSTED (a crashed builder left them): the call runs with hooks and the fsmonitor command off, and a non-folder
//! at the tree path (a link among them) is refused ahead of the batch, since git would follow a link and move a
//! tree from outside the roots.
//!
//! Options:
//! - `--manifest-dir <abs>`: the folder holding `<ticket>.jsonl`; the state rule and the entry list read it.
//! - `--lanes-dir <abs>`: the lanes dir the state rule reads.
//! - `--config <file>`: the config the lane verbs read.
//! - `--log <abs>`: the event log the state rule reads and the `quarantined` events go to; it must resolve
//!   outside the roots.
//! - `--quarantine-dir <abs>`: the folder that holds the `<ticket>/` shelf; the `@recover/` folder of
//!   `harness recover --apply` sits beside it.
//! - `--workspace-root <abs>`: the folder the journal source and the event `from` are taken against.
//! - `--repo <token>`: the `repo` field of the `quarantined` event.
//! - `--ts-ms <n>`: the stamp of the batch name, the events and the remove lines; the wall clock in ms when not
//!   given.
//!
//! Order of one run. (1) parse. (2) The state through `recover::recover_at`: a state other than `inactive` is
//! exit 1 (`reap refused state=<s>`), so a live process, a held or parked lane, a torn tail and a corrupt line
//! stop reap ahead of the entry list. (3) The entry list: a manifest that cannot be read, or does not read clean,
//! is exit 2. (4) The sweep's placement fences (exit 2), for the listed paths and the listed work trees alike, and
//! the device fence (exit 3). (5) The journal read: the `r-` batches of the shelf are read back
//! (`settle_journals`), so what a stopped run left between an intent line and its event is settled ahead of the
//! chains and the absent rule sees the result. (6) The parent chain of the items, opened folder by folder with
//! no link follow; a link or a non-folder in a chain is exit 3 and no batch is made, and so is a non-folder at a
//! listed work tree path. (7) One `r-` batch, minted when at least one item is to move; the sweep's reconcile
//! skips the `r-` name (it reads `b-` names alone). (8) Per item, deepest listed path ahead, ties in byte order
//! of the path: the state again, the chain again, for a work tree its path again (a no-follow stat matched
//! against the (dev, ino) the plan step recorded), the journal intent, the item-name check, the rename relative
//! to the verified parent handle (a work tree: ONE `git worktree move` call to the item's name), the `quarantined`
//! event with reason `orphan`, the remove line. (9) The cross-offs: the state again, then one remove line per
//! entry.
//!
//! Known limits. The state is read again ahead of a move and ahead of a cross-off remove line, so a claim that
//! lands between a re-check and its act is not seen; a claim lost in a crash reads `lane=none`. Overlapping reaps of
//! one ticket take no lock: nothing is lost on disk, but an item in flight can get two `quarantined` events and the
//! other run may stop with exit 3 (a lock is a later ticket's call). A run that stops between an
//! intent line and its event is finished by the next run's journal read: an item on the shelf with no event gets
//! its event and then its remove line from the absent rule; an intent with no item moves in a fresh batch, or is
//! crossed with no event when its path is gone too (an item taken off the shelf by hand reads the same, and its
//! event is not written). A source and an item both present is exit 3: a hand fix. A path that vanishes between
//! its intent line and its rename stops the run with exit 3 and leaves an intent with no item. The entry is
//! stat-ed by its full path right after its chain was opened and matched, and std has no dirfd-relative stat: a
//! same-user swap of a chain folder in that gap can misreport the entry as present or absent, but the move
//! itself goes through the verified parent handle, so nothing outside the roots can be carried off (a work tree is
//! the exception: git takes its path; a non-folder at that path is refused ahead of the batch, p2c-reap-b2c). A
//! tree that git refuses to move (locked, a plain folder with no `.git`, a main work tree, a tree holding submodules)
//! stops reap with exit 3 and the tree in place: the items ahead of it stay moved and its intent line has no item.
//! A same-user swap of the tree path between the re-check of step (8) and the git call is followed by git; one
//! that lands ahead of that re-check is exit 3 with no intent line for the tree. A folder made at the item name
//! after the item-name check makes git move the tree INTO it. An unlisted linked tree nested inside the tree
//! moves with it, and its git record goes stale. A crash inside `git worktree move`, after its rename and ahead
//! of git rewriting its own record, leaves the shelved tree with a stale git record; a hand `git worktree
//! repair` fixes it and is outside reap.

use super::{
    append_intent, dir_arg_ok, err2, err3, from_rel, num_ok, open_dir_no_follow, parse_intent_shape, quarantined_tos,
    real_device, rename_verified, resolve_base_dir, unhex, usage_err, verified_parent, Stop, MAX_BATCH_SEQ,
};
use crate::events::{self, token_ok, Field, Kind, Record};
use crate::manifest::{self, Class, Op, Target};
use crate::recover::{self, State};
use std::ffi::OsString;
use std::fs::{self, File};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const FLAGS: [&str; 8] =
    ["--manifest-dir", "--lanes-dir", "--config", "--log", "--quarantine-dir", "--workspace-root", "--repo", "--ts-ms"];
/// The places in `FLAGS` whose value is an absolute path with no `..` component.
const PATH_FLAGS: [usize; 5] = [0, 1, 3, 4, 5];
/// The reason of the journal intent lines and of the `quarantined` events reap writes, and the one reason its
/// journal reader takes.
const REASON: &str = "orphan";
/// The stderr line of a run stopped by the `reap_with_halt` seam.
const HALTED: &str = "harness: error: reap halted at a test seam";

/// One parsed `quarantine reap` command line. The values are checked for shape here; folders and files are
/// examined when the verb runs.
pub struct ReapArgs {
    pub ticket: String,
    pub manifest_dir: PathBuf,
    pub lanes_dir: PathBuf,
    pub config: String,
    pub log: PathBuf,
    pub quarantine_dir: PathBuf,
    pub workspace_root: PathBuf,
    pub repo: String,
    pub ts_ms: u64,
}

/// The points where a test step runs (a library test seam; no product caller).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Point {
    /// After the state read of step (2), ahead of the entry list of step (3).
    AfterState,
    /// At the start of one item to move (its 0-based place in the move order), ahead of its state re-check.
    Item(usize),
    /// After the journal intent line of one item to move (its 0-based place in the move order).
    Intent(usize),
    /// After the move of one item to move (its 0-based place in the move order).
    Move(usize),
    /// After the `quarantined` event of one item to move (its 0-based place in the move order), ahead of its
    /// remove line.
    Event(usize),
    /// Ahead of one cross-off remove line (its 0-based place in the cross-off order).
    Cross(usize),
}

/// One canonical root with the identity its folder had when it was validated.
struct Root {
    path: PathBuf,
    dev: u64,
    ino: u64,
}

/// One listed path of a class reap moves.
struct Item {
    id: String,
    path: PathBuf,
    /// The listed path relative to the canonical workspace root, raw bytes (the journal holds them hex-encoded).
    rel: Vec<u8>,
    name: OsString,
    /// The root and the folders between it and the item's parent, with the (dev, ino) of the open handles.
    chain: Vec<(PathBuf, u64, u64)>,
    absent: bool,
    /// A listed `worktree` entry: moved by `git worktree move`, not by a rename.
    tree: bool,
    /// The (dev, ino) of a listed work tree's folder, read by the plan step's stat; `None` for the other items
    /// and for an absent entry.
    ident: Option<(u64, u64)>,
}

/// Parse the argument list that follows `reap` (no filesystem access). The sweep's `--role` and `--model` are
/// not options here: the event holds ticket, repo, from, to and reason.
pub fn parse_reap(a: &[String]) -> Result<ReapArgs, Stop> {
    let mut ticket: Option<&str> = None;
    let mut v: [Option<&str>; 8] = [None; 8];
    let mut it = a.iter();
    while let Some(arg) = it.next() {
        if let Some(i) = FLAGS.iter().position(|f| *f == arg.as_str()) {
            let val = it.next().ok_or_else(|| usage_err("an option is missing its value"))?;
            if v[i].replace(val.as_str()).is_some() {
                return Err(usage_err("an option was given twice"));
            }
        } else if arg.starts_with("--") {
            return Err(usage_err("unknown option"));
        } else if ticket.replace(arg.as_str()).is_some() {
            return Err(usage_err("more than one ticket given"));
        }
    }
    let need = |i: usize| v[i].ok_or_else(|| usage_err(&format!("{} is required", FLAGS[i])));
    let ticket = ticket.ok_or_else(|| usage_err("no ticket given"))?;
    if !token_ok(ticket) {
        return Err(usage_err("ticket must be a plain token (lowercase letters, digits, '-', '_', '.'; not empty, not '.' or '..')"));
    }
    for i in PATH_FLAGS {
        if !dir_arg_ok(need(i)?) {
            return Err(usage_err(&format!("{} must be an absolute path with no `..` component", FLAGS[i])));
        }
    }
    let repo = need(6)?;
    if !token_ok(repo) {
        return Err(usage_err("--repo must be a plain token (lowercase letters, digits, '-', '_', '.')"));
    }
    if need(2)?.is_empty() {
        return Err(usage_err("--config must not be empty"));
    }
    let ts_ms = match v[7] {
        Some(s) => {
            if !num_ok(s) {
                return Err(usage_err("--ts-ms must be a non-negative integer"));
            }
            s.parse::<u64>().map_err(|_| usage_err("--ts-ms out of range"))?
        }
        None => SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).map_err(|_| err2("the clock is before the epoch"))?,
    };
    Ok(ReapArgs {
        ticket: ticket.to_string(),
        manifest_dir: PathBuf::from(need(0)?),
        lanes_dir: PathBuf::from(need(1)?),
        config: need(2)?.to_string(),
        log: PathBuf::from(need(3)?),
        quarantine_dir: PathBuf::from(need(4)?),
        workspace_root: PathBuf::from(need(5)?),
        repo: repo.to_string(),
        ts_ms,
    })
}

/// `harness quarantine reap` with the real device probe.
pub fn reap(a: &ReapArgs) -> Result<String, Stop> {
    reap_run(a, &real_device, &|_| false)
}

/// TEST SEAM, like `sweep_with_device_probe`: the device ids come from `device_of` instead of the filesystem, so
/// the cross-device refusal runs in CI without a second file system.
pub fn reap_with_device_probe(a: &ReapArgs, device_of: &dyn Fn(&Path) -> Option<u64>) -> Result<String, Stop> {
    reap_run(a, device_of, &|_| false)
}

/// TEST SEAM (no product caller): `step` runs at the `Point`s of one run, on the production code path.
pub fn reap_with_step(a: &ReapArgs, device_of: &dyn Fn(&Path) -> Option<u64>, step: &dyn Fn(Point)) -> Result<String, Stop> {
    reap_run(a, device_of, &|p| {
        step(p);
        false
    })
}

/// TEST SEAM (no product caller): like `reap_with_step`, and the run stops with `HALTED` at the `Point` where
/// `halt` answers true, after that point's write and ahead of the next one: the model of a crash between two
/// writes of the item loop.
pub fn reap_with_halt(a: &ReapArgs, device_of: &dyn Fn(&Path) -> Option<u64>, halt: &dyn Fn(Point) -> bool) -> Result<String, Stop> {
    reap_run(a, device_of, halt)
}

fn reap_run(a: &ReapArgs, device_of: &dyn Fn(&Path) -> Option<u64>, hook: &dyn Fn(Point) -> bool) -> Result<String, Stop> {
    let at = |p: Point| if hook(p) { Err(Stop(3, HALTED.to_string())) } else { Ok(()) };
    // (2) The state rule, read through the library door; reap goes on for `inactive` alone. The reader's own
    // message is not echoed: it can hold a folder.
    let helper = Path::new(recover::KILL_HELPER);
    let state_now = || recover::recover_at(&a.ticket, &a.manifest_dir, &a.lanes_dir, &a.config, &a.log, helper);
    match state_now() {
        Ok(v) if v.state == State::Inactive => {}
        Ok(v) => return Err(Stop(1, format!("harness: error: reap refused state={}", v.state.as_str()))),
        Err(_) => {
            return Err(err2(
                "the ticket state could not be read (the lanes dir, the config, the manifest file or the log is missing or unusable); nothing was moved",
            ))
        }
    }
    let ws = resolve_base_dir("--workspace-root", &a.workspace_root)?;
    let qd = resolve_base_dir("--quarantine-dir", &a.quarantine_dir)?;
    let md = resolve_base_dir("--manifest-dir", &a.manifest_dir)?;
    at(Point::AfterState)?;
    // (3) The entry list. A damaged manifest owns nothing.
    let read = manifest::read_manifest(&md, &a.ticket)
        .map_err(|_| err2("the manifest could not be read (missing or unreadable); nothing was moved"))?;
    if !read.is_clean() {
        return Err(err2("the manifest is damaged (torn tail or corrupt); nothing was moved"));
    }
    if read.roots.is_empty() {
        return Err(err2("the manifest holds no root; nothing was moved"));
    }
    // (4) The fences, ahead of anything written: the sweep's block.
    if qd.starts_with(&md) || md.starts_with(&qd) {
        return Err(err2("the quarantine dir and the manifest dir must lie outside each other"));
    }
    let mut roots: Vec<Root> = Vec::new();
    for r in &read.roots {
        let p = Path::new(r.as_str());
        let meta = fs::symlink_metadata(p).map_err(|_| err2("a manifest root is missing; nothing was moved"))?;
        if meta.file_type().is_symlink() {
            return Err(err2("a manifest root is a symlink; nothing was moved"));
        }
        if !meta.is_dir() {
            return Err(err2("a manifest root is not a directory; nothing was moved"));
        }
        let canon = p.canonicalize().map_err(|_| err2("a manifest root cannot be resolved; nothing was moved"))?;
        if canon == ws || !canon.starts_with(&ws) {
            return Err(err2("a manifest root resolves outside the workspace root; nothing was moved"));
        }
        if qd.starts_with(&canon) || canon.starts_with(&qd) {
            return Err(err2("the quarantine dir must lie outside every root (equality counts as inside)"));
        }
        roots.push(Root { path: canon, dev: meta.dev(), ino: meta.ino() });
    }
    match manifest::resolve_for_manifest(&a.log) {
        Ok(lp) => {
            if roots.iter().any(|r| lp.starts_with(&r.path)) {
                return Err(err2("the event log must lie outside every root; nothing was moved"));
            }
        }
        Err(_) => return Err(err2("the event log path does not resolve; nothing was moved")),
    }
    // The entries, in manifest order. A worktree entry is a listed path too and keeps the place of its own entry
    // in `trees` (the fence skips that one alone, not its path; the three move classes carry `None`); process and
    // port entries are crossed off; the listed paths go through the placement fence, which runs once the worktree
    // entries are known whatever their place in the manifest.
    let mut trees: Vec<PathBuf> = Vec::new();
    let mut crossed: Vec<String> = Vec::new();
    let mut listed: Vec<(String, PathBuf, Option<usize>)> = Vec::new();
    for e in &read.live {
        match (&e.class, &e.target) {
            (Class::Worktree, Target::Path(p)) => {
                trees.push(PathBuf::from(p));
                listed.push((e.id.clone(), PathBuf::from(p), Some(trees.len() - 1)));
            }
            (Class::Process, Target::Process { .. }) | (Class::Port, Target::Port(_)) => crossed.push(e.id.clone()),
            (Class::TempDir | Class::Log | Class::Evidence, Target::Path(p)) => listed.push((e.id.clone(), PathBuf::from(p), None)),
            _ => return Err(err2("the manifest holds an entry whose class and target do not match; nothing was moved")),
        }
    }
    let mut placed: Vec<(String, PathBuf, usize, Option<usize>)> = Vec::new();
    for (id, path, own) in &listed {
        placed.push((id.clone(), path.clone(), fenced(path, &ws, &roots, &trees, *own)?, *own));
    }
    // Cross-device, ahead of the shelf: there is NO copy fallback (copy-then-delete would be a delete).
    let q_dev = device_of(&qd).ok_or_else(|| err3("the quarantine dir cannot be examined; nothing was moved"))?;
    for r in &roots {
        let dev = device_of(&r.path).ok_or_else(|| err3("a root cannot be examined; nothing was moved"))?;
        if dev != q_dev {
            return Err(err3("cross-device: a root and the quarantine dir are on different filesystems; nothing was moved"));
        }
    }
    // The shelf is examined with a no-follow stat ahead of the batch make: a link there would carry the batch,
    // journal and items out of the quarantine dir.
    let shelf = qd.join(&a.ticket);
    match fs::symlink_metadata(&shelf) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(err2("the quarantine shelf cannot be examined; nothing was moved")),
        Ok(m) if m.file_type().is_symlink() => return Err(err2("the quarantine shelf is a symlink; nothing was moved")),
        Ok(m) if !m.is_dir() => return Err(err2("the quarantine shelf is not a directory; nothing was moved")),
        Ok(_) => {}
    }
    // (5) The journal read, ahead of the chains: an item the journals settle is absent for the rule below.
    settle_journals(a, &shelf, &ws)?;
    // (6) The chains and the presence of the items, complete ahead of the batch. A listed work tree is one more
    // item through the parent chain, and a non-folder at its path is refused here (`chained`).
    let mut plan: Vec<Item> = Vec::new();
    for (id, path, root, own) in &placed {
        plan.push(chained(id, path, &roots[*root], &ws, own.is_some())?);
    }
    // Deepest listed path ahead (a link or a folder inside the tree leaves it as its own item), ties in byte
    // order of the path.
    plan.sort_by(|x, y| {
        let depth = |p: &Path| p.components().count();
        depth(&y.path).cmp(&depth(&x.path)).then_with(|| x.path.as_os_str().as_encoded_bytes().cmp(y.path.as_os_str().as_encoded_bytes()))
    });
    let moving: Vec<&Item> = plan.iter().filter(|i| !i.absent).collect();
    for it in plan.iter().filter(|i| i.absent) {
        crossed.push(it.id.clone());
    }
    // (7) One batch, minted when at least one item is to move (none when nothing moves). The handle is opened
    // with the same no-follow, non-blocking directory open as the chain.
    let mut batch_name = String::new();
    let mut batch_path = PathBuf::new();
    let mut batch: Option<File> = None;
    if !moving.is_empty() {
        let (name, path) = make_reap_batch(&shelf, a.ts_ms)?;
        batch = Some(open_dir_no_follow(&path).ok_or_else(|| err3("a quarantine batch could not be examined"))?);
        batch_name = name;
        batch_path = path;
    }
    // (8) The moves. The state and the chain are read again per item, ahead of the intent line.
    let mut moved = 0usize;
    for (n, it) in moving.iter().enumerate() {
        let item = format!("i-{}", n + 1);
        at(Point::Item(n))?;
        still_inactive(&state_now)?;
        let Some(parent) = verified_parent(&it.chain) else {
            return Err(err3("a listed path's parent chain changed mid-run; nothing was moved for it, items moved ahead of it stay moved"));
        };
        tree_same(&it.path, it.tree, it.ident)?;
        let batch = batch.as_ref().expect("a batch is minted when an item is to move");
        append_intent(&batch_path, &item, &it.rel, REASON)?;
        at(Point::Intent(n))?;
        if fs::symlink_metadata(batch_path.join(&item)).is_ok() {
            return Err(err3("a quarantine item name is already taken; nothing further was moved"));
        }
        if it.tree {
            // The tree goes to the shelf by git, so git keeps naming it: its branch and its uncommitted files stay.
            // A refused call leaves the entry listed, with an intent and no item: the next run tries it again in a
            // fresh batch (`settle_journals`).
            if move_worktree(&it.path, &batch_path, &item).is_none() {
                return Err(err3("the listed worktree could not be moved by git; nothing further was moved, items moved ahead of it stay moved"));
            }
        } else {
            rename_verified(&parent, &it.name, batch, &item)
                .map_err(|_| err3("a move failed mid-run; already-moved items stay moved"))?;
        }
        at(Point::Move(n))?;
        let from = from_rel(&a.ticket, &item, &it.rel);
        let to = format!("{}/{}/{}", a.ticket, batch_name, item);
        write_quarantined(a, &from, &to)?;
        at(Point::Event(n))?;
        manifest::apply(&md, &a.ticket, &Op::Remove { id: &it.id }, a.ts_ms)
            .map_err(|_| err3("the manifest remove line could not be written; the item is on the shelf and journalled"))?;
        moved += 1;
    }
    // (9) The cross-offs: the state again, then the remove line. No event: nothing moved.
    for (n, id) in crossed.iter().enumerate() {
        at(Point::Cross(n))?;
        still_inactive(&state_now)?;
        manifest::apply(&md, &a.ticket, &Op::Remove { id: id.as_str() }, a.ts_ms)
            .map_err(|_| err3("the manifest remove line could not be written; the run stopped"))?;
    }
    // `left` keeps its field on the line and reads 0: a listed work tree moves or is crossed off, nothing is left.
    Ok(format!("reap=done ticket={} moved={} crossed={} left=0", a.ticket, moved, crossed.len()))
}

/// The move of one listed work tree to `<batch>/<item>`: ONE `git worktree move` through the workspace git-call
/// rule (`workspace::git`: no hooks, no inherited `GIT_*` name, no stdin, stderr dropped, a failed call is
/// `None`). The call runs with the tree as its folder, and hooks and the fsmonitor command are turned off in the
/// args themselves, ahead of the subcommand: `git worktree move` reads the index, so a `core.fsmonitor` of the
/// config the tree reads (untrusted: a crashed builder could have planted it) would run a command even with
/// hooks off. The destination is the item name, whose parent is the batch folder.
fn move_worktree(tree: &Path, batch: &Path, item: &str) -> Option<()> {
    let dest = batch.join(item);
    let (tree, dest) = (tree.to_str()?, dest.to_str()?);
    crate::workspace::git(Path::new(tree), &["-c", "core.fsmonitor=false", "worktree", "move", tree, dest]).map(|_| ())
}

/// The state read again ahead of a move or a remove line: a state other than `inactive` stops reap with exit 3.
fn still_inactive(state_now: &dyn Fn() -> Result<recover::Verdict, String>) -> Result<(), Stop> {
    match state_now() {
        Ok(v) if v.state == State::Inactive => Ok(()),
        Ok(v) => Err(Stop(3, format!("harness: error: reap state changed to {}; stopped", v.state.as_str()))),
        Err(_) => Err(Stop(3, "harness: error: reap state cannot be read again; stopped".to_string())),
    }
}

/// The re-check of a listed work tree's path ahead of its intent line: the plan step's no-follow stat again, the
/// (dev, ino) matched. A link, a non-folder, NotFound, another stat error or another folder is exit 3: git
/// follows a link, and it takes the path as spelled while the other items move through the parent handle. The
/// stat and the git call are two calls, so a swap between them is followed (the head comment names it).
fn tree_same(path: &Path, tree: bool, ident: Option<(u64, u64)>) -> Result<(), Stop> {
    if !tree {
        return Ok(());
    }
    match (ident, fs::symlink_metadata(path)) {
        (Some((dev, ino)), Ok(m)) if m.is_dir() && m.dev() == dev && m.ino() == ino => Ok(()),
        _ => Err(err3("the path of a listed work tree changed mid-run (a link, a non-folder, gone or another folder); nothing was moved for it, items moved ahead of it stay moved")),
    }
}

/// One intent line of an `r-` journal of the shelf, decoded: the `to` of its event, its item, its raw source bytes
/// and its batch folder.
struct Pending {
    to: String,
    item: String,
    rel: Vec<u8>,
    batch: PathBuf,
}

/// A batch folder name of reap: `r-<digits>-<digits>-<digits>` (ts_ms, pid, seq).
fn reap_batch_name_ok(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("r-") else { return false };
    let parts: Vec<&str> = rest.split('-').collect();
    parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// The decoded source of a journal line, by segments: not empty, no leading `/`, no `.` or `..` segment, so the
/// path it names sits inside the workspace root once joined to it.
fn inside_ws(rel: &[u8]) -> bool {
    !rel.is_empty() && rel[0] != b'/' && rel.split(|b| *b == b'/').all(|seg| seg != b"." && seg != b"..")
}

/// A no-follow stat as a yes or no: `Ok` is there, NotFound is not there, another error is a stop (exit 3).
fn there(p: &Path) -> Result<bool, Stop> {
    match fs::symlink_metadata(p) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(err3("a path a journal names cannot be examined; nothing was moved")),
    }
}

fn undecidable() -> Stop {
    err3("a reap journal holds a line this reader cannot decide (wrong shape, or a reason other than `orphan`); nothing was moved")
}

/// The journal read of step (5): the `r-` batches of `<quarantine-dir>/<ticket>/` are read back and what a
/// stopped run left between an intent line and its event is settled, whole, ahead of the chains of step (6), so
/// the absent rule of that step sees the outcome.
///
/// Read. An `r-` name that is not a real folder, a `journal.jsonl` that is not a regular file or cannot be read,
/// is exit 3. A batch with no journal is skipped, and so is a final fragment with no newline: it is not parsed,
/// since the mover renames after the line was synced whole. Other names (the sweep's `b-` batches included) are
/// not looked at. A complete line is decoded with the sweep's shape (`parse_intent_shape`) and must carry reason
/// `orphan`: another reason, or one item named by two lines, is exit 3 with nothing moved and nothing written (a
/// hand fix). The event log is read whole once (`quarantined_tos`: a log it refuses is exit 3), and the lines
/// are decided ahead of the write at the end.
///
/// Decided, per line whose `to` (`<ticket>/<batch>/<item>`) is not in the log. An intent whose `to` is in the log
/// is settled and skipped. By a no-follow stat of the source (the workspace root joined with the decoded bytes)
/// and of `<batch>/<item>`:
/// - item there, source not: the move happened and its event is missing. The `quarantined` event is written
///   (`from` by `from_rel`, reason `orphan`, `ts_ms` the run's); the absent rule of step (6) then writes the
///   remove line with no second event.
/// - source there, item not: the move did not happen. Nothing is written; the entry is found again and moves in
///   a fresh batch.
/// - neither: nothing is written; the absent rule crosses the entry with no event. (The sweep's reconcile stops
///   at this case; reap's source is a listed path and a cross-off deletes nothing.)
/// - both: exit 3, nothing moved, nothing written (a hand fix).
fn settle_journals(a: &ReapArgs, shelf: &Path, ws: &Path) -> Result<(), Stop> {
    let entries = match fs::read_dir(shelf) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(err3("the quarantine shelf cannot be read; nothing was moved")),
    };
    let mut pending: Vec<Pending> = Vec::new();
    for ent in entries {
        let ent = ent.map_err(|_| err3("the quarantine shelf cannot be read; nothing was moved"))?;
        let name = ent.file_name();
        let Some(bname) = name.to_str() else { continue };
        if !reap_batch_name_ok(bname) {
            continue; // not a batch of reap's: the sweep's `b-` batches and other names are left to their readers
        }
        let batch = shelf.join(bname);
        if !ent.file_type().map_err(|_| err3("the quarantine shelf cannot be read; nothing was moved"))?.is_dir() {
            return Err(err3("an `r-` name on the quarantine shelf is not a real folder; nothing was moved"));
        }
        let journal = batch.join("journal.jsonl");
        let bytes = match fs::symlink_metadata(&journal) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue, // a batch with no journal
            Err(_) => return Err(err3("a batch journal cannot be examined; nothing was moved")),
            Ok(m) if !m.is_file() => return Err(err3("a batch journal is not a regular file; nothing was moved")),
            Ok(_) => match fs::read(&journal) {
                Ok(b) => b,
                Err(_) => return Err(err3("a batch journal cannot be read; nothing was moved")),
            },
        };
        let mut start = 0usize;
        while let Some(off) = bytes[start..].iter().position(|b| *b == b'\n') {
            let raw = &bytes[start..start + off];
            start += off + 1;
            let line = std::str::from_utf8(raw).map_err(|_| undecidable())?;
            let it = parse_intent_shape(line).map_err(|_| undecidable())?;
            if it.reason != REASON {
                return Err(undecidable());
            }
            let rel = unhex(&it.src_hex).ok_or_else(undecidable)?;
            let to = format!("{}/{}/{}", a.ticket, bname, it.item);
            if pending.iter().any(|p| p.to == to) {
                return Err(err3("a reap journal names one item twice; nothing was moved"));
            }
            pending.push(Pending { to, item: it.item, rel, batch: batch.clone() });
        }
        // a final fragment with no newline is skipped, not parsed: the mover renames after the line synced whole
    }
    if pending.is_empty() {
        return Ok(());
    }
    let tos = quarantined_tos(&a.log)?;
    let mut writes: Vec<(String, String)> = Vec::new();
    for p in &pending {
        if tos.contains(&p.to) {
            continue; // settled: the move was recorded
        }
        if !inside_ws(&p.rel) {
            return Err(err3("a reap journal source is not a path inside the workspace root; nothing was moved"));
        }
        let src = ws.join(OsString::from_vec(p.rel.clone()));
        let src_there = there(&src)?;
        let item_there = there(&p.batch.join(&p.item))?;
        match (src_there, item_there) {
            (false, true) => writes.push((from_rel(&a.ticket, &p.item, &p.rel), p.to.clone())),
            (true, false) | (false, false) => {}
            (true, true) => return Err(err3("a reap journal intent cannot be decided (source and item both present); nothing was moved")),
        }
    }
    for (from, to) in &writes {
        write_quarantined(a, from, to)?;
    }
    Ok(())
}

/// The placement fence of one listed path (exit 2): its raw text holds no `.` or `..` segment (`Path` hides an
/// interior `.`), it lies inside the workspace root and at a canonical root's spelling, it is not a root itself
/// (equal counts as inside), and it neither equals nor holds a listed worktree entry other than its own: a
/// worktree entry skips by its place in the entry list, not by its path, so two entries of one path do not hide
/// one another. Gives the place of the root that holds it. `own` is the entry's own place in `trees`.
fn fenced(path: &Path, ws: &Path, roots: &[Root], trees: &[PathBuf], own: Option<usize>) -> Result<usize, Stop> {
    if path.as_os_str().as_encoded_bytes().split(|b| *b == b'/').any(|seg| seg == b"." || seg == b"..") {
        return Err(err2("a listed path holds a `..` or `.` component; nothing was moved"));
    }
    if !path.starts_with(ws) {
        return Err(err2("a listed path lies outside the workspace root; nothing was moved"));
    }
    let Some(place) = roots.iter().position(|r| path.starts_with(r.path.as_path())) else {
        return Err(err2("a listed path does not resolve inside a root; nothing was moved"));
    };
    if path == roots[place].path {
        return Err(err2("a listed entry is a root itself (equal counts as inside); nothing was moved"));
    }
    if trees.iter().enumerate().any(|(i, t)| Some(i) != own && (path == t.as_path() || t.starts_with(path))) {
        return Err(err2("a listed entry equals or holds a listed worktree entry; nothing was moved"));
    }
    Ok(place)
}

/// The parent chain of one listed path, from its root down to its parent: one no-follow, non-blocking open per
/// folder, the handle's (dev, ino) recorded. A link, a non-folder or an unreadable folder in the chain is exit 3
/// (nothing is moved and no batch is made at this step); a folder of the chain that is not there means the entry
/// is not there. Then the entry itself: a no-follow stat of its full path, taken right after its chain was
/// opened and matched. NotFound is absent (the entry is crossed off); another stat error is exit 3. A listed work
/// tree (`tree`) whose path is no folder is exit 3 at that stat, ahead of the batch: git follows a link at the tree
/// path, and a tree it cannot move fails after the items ahead of it moved, so a non-folder there is stopped ahead
/// of the git call. For a tree the stat's (dev, ino) is recorded on the item, for the re-check of step (8).
fn chained(id: &str, path: &Path, root: &Root, ws: &Path, tree: bool) -> Result<Item, Stop> {
    let not_folder = || err3("a parent of a listed path is not a real folder (a link or a non-folder); nothing was moved");
    let gone = |chain: Vec<(PathBuf, u64, u64)>| Item {
        id: id.to_string(),
        path: path.to_path_buf(),
        rel: Vec::new(),
        name: OsString::new(),
        chain,
        absent: true,
        tree: false,
        ident: None,
    };
    let mut chain: Vec<(PathBuf, u64, u64)> = Vec::new();
    let mut cur = root.path.clone();
    let opened = open_dir_no_follow(&cur).ok_or_else(|| err3("a manifest root cannot be examined; nothing was moved"))?;
    let m = opened.metadata().map_err(|_| err3("a manifest root cannot be examined; nothing was moved"))?;
    if !m.is_dir() || m.dev() != root.dev || m.ino() != root.ino {
        return Err(err3("a manifest root cannot be examined; nothing was moved"));
    }
    chain.push((cur.clone(), root.dev, root.ino));
    let inner = path.parent().expect("the fence refused a root as an entry").strip_prefix(&root.path).expect("the fence placed the path inside the root");
    for c in inner.components() {
        let Component::Normal(name) = c else { return Err(not_folder()) };
        cur.push(name);
        let Some(f) = open_dir_no_follow(&cur) else {
            return match fs::symlink_metadata(&cur) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(gone(chain)),
                _ => Err(not_folder()),
            };
        };
        let m = f.metadata().map_err(|_| not_folder())?;
        if !m.is_dir() {
            return Err(not_folder());
        }
        chain.push((cur.clone(), m.dev(), m.ino()));
    }
    let (absent, ident) = match fs::symlink_metadata(path) {
        Ok(m) => {
            if tree && !m.is_dir() {
                return Err(err3("the path of a listed work tree is not a folder (a link, a file or another non-folder); nothing was moved"));
            }
            (false, tree.then(|| (m.dev(), m.ino())))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (true, None),
        Err(_) => return Err(err3("a listed path cannot be examined; nothing was moved")),
    };
    let name = path.file_name().expect("the fence refused a root as an entry").to_os_string();
    let rel = path.strip_prefix(ws).expect("the fence placed the path inside the workspace root").as_os_str().as_encoded_bytes().to_vec();
    Ok(Item { id: id.to_string(), path: path.to_path_buf(), rel, name, chain, absent, tree, ident })
}

/// Mint one fresh batch directory `<shelf>/r-<ts_ms>-<pid>-<seq>` with an EXCLUSIVE create (exists → next seq,
/// a name is not reused) at mode 0700; the shelf is made when missing.
fn make_reap_batch(shelf: &Path, ts_ms: u64) -> Result<(String, PathBuf), Stop> {
    let mut b = fs::DirBuilder::new();
    b.recursive(true).mode(0o700);
    b.create(shelf).map_err(|_| err3("the quarantine shelf could not be made"))?;
    for seq in 0..MAX_BATCH_SEQ {
        let name = format!("r-{}-{}-{}", ts_ms, std::process::id(), seq);
        let dir = shelf.join(&name);
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => return Ok((name, dir)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(err3("a quarantine batch could not be created")),
        }
    }
    Err(err3("a quarantine batch could not be created"))
}

/// One `quarantined` event through the library record writer, written AFTER the move it
/// describes. A failure here is a stop (exit 3) with the item on the shelf and journalled.
fn write_quarantined(a: &ReapArgs, from: &str, to: &str) -> Result<(), Stop> {
    let rec = Record::build(
        Kind::Quarantined,
        a.ts_ms,
        &[
            ("ticket", Field::Str(a.ticket.clone())),
            ("repo", Field::Str(a.repo.clone())),
            ("from", Field::Str(from.to_string())),
            ("to", Field::Str(to.to_string())),
            ("reason", Field::Str(REASON.to_string())),
        ],
    )
    .map_err(|_| err3("the quarantined event could not be built; the item is on the shelf and journalled"))?;
    let root = a.log.parent().unwrap_or(Path::new("."));
    events::append_record(root, &a.log, &rec)
        .map_err(|_| err3("the quarantined event could not be written; the item is on the shelf and journalled"))
}
