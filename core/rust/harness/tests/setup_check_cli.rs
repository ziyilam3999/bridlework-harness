//! Ticket setup-check: `plugins/claude/setup-check.py`, run by its own test script with stub commands first on PATH.
#![cfg(unix)]
use std::process::Command;

#[test]
fn the_setup_check_test_script_ends_with_fail_0() {
    let tmp = std::env::temp_dir().join(format!("setup-check-cli-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let o = Command::new("/bin/bash")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/setup_check/setup-check-test.sh"))
        .env("TMPDIR", &tmp)
        .output()
        .unwrap();
    let (out, err) = (String::from_utf8_lossy(&o.stdout).to_string(), String::from_utf8_lossy(&o.stderr).to_string());
    assert!(o.status.success() && out.trim_end().ends_with("FAIL=0"), "rc={} stderr=[{err}]\n{out}", o.status);
    let _ = std::fs::remove_dir_all(&tmp);
}
