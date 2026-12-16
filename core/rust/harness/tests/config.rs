//! Process-level tests for `harness config check` (PRE-5c). Every check runs the real binary as a child process, with scratch files
//! and scratch repos under the system temp folder. The config source is set only on the child (`.env`, `.env_remove`); this file never reads one.
//! Each refusal has a planted failing twin: the same run with one thing changed that a wrong implementation would get wrong.
#![cfg(unix)]
use harness::config::{Config, DESIGN_TIER_KEY, INBOX_KEY, KEYS, MIN_FREE_GB_KEY, PATTERN_THRESHOLD_KEY};
use harness::repo_id::RepoId;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_harness");
const EXAMPLE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../config/harness.example.yaml");
const MAX: usize = 1024 * 1024;
/// A recognizable synthetic string: no refusal may carry it.
const MARK: &str = "0xA1";
const FOLDER: &str = "/synthetic-folder-0xA1";
static SEQ: AtomicUsize = AtomicUsize::new(0);

struct Tmp(PathBuf);

impl Tmp {
    fn new() -> Tmp {
        let root = std::env::temp_dir();
        let p = root.join(format!("hcfg-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::SeqCst)));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        let p = p.canonicalize().unwrap();
        // AC 9: scratch lives under the system temp folder, never beside the checkout.
        assert!(p.starts_with(root.canonicalize().unwrap()), "scratch must be under the temp folder");
        Tmp(p)
    }

    fn file(&self, name: &str, body: impl AsRef<[u8]>) -> PathBuf {
        let f = self.0.join(name);
        fs::write(&f, body).unwrap();
        f
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Run the binary. `env` is the value of the config variable on the child only (`None` = removed from the child).
fn run(args: &[&str], env: Option<&str>, cwd: Option<&Path>) -> Output {
    let mut c = Command::new(BIN);
    c.args(args).stdin(Stdio::null()).env_remove("HARNESS_CONFIG");
    if let Some(v) = env {
        c.env("HARNESS_CONFIG", v);
    }
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    c.output().unwrap()
}

fn check(file: &Path, extra: &[&str]) -> Output {
    let f = file.to_str().unwrap();
    let mut a = vec!["config", "check", "--config", f];
    a.extend_from_slice(extra);
    run(&a, None, None)
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn code(o: &Output) -> i32 {
    o.status.code().unwrap()
}

/// True when `needle` appears in stdout or stderr. The tests check this helper against a known-leaking string first.
fn leaks(o: &Output, needle: &str) -> bool {
    out(o).contains(needle) || err(o).contains(needle)
}

/// A full valid config. `repos` is the body of the `repos` section; `s_tokens` is the value planted on one budget key.
fn make(repos: &str, s_tokens: &str) -> String {
    format!(
        "repos:\n{repos}\nbudgets:\n  s_wall_seconds: 1\n  s_tokens: {s_tokens}\n  m_wall_seconds: 1\n  m_tokens: 1\n  l_wall_seconds: 1\n  l_tokens: 1\n\nshadow:\n  p1a_cap: 5\n  p4a_cap: 10\n  d2a_cap: 20\n  p7_cap: 10\n  p1a_token_budget: 1\n  p4a_token_budget: 1\n  d2a_token_budget: 1\n  p7_token_budget: 1\n\nlanes:\n  count: 4\n\nfriction:\n  inbox: /synthetic-inbox.jsonl\n\nfactory:\n  design_tier: T3\n"
    )
}

fn valid() -> String {
    make("", "1")
}

/// A config with distinct planted budget pairs per size.
fn budgets(s: (u64, u64), m: (u64, u64), l: (u64, u64)) -> String {
    format!(
        "repos:\n\nbudgets:\n  s_wall_seconds: {}\n  s_tokens: {}\n  m_wall_seconds: {}\n  m_tokens: {}\n  l_wall_seconds: {}\n  l_tokens: {}\n\nshadow:\n  p1a_cap: 5\n  p4a_cap: 10\n  d2a_cap: 20\n  p7_cap: 10\n  p1a_token_budget: 1\n  p4a_token_budget: 1\n  d2a_token_budget: 1\n  p7_token_budget: 1\n\nlanes:\n  count: 4\n\nfriction:\n  inbox: /synthetic-inbox.jsonl\n\nfactory:\n  design_tier: T3\n",
        s.0, s.1, m.0, m.1, l.0, l.1
    )
}

/// 1-based number of the first line containing `needle`.
fn line_of(text: &str, needle: &str) -> usize {
    text.split('\n').position(|l| l.contains(needle)).expect("planted line") + 1
}

fn refused_clean(o: &Output) {
    assert_eq!(code(o), 2, "stderr: {}", err(o));
    assert!(out(o).is_empty(), "stdout must be empty when erroring: {}", out(o));
}

// ---- AC 1: the public example loads, and only as placeholders ----

#[test]
fn the_public_example_loads_with_no_repos() {
    let o = run(&["config", "check", "--config", EXAMPLE], None, None);
    assert_eq!(code(&o), 0, "stderr: {}", err(&o));
    assert_eq!(out(&o), "config ok repos=0 shadow=ok\n");
}

#[test]
fn a_copy_of_the_example_with_a_required_key_deleted_is_refused_by_name() {
    let t = Tmp::new();
    let text = fs::read_to_string(EXAMPLE).unwrap();
    let cut: String = text.lines().filter(|l| !l.contains("p7_cap")).map(|l| format!("{l}\n")).collect();
    let o = check(&t.file("cut.yaml", cut), &[]);
    refused_clean(&o);
    assert!(err(&o).contains("p7_cap"), "{}", err(&o));
}

// ---- AC 2: no config configured is a refusal, not a default ----

#[test]
fn no_flag_and_no_variable_is_a_refusal_and_a_valid_flag_is_not() {
    let t = Tmp::new();
    let good = t.file("ok.yaml", valid());
    let o = run(&["config", "check"], None, None);
    refused_clean(&o);
    assert!(err(&o).contains("no config configured"), "{}", err(&o));
    // Twin: the same command with a valid --config loads.
    let o = run(&["config", "check", "--config", good.to_str().unwrap()], None, None);
    assert_eq!(code(&o), 0);
}

#[test]
fn an_empty_flag_does_not_fall_back_to_the_variable() {
    let t = Tmp::new();
    let good = t.file("ok.yaml", valid());
    let o = run(&["config", "check", "--config", ""], Some(good.to_str().unwrap()), None);
    refused_clean(&o);
    // The empty-source guard is pinned by its own message: the loader would also refuse "", with a different one.
    assert!(err(&o).contains("config source is empty"), "{}", err(&o));
    // Twin: the variable alone loads, and the flag wins over a bad variable.
    assert_eq!(code(&run(&["config", "check"], Some(good.to_str().unwrap()), None)), 0);
    let o = run(&["config", "check", "--config", good.to_str().unwrap()], Some("/no/such/file"), None);
    assert_eq!(code(&o), 0, "the flag must win: {}", err(&o));
}

#[test]
fn an_empty_variable_does_not_fall_back_to_the_example() {
    // The example is reachable from the child's current folder; an empty variable must still refuse.
    let beside = Path::new(EXAMPLE).parent().unwrap();
    let o = run(&["config", "check"], Some(""), Some(beside));
    refused_clean(&o);
    assert!(err(&o).contains("config source is empty"), "{}", err(&o));
}

#[test]
fn a_bad_size_is_exit_two_even_when_the_repo_is_unmapped() {
    let t = Tmp::new();
    let f = t.file("ok.yaml", valid());
    // Bad size + unmapped repo: a command-line error, exit 2, nothing on stdout.
    refused_clean(&check(&f, &["--repo", "c", "--budget", "XL"]));
    refused_clean(&check(&f, &["--budget", "XL", "--repo", "c"]));
    // Twin: a good size + the same unmapped repo is the lookup refusal, exit 1.
    let o = check(&f, &["--repo", "c", "--budget", "S"]);
    assert_eq!(code(&o), 1);
    assert!(out(&o).is_empty());
}

// ---- AC 3: bad files are refused ----

#[test]
fn bad_files_are_refused_and_a_file_of_exactly_one_mebibyte_loads() {
    let t = Tmp::new();
    refused_clean(&check(&t.0.join("missing.yaml"), &[]));
    refused_clean(&check(&t.0, &[]));
    refused_clean(&check(&t.file("empty.yaml", ""), &[]));
    refused_clean(&check(&t.file("bin.yaml", [0xffu8, 0xfe, 0x00, 0x80]), &[]));
    let base = valid();
    let pad = |total: usize| {
        let fill = total - base.len();
        format!("{base}#{}\n", "x".repeat(fill - 2))
    };
    let over = pad(MAX + 1);
    assert_eq!(over.len(), MAX + 1);
    refused_clean(&check(&t.file("over.yaml", over), &[]));
    // Twin: exactly 1 MiB of valid content loads (the cap is exact, not off by one).
    let exact = pad(MAX);
    assert_eq!(exact.len(), MAX);
    let o = check(&t.file("exact.yaml", exact), &[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
}

// ---- AC 4 and 6: malformed content is refused, names the key, never echoes the value ----

#[test]
fn the_not_echoed_helper_catches_a_leak() {
    let t = Tmp::new();
    let o = check(&t.file("ok.yaml", valid()), &[]);
    assert!(!leaks(&o, MARK));
    let leaking = Command::new("/bin/sh").args(["-c", &format!("echo {MARK}")]).output().unwrap();
    assert!(leaks(&leaking, MARK));
}

#[test]
fn malformed_content_is_refused_names_the_key_and_the_line_and_never_echoes_the_value() {
    let t = Tmp::new();
    let ctl = format!("  a: {FOLDER}\u{1}x");
    // (label, config text, text that stderr must carry)
    let mut cases: Vec<(&str, String, &str)> = vec![
        ("dot-dot", make(&format!("  a: {FOLDER}/.."), "1"), "repo `a`"),
        ("comment", make(&format!("  a: {FOLDER} #y"), "1"), "key `a`"),
        ("trailing space", make(&format!("  a: {FOLDER} "), "1"), "key `a`"),
        ("colon space", make(&format!("  a: {FOLDER}: y"), "1"), "key `a`"),
        ("inner quote", make(&format!("  a: {FOLDER}\"y"), "1"), "key `a`"),
        ("relative", make("  a: synthetic-folder-0xA1", "1"), "repo `a`"),
        ("tilde", make(&format!("  a: ~{FOLDER}"), "1"), "repo `a`"),
        ("control byte", make(&ctl, "1"), "repo `a`"),
        ("trailing slash", make(&format!("  a: {FOLDER}/"), "1"), "repo `a`"),
        ("duplicate id", make(&format!("  a: {FOLDER}\n  a: {FOLDER}-2"), "1"), "repo `a`"),
        ("duplicate folder", make(&format!("  a: {FOLDER}\n  b: {FOLDER}"), "1"), "repo `b`"),
        ("upper-case id", make(&format!("  Repo: {FOLDER}"), "1"), "repo_id"),
        ("slash id", make(&format!("  a/b: {FOLDER}"), "1"), "repo_id"),
        ("dot-dot id", make(&format!("  ../x: {FOLDER}"), "1"), "repo_id"),
        ("empty id", make(&format!("  : {FOLDER}"), "1"), "repo_id"),
        ("not a number", make("", MARK), "key `s_tokens`"),
        ("zero", make("", "0"), "key `s_tokens`"),
        ("negative", make("", "-1"), "key `s_tokens`"),
        ("fraction", make("", "1.5"), "key `s_tokens`"),
        ("leading zero", make("", "007"), "key `s_tokens`"),
        ("sixteen digits", make("", "1234567890123456"), "key `s_tokens`"),
        ("empty value", make("", "").replace("s_tokens: \n", "s_tokens:\n"), "key `s_tokens`"),
        ("flow map", make("", "{a: 0xA1}"), "key `s_tokens`"),
        ("flow list", make("", "[0xA1]"), "key `s_tokens`"),
        ("anchor", make("", "&0xA1"), "key `s_tokens`"),
        ("alias", make("", "*0xA1"), "key `s_tokens`"),
        ("block", make("", "|0xA1"), "key `s_tokens`"),
        ("fold", make("", ">0xA1"), "key `s_tokens`"),
        ("trailing text", make("", "1 0xA1"), "key `s_tokens`"),
        ("tab", make("", "1").replace("  s_tokens: 1", "\ts_tokens: 1"), "section `budgets`"),
        ("unknown key", make("", "1").replace("  p7_cap: 10", "  p7_cap: 10\n  zz_unknown: 3"), "key `zz_unknown`"),
        ("duplicate key", make("", "1").replace("  s_tokens: 1", "  s_tokens: 1\n  s_tokens: 2"), "key `s_tokens`"),
        ("unknown section", format!("{}other:\n  q: 1\n", valid()), "section `other`"),
        ("duplicate section", format!("{}budgets:\n", valid()), "section `budgets`"),
        ("multi-document", format!("---\n{}", valid()), "section"),
    ];
    // A key name that is not a plain name is never echoed either.
    cases.push(("odd key name", make("", "1").replace("  p7_cap: 10", "  p7_cap: 10\n  Zz0xA1: 3"), "key `key`"));
    for (label, text, want) in &cases {
        let o = check(&t.file("bad.yaml", text), &[]);
        refused_clean(&o);
        let e = err(&o);
        assert!(e.contains(want), "{label}: stderr should name {want:?}, got {e:?}");
        assert!(e.contains("line "), "{label}: stderr should carry a line number: {e:?}");
        // The planted value (and the folder it sits in) must not appear in either stream.
        for secret in [MARK, "synthetic-folder", "1234567890123456", "007"] {
            if text.contains(secret) {
                assert!(!leaks(&o, secret), "{label}: leaked {secret:?}: {e:?}");
            }
        }
    }
    // The line number is the planted line.
    let text = make("", "0");
    let o = check(&t.file("bad.yaml", &text), &[]);
    assert!(err(&o).contains(&format!("line {}:", line_of(&text, "s_tokens"))), "{}", err(&o));
}

#[test]
fn a_missing_key_or_section_is_refused_by_name() {
    let t = Tmp::new();
    let no_key: String = valid().lines().filter(|l| !l.contains("m_tokens")).map(|l| format!("{l}\n")).collect();
    let o = check(&t.file("a.yaml", no_key), &[]);
    refused_clean(&o);
    assert!(err(&o).contains("m_tokens"), "{}", err(&o));
    let cut = valid();
    let no_section = &cut[..cut.find("shadow:").unwrap()];
    let o = check(&t.file("b.yaml", no_section), &[]);
    refused_clean(&o);
    assert!(err(&o).contains("shadow"), "{}", err(&o));
}

// ---- AC 2 (part A): the required `lanes` section and its `count` key ----

#[test]
fn the_lanes_section_is_required_and_count_is_a_positive_whole_number() {
    let t = Tmp::new();
    // no lanes section at all: refused naming the section
    let no_lanes: String = valid().lines().filter(|l| !l.starts_with("lanes") && *l != "  count: 4").map(|l| format!("{l}\n")).collect();
    let o = check(&t.file("no_lanes.yaml", no_lanes), &[]);
    refused_clean(&o);
    assert!(err(&o).contains("lanes"), "{}", err(&o));
    // count 0, a leading zero and a non-number: refused naming the section and the key
    for (label, bad) in [("zero", "0"), ("leading zero", "04"), ("word", "four")] {
        let o = check(&t.file("bad.yaml", valid().replace("count: 4", &format!("count: {bad}"))), &[]);
        refused_clean(&o);
        assert!(err(&o).contains("lanes") && err(&o).contains("count"), "{label}: {}", err(&o));
    }
    // the twin loads: another legal count, read from the file
    let o = check(&t.file("nine.yaml", valid().replace("count: 4", "count: 9")), &[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    let cfg = Config::parse(&valid().replace("count: 4", "count: 9")).unwrap();
    assert_eq!(cfg.lane_count(), 9);
    assert_eq!(Config::parse(&valid()).unwrap().lane_count(), 4);
    // an extra key under lanes is refused
    let o = check(&t.file("extra.yaml", valid().replace("  count: 4", "  count: 4\n  extra: 1")), &[]);
    refused_clean(&o);
    assert!(err(&o).contains("unknown key"), "{}", err(&o));
}

#[test]
fn min_free_gb_is_optional_shape_checked_and_read() {
    // absent: no floor
    assert_eq!(Config::parse(&valid()).unwrap().min_free_gb(), None);
    // present: read from the text, not compiled in
    let with = |v: &str| valid().replace("  count: 4", &format!("  count: 4\n  min_free_gb: {v}"));
    assert_eq!(Config::parse(&with("50")).unwrap().min_free_gb(), Some(50));
    // 0, a negative, a fraction, a 16-digit number, a quoted value: refused naming the section and the key, not the value
    for bad in ["0", "-1", "1.5", "1234567890123456", "\"50\""] {
        let e = Config::parse(&with(bad)).unwrap_err();
        assert!(e.contains("`lanes`") && e.contains("`min_free_gb`"), "{bad}: {e}");
        assert!(!e.contains(bad), "{bad}: the refusal carried the value: {e}");
    }
    // a repeated key is refused as a duplicate, naming the section and the key
    let e = Config::parse(&valid().replace("  count: 4", "  count: 4\n  min_free_gb: 50\n  min_free_gb: 7")).unwrap_err();
    assert!(e.contains("`lanes`") && e.contains("`min_free_gb`") && e.contains("duplicate key"), "{e}");
}

#[test]
fn two_different_absolute_folders_load_as_the_twin_of_the_map_rules() {
    let t = Tmp::new();
    let o = check(&t.file("ok.yaml", make("  a: /x\n  b: /y", "1")), &[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(out(&o), "config ok repos=2 shadow=ok\n");
    // Twin of the plain-value rows: the same line without the comment loads.
    assert_eq!(code(&check(&t.file("ok2.yaml", make("  a: /x", "1")), &[])), 0);
}

// ---- AC 5: the map resolves each id to its own folder, from the config only ----

#[test]
fn the_map_resolves_each_id_to_its_own_folder_from_the_config_only() {
    let t = Tmp::new();
    let repo_a = t.0.join("scratch-a");
    let repo_b = t.0.join("scratch-b");
    let not_c = t.0.join("c");
    for d in [&repo_a, &repo_b, &not_c] {
        fs::create_dir_all(d).unwrap();
    }
    let (a, b) = (repo_a.to_str().unwrap(), repo_b.to_str().unwrap());
    let text = make(&format!("  a: {a}\n  b: {b}"), "1");
    // Library: each id gets its own planted path (not a constant, not the first entry).
    let cfg = Config::parse(&text).unwrap();
    assert_eq!(cfg.repo_dir(&RepoId::parse("a").unwrap()), Some(a));
    assert_eq!(cfg.repo_dir(&RepoId::parse("b").unwrap()), Some(b));
    assert_eq!(cfg.repo_dir(&RepoId::parse("c").unwrap()), None);
    // CLI.
    let f = t.file("map.yaml", &text);
    for (id, want) in [("a", "repo_id=a mapped"), ("b", "repo_id=b mapped")] {
        let o = check(&f, &["--repo", id]);
        assert_eq!(code(&o), 0, "{}", err(&o));
        assert_eq!(out(&o), format!("config ok repos=2 shadow=ok\n{want}\n"));
        assert!(!leaks(&o, a) && !leaks(&o, b), "a folder was printed");
    }
    // An id that is not mapped: exit 1, stdout empty, stderr names the id, no folder.
    let o = check(&f, &["--repo", "c"]);
    assert_eq!(code(&o), 1);
    assert!(out(&o).is_empty());
    assert!(err(&o).contains('c') && err(&o).contains("repo_id"), "{}", err(&o));
    assert!(!leaks(&o, a) && !leaks(&o, b));
    // The current folder is named like the missing id: still exit 1 (the map is the only source).
    let o = run(&["config", "check", "--config", f.to_str().unwrap(), "--repo", "c"], None, Some(&not_c));
    assert_eq!(code(&o), 1);
    assert!(out(&o).is_empty());
    // Twin: the same id mapped in the file loads, whatever the current folder is.
    let o = check(&t.file("map2.yaml", make(&format!("  c: {a}"), "1")), &["--repo", "c"]);
    assert_eq!(code(&o), 0);
}

// ---- AC 7: budgets come from the file, read again on every run ----

#[test]
fn a_budget_edit_shows_on_the_next_run_with_no_code_change() {
    let t = Tmp::new();
    let f = t.0.join("b.yaml");
    fs::write(&f, budgets((111, 222), (555, 666), (777, 888))).unwrap();
    let want = |s: &str, w: u64, tk: u64| format!("config ok repos=0 shadow=ok\nbudget size={s} wall_seconds={w} tokens={tk}\n");
    let o = check(&f, &["--budget", "S"]);
    assert_eq!(out(&o), want("S", 111, 222), "{}", err(&o));
    // Edit the file; the same binary reads the new numbers (a compiled-in pair would print the old ones).
    fs::write(&f, budgets((333, 444), (555, 666), (777, 888))).unwrap();
    let o = check(&f, &["--budget", "S"]);
    assert_eq!(out(&o), want("S", 333, 444));
    // M and L read their own keys.
    assert_eq!(out(&check(&f, &["--budget", "M"])), want("M", 555, 666));
    assert_eq!(out(&check(&f, &["--budget", "L"])), want("L", 777, 888));
    // A bad size is a command-line error, with nothing on stdout.
    for bad in ["XL", "s", "", "SM"] {
        refused_clean(&check(&f, &["--budget", bad]));
    }
}

// ---- command line ----

#[test]
fn a_bad_command_line_is_exit_two_with_nothing_on_stdout() {
    let t = Tmp::new();
    let f = t.file("ok.yaml", valid());
    let f = f.to_str().unwrap();
    for args in [
        vec!["config"],
        vec!["config", "nope"],
        vec!["config", "check", "--config", f, "--wat"],
        vec!["config", "check", "--config", f, "--config", f],
        vec!["config", "check", "--config"],
        vec!["config", "check", "--config", f, "--repo", "Repo"],
        vec!["config", "check", "--config", f, "--repo", ""],
        vec!["config", "check", "--config", f, "--repo"],
    ] {
        refused_clean(&run(&args, None, None));
    }
    // A bad id is a command-line error (2) even when the config is missing too; it is never exit 1.
    refused_clean(&run(&["config", "check", "--repo", "Repo"], None, None));
}

// ---- AC 8: the public part holds no real data (pin) ----

/// The pin over the text of an example file. `Err` names what is wrong.
fn pin(text: &str) -> Result<(), String> {
    let mut section = "";
    let mut keys: Vec<String> = Vec::new();
    for line in text.lines() {
        let bare = line.trim_start();
        if bare.is_empty() || bare.starts_with('#') {
            continue;
        }
        if !line.starts_with(' ') {
            section = line.trim_end_matches(':');
            continue;
        }
        let (k, v) = bare.split_once(':').ok_or("entry without a colon")?;
        let v = v.trim();
        match section {
            "repos" => return Err("the example has a repo entry".to_string()),
            "budgets" if v != "1" => return Err(format!("budget {k} is not 1")),
            "shadow" => {
                let want = match k {
                    "p1a_cap" => "5",
                    "p4a_cap" | "p7_cap" => "10",
                    "d2a_cap" => "20",
                    _ => "1",
                };
                if v != want {
                    return Err(format!("shadow {k} is not {want}"));
                }
            }
            "lanes" => match (k, v) {
                ("count", "4") => {}
                ("min_free_gb", "50") => {}
                _ => return Err(format!("lanes {k} is not the shipped count 4 or floor 50")),
            },
            "friction" => match (k, v) {
                ("inbox", "/placeholder/friction-inbox.jsonl") => {}
                ("pattern_threshold", "3") => {}
                ("triage_top", "3") => {}
                _ => return Err(format!("friction {k} is not the placeholder or the shipped default 3")),
            },
            "factory" if v != "T3" => return Err(format!("factory {k} is not T3")),
            _ => {}
        }
        keys.push(format!("{section}.{k}"));
    }
    keys.sort();
    let mut want: Vec<String> = KEYS.iter().map(|k| k.to_string()).collect();
    want.push(INBOX_KEY.to_string());
    // the first optional key (ticket 192), shipped in the example at its default
    want.push(PATTERN_THRESHOLD_KEY.to_string());
    // the second optional key (ticket 3601), also shipped at its default
    want.push(harness::config::TRIAGE_TOP_KEY.to_string());
    // the third optional key (the lanes disk floor), shipped as the operator floor 50
    want.push(MIN_FREE_GB_KEY.to_string());
    want.push(DESIGN_TIER_KEY.to_string());
    want.sort();
    if keys != want {
        return Err("the key set differs from config::KEYS plus INBOX_KEY".to_string());
    }
    Ok(())
}

#[test]
fn the_public_example_is_placeholders_only_and_each_twin_breaks_the_pin() {
    let text = fs::read_to_string(EXAMPLE).unwrap();
    assert_eq!(pin(&text), Ok(()));
    let twins = [
        ("extra key", text.replace("  p7_cap: 10", "  p7_cap: 10\n  extra_key: 1")),
        ("missing key", text.replace("  p7_cap: 10\n", "")),
        ("repo entry", text.replace("repos:\n", "repos:\n  a: /x\n")),
        ("budget 2", text.replace("  s_tokens: 1", "  s_tokens: 2")),
        ("shadow token budget 2", text.replace("  p4a_token_budget: 1", "  p4a_token_budget: 2")),
        ("p1a cap 6", text.replace("  p1a_cap: 5", "  p1a_cap: 6")),
        ("lanes count 9", text.replace("  count: 4", "  count: 9")),
        ("min_free_gb 49", text.replace("  min_free_gb: 50", "  min_free_gb: 49")),
        ("missing min_free_gb", text.replace("  min_free_gb: 50\n", "")),
        ("inbox not the placeholder", text.replace("/placeholder/friction-inbox.jsonl", "/real/inbox.jsonl")),
        ("missing inbox", text.replace("\nfriction:\n  inbox: /placeholder/friction-inbox.jsonl", "")),
        ("pattern_threshold 2", text.replace("  pattern_threshold: 3", "  pattern_threshold: 2")),
        ("missing pattern_threshold", text.replace("  pattern_threshold: 3\n", "")),
        ("triage_top 2", text.replace("  triage_top: 3", "  triage_top: 2")),
        ("missing triage_top", text.replace("  triage_top: 3\n", "")),
        ("design tier t1", text.replace("  design_tier: T3", "  design_tier: T1")),
        ("missing design tier", text.replace("\nfactory:\n  design_tier: T3", "")),
    ];
    for (label, t) in &twins {
        assert_ne!(t, &text, "{label}: the twin must differ from the example");
        assert!(pin(t).is_err(), "{label}: the pin should fail");
    }
}

// ---- AC 11 (config v3): `friction.inbox` is required, fail closed ----

#[test]
fn config_v3_requires_friction_inbox() {
    let t = Tmp::new();
    // A v2 file (every v2 key present, no `friction` section) is refused naming `friction.inbox`.
    let v2: String = valid().replace("\nfriction:\n  inbox: /synthetic-inbox.jsonl\n\nfactory:\n  design_tier: T3\n", "\n");
    let o = check(&t.file("v2.yaml", v2), &[]);
    refused_clean(&o);
    assert!(err(&o).contains("friction.inbox"), "must name the key: {}", err(&o));
    // An empty friction section names the key too.
    let empty_sec = valid().replace("friction:\n  inbox: /synthetic-inbox.jsonl", "friction:");
    let o = check(&t.file("empty-sec.yaml", empty_sec), &[]);
    refused_clean(&o);
    assert!(err(&o).contains("friction.inbox"), "{}", err(&o));
    // A relative inbox path is refused naming the section and key, never the value.
    let o = check(&t.file("rel.yaml", valid().replace("/synthetic-inbox.jsonl", "relative/inbox.jsonl")), &[]);
    refused_clean(&o);
    assert!(err(&o).contains("`friction`") && err(&o).contains("`inbox`"), "{}", err(&o));
    // Twin: the same file with the key present loads, and the public example (placeholder value) loads as-is.
    assert_eq!(code(&check(&t.file("v3.yaml", valid()), &[])), 0);
    assert_eq!(code(&run(&["config", "check", "--config", EXAMPLE], None, None)), 0);
}

// ---- AC 7 (config v4, ticket 190): `factory.design_tier` is required, a tier, never a brand ----

/// A full valid config text with one planted `factory.design_tier` value; `None` leaves the whole
/// `factory` section out.
fn with_design_tier(v: Option<&str>) -> String {
    let factory = match v {
        Some(v) => format!("factory:\n  design_tier: {v}\n"),
        None => String::new(),
    };
    format!(
        "repos:\n\nbudgets:\n  s_wall_seconds: 1\n  s_tokens: 1\n  m_wall_seconds: 1\n  m_tokens: 1\n  l_wall_seconds: 1\n  l_tokens: 1\n\nshadow:\n  p1a_cap: 5\n  p4a_cap: 10\n  d2a_cap: 20\n  p7_cap: 10\n  p1a_token_budget: 1\n  p4a_token_budget: 1\n  d2a_token_budget: 1\n  p7_token_budget: 1\n\nlanes:\n  count: 4\n\nfriction:\n  inbox: /synthetic-inbox.jsonl\n\n{factory}"
    )
}

#[test]
fn design_tier_t3_loads() {
    // T3 loads, is read from the text (not compiled in), and so do T1 and T2; the check passes.
    let cfg = Config::parse(&with_design_tier(Some("T3"))).unwrap();
    assert_eq!(cfg.design_tier(), harness::fix_tier::Tier::T3);
    assert_eq!(Config::parse(&with_design_tier(Some("T1"))).unwrap().design_tier(), harness::fix_tier::Tier::T1);
    assert_eq!(Config::parse(&with_design_tier(Some("T2"))).unwrap().design_tier(), harness::fix_tier::Tier::T2);
    let t = Tmp::new();
    let o = check(&t.file("t3.yaml", with_design_tier(Some("T3"))), &[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
}

#[test]
fn design_tier_missing_refused() {
    let t = Tmp::new();
    // A v3 file (no `factory` section) is refused naming the full key, and so is an empty section.
    let o = check(&t.file("v3.yaml", with_design_tier(None)), &[]);
    refused_clean(&o);
    assert!(err(&o).contains("factory.design_tier"), "{}", err(&o));
    let empty_sec = with_design_tier(Some("T3")).replace("factory:\n  design_tier: T3", "factory:");
    let o = check(&t.file("empty.yaml", empty_sec), &[]);
    refused_clean(&o);
    assert!(err(&o).contains("factory.design_tier"), "{}", err(&o));
}

#[test]
fn design_tier_brand_refused_without_echo() {
    let t = Tmp::new();
    // A brand-shaped value (a model name, not a tier) is refused naming the section, the key and the
    // line, and never echoes the planted value.
    let planted = "synth-model-4x";
    let o = check(&t.file("brand.yaml", with_design_tier(Some(planted))), &[]);
    refused_clean(&o);
    let e = err(&o);
    assert!(e.contains("factory") && e.contains("design_tier") && e.contains("line "), "{e}");
    assert!(!e.contains(planted), "the refusal echoed the value: {e}");
    // T4 and lowercase are refused too, never echoing the value.
    for bad in ["T4", "t3"] {
        let o = check(&t.file("bad.yaml", with_design_tier(Some(bad))), &[]);
        refused_clean(&o);
        let e = err(&o);
        assert!(e.contains("factory") && e.contains("design_tier"), "{bad}: {e}");
        assert!(!e.contains(bad), "{bad}: the refusal echoed the value: {e}");
    }
    // Twin: the same file with T3 in the slot loads.
    let twin = with_design_tier(Some(planted)).replace(planted, "T3");
    let o = check(&t.file("twin.yaml", twin), &[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
}

// ---- the OPTIONAL `cleanup` section (ticket scratch-clean-clones; docs/scratch.md)

/// `valid()` plus a `cleanup` section holding `jobs_root` and `busy_minutes`; `extra` lines go inside the section.
fn with_cleanup(extra: &str) -> String {
    format!("{}\ncleanup:\n  jobs_root: /synthetic-jobs\n  busy_minutes: 120\n{extra}", valid())
}

#[test]
fn cleanup_section_is_optional_and_a_full_config_with_it_still_passes_the_check() {
    let t = Tmp::new();
    // absent: every key is `None`, and the check passes exactly as before
    assert_eq!(Config::parse(&valid()).unwrap().cleanup(), &harness::config::Cleanup::default());
    let o = check(&t.file("ok.yaml", valid()), &[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(out(&o), "config ok repos=0 shadow=ok\n");
    // present with every key: the check still passes, and each value is read from the text
    let text = with_cleanup("  quarantine_dir: /synthetic-quarantine\n  quarantine_age_days: 30\n  alarm_free_gb: 65\n  alarm_job_tmp_gb: 40\n");
    let c = Config::parse(&text).unwrap().cleanup().clone();
    assert_eq!(c.jobs_root.as_deref(), Some("/synthetic-jobs"));
    assert_eq!(c.quarantine_dir.as_deref(), Some("/synthetic-quarantine"));
    assert_eq!((c.quarantine_age_days, c.busy_minutes, c.alarm_free_gb, c.alarm_job_tmp_gb), (Some(30), Some(120), Some(65), Some(40)));
    let o = check(&t.file("cleanup.yaml", &text), &[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(out(&o), "config ok repos=0 shadow=ok\n", "the check prints the same line as without the section");
    // the ends of each range load, and a value is not compiled in
    let ends = with_cleanup("  quarantine_age_days: 365\n").replace("  busy_minutes: 120", "  busy_minutes: 1440");
    let c = Config::parse(&ends).unwrap().cleanup().clone();
    assert_eq!((c.quarantine_age_days, c.busy_minutes), (Some(365), Some(1440)));
    let low = with_cleanup("  alarm_free_gb: 1\n  alarm_job_tmp_gb: 10000\n").replace("  busy_minutes: 120", "  busy_minutes: 1").replace("  jobs_root: /synthetic-jobs", "  jobs_root: /other-jobs");
    let c = Config::parse(&low).unwrap().cleanup().clone();
    assert_eq!((c.jobs_root.as_deref(), c.busy_minutes, c.alarm_free_gb, c.alarm_job_tmp_gb), (Some("/other-jobs"), Some(1), Some(1), Some(10000)));
    assert_eq!(Config::parse(&with_cleanup("").replace("  quarantine_age_days: 30\n", "")).unwrap().cleanup().quarantine_age_days, None, "a key the file leaves out stays unset");
}

#[test]
fn cleanup_unknown_key_repeat_relative_path_and_out_of_range_each_refuse_naming_the_key_never_the_value() {
    let t = Tmp::new();
    // (label, the line planted in the section, the stderr must hold)
    let cases: Vec<(&str, String, &str)> = vec![
        ("unknown key", with_cleanup("  zz_unknown: 1\n"), "key `zz_unknown`"),
        ("unknown key holding the mark", with_cleanup(&format!("  {FOLDER}: 1\n")), "key `key`"),
        ("repeated key", with_cleanup("  busy_minutes: 30\n"), "duplicate key"),
        ("repeated path key", with_cleanup("  jobs_root: /synthetic-other\n"), "duplicate key"),
        ("repeated range key", with_cleanup("  alarm_free_gb: 70\n  alarm_free_gb: 80\n"), "duplicate key"),
        ("relative folder", with_cleanup("  quarantine_dir: synthetic-folder-0xA1\n"), "key `quarantine_dir`"),
        ("relative folder with dot-dot", with_cleanup("  quarantine_dir: /synthetic-folder-0xA1/..\n"), "key `quarantine_dir`"),
        ("a quoted folder", with_cleanup("  quarantine_dir: \"/synthetic-folder-0xA1\"\n"), "must not be quoted"),
        ("a quoted number", with_cleanup("  alarm_free_gb: \"70\"\n"), "must not be quoted"),
        ("age over 365", with_cleanup("  quarantine_age_days: 366\n"), "must be a whole number from 1 to 365"),
        ("age zero", with_cleanup("  quarantine_age_days: 0\n"), "positive whole number"),
        ("busy over 1440", with_cleanup("").replace("  busy_minutes: 120", "  busy_minutes: 1441"), "must be a whole number from 1 to 1440"),
        ("free gb over 10000", with_cleanup("  alarm_free_gb: 10001\n"), "must be a whole number from 1 to 10000"),
        ("job tmp gb zero", with_cleanup("  alarm_job_tmp_gb: 0\n"), "positive whole number"),
        ("a word for a number", with_cleanup("  alarm_job_tmp_gb: many\n"), "positive whole number"),
        ("a leading zero", with_cleanup("  alarm_job_tmp_gb: 040\n"), "positive whole number"),
    ];
    // each refusal names the line, the section and the key, and never carries the value
    for (label, text, want) in &cases {
        let o = check(&t.file("bad.yaml", text), &[]);
        assert_eq!(code(&o), 2, "{label}: the check must refuse: stdout {:?} stderr {:?}", out(&o), err(&o));
        assert!(out(&o).is_empty(), "{label}");
        let e = err(&o);
        assert!(e.contains(want), "{label}: stderr should hold {want:?}, got {e:?}");
        assert!(e.contains("section `cleanup`") && e.contains("line "), "{label}: {e:?}");
        for secret in [MARK, "synthetic-folder", "synthetic-other", "366", "1441", "10001", "040"] {
            if text.contains(secret) {
                assert!(!leaks(&o, secret), "{label}: leaked {secret:?}: {e:?}");
            }
        }
    }
    // the section cannot repeat
    let o = check(&t.file("twice.yaml", format!("{}\ncleanup:\n  alarm_free_gb: 70\n", with_cleanup(""))), &[]);
    refused_clean(&o);
    assert!(err(&o).contains("duplicate section"), "{}", err(&o));
    // twin: the same lines in range load
    let o = check(&t.file("twin.yaml", with_cleanup("  alarm_free_gb: 10000\n")), &[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
}

// ---- the OPTIONAL `budgets.rotate_context_tokens` (plan row P6 part c, ticket p6c-rotate-key)

use harness::config::ROTATE_CONTEXT_TOKENS_RANGE;
const SHAPE: &str = "must be a positive whole number (digits only, no leading zero, at most 15 digits)";
const RANGE: &str = "must be a whole number from 10000 to 1000000";

/// The text plus one `rotate_context_tokens` line under `budgets`, right after `l_tokens`. An empty value leaves the
/// line ending at the colon. `None` gives the text unchanged.
fn with_rotate(text: &str, v: Option<&str>) -> String {
    let Some(v) = v else { return text.to_string() };
    let line = if v.is_empty() { "  rotate_context_tokens:".to_string() } else { format!("  rotate_context_tokens: {v}") };
    assert!(text.contains("  l_tokens: 1\n"), "the text has no `l_tokens` line to plant after");
    text.replace("  l_tokens: 1\n", &format!("  l_tokens: 1\n{line}\n"))
}

/// A scratch copy of the public example; `v` is the value planted on the key (`None` = no line).
fn example_file(t: &Tmp, v: Option<&str>) -> PathBuf {
    t.file("rotate.yaml", with_rotate(&fs::read_to_string(EXAMPLE).unwrap(), v))
}

/// 1-based number of the `n`-th (0-based) line holding `rotate_context_tokens`.
fn rotate_line(text: &str, n: usize) -> usize {
    text.lines().enumerate().filter(|(_, l)| l.contains("rotate_context_tokens")).map(|(i, _)| i + 1).nth(n).expect("planted line")
}

#[test]
fn rotate_context_tokens_present_is_read_from_the_file_and_printed_by_the_check() {
    let t = Tmp::new();
    let example = fs::read_to_string(EXAMPLE).unwrap();
    assert_eq!(ROTATE_CONTEXT_TOKENS_RANGE, (10000, 1000000));
    // both ends of the range and two values one apart: exit 0, exactly the two lines, nothing on stderr
    for v in ["10000", "250000", "250001", "1000000"] {
        let o = check(&example_file(&t, Some(v)), &[]);
        assert_eq!(code(&o), 0, "{v}: {}", err(&o));
        assert_eq!(out(&o), format!("config ok repos=0 shadow=ok\nrotate_context_tokens={v}\n"), "{v}");
        assert!(err(&o).is_empty(), "{v}: {}", err(&o));
        assert_eq!(Config::parse(&with_rotate(&example, Some(v))).unwrap().rotate_context_tokens(), v.parse::<u64>().ok(), "{v} is read from the text");
    }
    // the value is read again on each run: an edit shows on the next run, with no code change
    let f = example_file(&t, Some("250000"));
    assert_eq!(out(&check(&f, &[])), "config ok repos=0 shadow=ok\nrotate_context_tokens=250000\n");
    fs::write(&f, with_rotate(&example, Some("250001"))).unwrap();
    assert_eq!(out(&check(&f, &[])), "config ok repos=0 shadow=ok\nrotate_context_tokens=250001\n", "a compiled-in value would print the old number");
    // with --budget the line sits between the ok line and the budget line
    fs::write(&f, with_rotate(&example, Some("250000"))).unwrap();
    let o = check(&f, &["--budget", "S"]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(out(&o), "config ok repos=0 shadow=ok\nrotate_context_tokens=250000\nbudget size=S wall_seconds=1 tokens=1\n");
}

#[test]
fn rotate_context_tokens_absent_sets_no_limit_and_prints_nothing() {
    let t = Tmp::new();
    // a file without the line loads and prints what it printed before the key existed
    let o = check(&example_file(&t, None), &[]);
    assert_eq!(code(&o), 0, "{}", err(&o));
    assert_eq!(out(&o), "config ok repos=0 shadow=ok\n");
    // absent = no limit set: the library gives `None`, never a default
    assert_eq!(Config::parse(&valid()).unwrap().rotate_context_tokens(), None);
    assert_eq!(Config::parse(&fs::read_to_string(EXAMPLE).unwrap()).unwrap().rotate_context_tokens(), None, "the public example does not ship the key");
}

#[test]
fn rotate_context_tokens_a_bad_value_refuses_naming_the_line_and_the_key_never_the_value() {
    let t = Tmp::new();
    // (label, the planted value, the reason)
    let cases: Vec<(&str, &str, &str)> = vec![
        ("nothing", "", SHAPE),
        ("leading zero", "0250000", SHAPE),
        ("a word", "250k", SHAPE),
        ("an exponent", "1e5", SHAPE),
        ("a plus sign", "+250000", SHAPE),
        ("an underscore", "250_000", SHAPE),
        ("a negative", "-250000", SHAPE),
        ("zero", "0", SHAPE),
        ("a fraction", "250000.0", SHAPE),
        ("sixteen digits", "1234567890123456", SHAPE),
        ("under the range", "40", RANGE),
        ("under the range by one", "9999", RANGE),
        ("over the range by one", "1000001", RANGE),
        ("quoted", "\"250000\"", "a number must not be quoted"),
        ("a space comment", "250000 #x", "value is outside the plain-value grammar"),
        ("trailing space", "250000 ", "value is outside the plain-value grammar"),
    ];
    for (label, v, why) in &cases {
        let text = with_rotate(&fs::read_to_string(EXAMPLE).unwrap(), Some(v));
        let o = check(&t.file("bad.yaml", &text), &[]);
        assert_eq!(code(&o), 2, "{label}: the check must refuse: stdout {:?} stderr {:?}", out(&o), err(&o));
        assert!(out(&o).is_empty(), "{label}: stdout must be empty");
        // one stderr line: the true line number, the section, the key and the reason
        assert_eq!(err(&o), format!("harness: error: config: line {}: section `budgets` key `rotate_context_tokens`: {why}\n", rotate_line(&text, 0)), "{label}");
    }
    // the refusal never prints the value
    for v in ["250k", "0250000"] {
        let o = check(&t.file("bad.yaml", with_rotate(&fs::read_to_string(EXAMPLE).unwrap(), Some(v))), &[]);
        assert!(!leaks(&o, v), "the refusal carried the value {v:?}: {}", err(&o));
    }
    // twin: the same file with an in-range value loads
    let o = check(&t.file("twin.yaml", with_rotate(&fs::read_to_string(EXAMPLE).unwrap(), Some("1000000"))), &[]);
    assert_eq!((code(&o), out(&o).as_str()), (0, "config ok repos=0 shadow=ok\nrotate_context_tokens=1000000\n"), "{}", err(&o));
}

#[test]
fn rotate_context_tokens_twice_is_a_duplicate_naming_the_second_line_and_under_another_section_is_unknown() {
    let t = Tmp::new();
    let example = fs::read_to_string(EXAMPLE).unwrap();
    // equal values, then different values: refused as a duplicate key, naming the SECOND line
    for (first, second) in [("250000", "250000"), ("10000", "1000000")] {
        let text = with_rotate(&with_rotate(&example, Some(first)), Some(second));
        let o = check(&t.file("dup.yaml", &text), &[]);
        assert_eq!(code(&o), 2, "stdout {:?} stderr {:?}", out(&o), err(&o));
        assert!(out(&o).is_empty());
        assert_eq!(err(&o), format!("harness: error: config: line {}: section `budgets` key `rotate_context_tokens`: duplicate key\n", rotate_line(&text, 1)), "{first} then {second}");
    }
    // the same key name under lanes or shadow is not this key: unknown key
    for (sec, after) in [("lanes", "  count: 4\n"), ("shadow", "  p7_cap: 10\n")] {
        let text = example.replace(after, &format!("{after}  rotate_context_tokens: 250000\n"));
        assert_ne!(text, example);
        let o = check(&t.file("bad.yaml", &text), &[]);
        assert_eq!(code(&o), 2, "{sec}");
        assert!(out(&o).is_empty());
        assert_eq!(err(&o), format!("harness: error: config: line {}: section `{sec}` key `rotate_context_tokens`: unknown key\n", line_of(&text, "rotate_context_tokens")), "{sec}");
    }
}
