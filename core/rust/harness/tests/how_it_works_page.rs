//! `docs/how-it-works.md` is linked from the README, has one mermaid block and two links, and shares five phrases with the install guide.
use std::path::Path;

const PAGE: &str = include_str!("../../../../docs/how-it-works.md");
const GUIDE: &str = include_str!("../../../../docs/install.md");
const README: &str = include_str!("../../../../README.md");

#[test]
fn the_how_it_works_page_is_linked_and_agrees_with_the_guide() {
    assert!(README.contains("](docs/how-it-works.md)"), "the README does not link the page");
    assert_eq!(PAGE.matches("```mermaid\n").count(), 1, "the page has one picture");
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docs");
    for link in ["install.md", "../SECURITY.md"] {
        assert!(PAGE.contains(&format!("]({link})")) && docs.join(link).is_file(), "link {link}");
    }
    // Joined on single spaces, so that a new line wrap changes nothing.
    let flat = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let (page, guide) = (flat(PAGE), flat(GUIDE));
    for word in ["Apple silicon", "Linux x86_64", "rror 404"] {
        assert!(page.contains(word) && guide.contains(word), "{word} is not in both the page and the guide");
    }
    for part in ["Build from source", "Load the guard hooks for one session"] {
        assert!(page.contains(part) && GUIDE.contains(&format!("\n## {part}\n")), "the guide has no part {part}, or the page does not name it");
    }
}
