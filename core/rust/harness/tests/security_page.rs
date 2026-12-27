//! `SECURITY.md` keeps its four parts, its link and the line that keeps reports open; the README points to it.
use std::path::Path;

const PAGE: &str = include_str!("../../../../SECURITY.md");
const README: &str = include_str!("../../../../README.md");

#[test]
fn the_security_page_has_its_four_parts_and_is_linked() {
    let heads: Vec<&str> = PAGE.lines().filter(|l| l.starts_with("## ")).collect();
    assert_eq!(heads, ["## What it guards", "## Against whom", "## What it does not guard", "## Report a problem"]);
    assert!(PAGE.contains("](docs/install.md)") && Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docs/install.md").is_file());
    assert!(PAGE.contains("They do not close a report."));
    assert!(README.contains("](SECURITY.md)"));
    assert!(!README.contains("no written security policy") && !PAGE.contains("not written yet"));
}
