//! `plugins/claude/AI-SETUP.md` names this version, the README and the install guide link to it, and its commands work (its own test script: the install and the job with this engine, the list and the removal of old versions with stand-in engines).
#![cfg(unix)]
use std::process::Command;

const PAGE: &str = include_str!("../../../../plugins/claude/AI-SETUP.md");

#[test]
fn the_page_installs_this_version() {
    assert_eq!(PAGE.matches(concat!("\nV=", env!("CARGO_PKG_VERSION"), "\n")).count(), 1);
}

#[test]
fn the_front_page_and_the_guide_lead_to_it() {
    assert!(include_str!("../../../../README.md").contains("](plugins/claude/AI-SETUP.md)"));
    // The guide's top, before its first step.
    let top = include_str!("../../../../docs/install.md").split("<!-- step:").next().unwrap();
    assert!(top.contains("](../plugins/claude/AI-SETUP.md)"));
}

#[test]
fn the_ai_setup_test_script_ends_with_fail_0() {
    let o = Command::new("/bin/bash")
        .args([concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/job/ai-setup-test.sh"), env!("CARGO_BIN_EXE_harness")])
        .output()
        .unwrap();
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success() && out.trim_end().ends_with("FAIL=0"), "rc={} stderr=[{err}]\n{out}", o.status);
}
