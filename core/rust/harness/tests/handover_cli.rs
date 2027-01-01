//! `plugins/claude/handover.py` and the command lines of its page `HANDOVER.md`, run by their own test scripts with this engine.
#![cfg(unix)]
use std::process::Command;

#[test]
fn the_handover_test_script_ends_with_fail_0() {
    let o = Command::new("/bin/bash")
        .args([concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/handover/handover-test.sh"), env!("CARGO_BIN_EXE_harness")])
        .output()
        .unwrap();
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success() && out.trim_end().ends_with("FAIL=0"), "rc={} stderr=[{err}]\n{out}", o.status);
}

#[test]
fn the_handover_page_test_script_ends_with_fail_0() {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/handover/handover-page-test.sh");
    let o = Command::new("/bin/bash").args([script, env!("CARGO_BIN_EXE_harness")]).output().unwrap();
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success() && out.trim_end().ends_with("FAIL=0"), "rc={} stderr=[{err}]\n{out}", o.status);
}
