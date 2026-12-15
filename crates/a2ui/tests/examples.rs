//! Every display-only example of the basic catalog applies and resolves.
use serde_json::Value;

#[test]
fn the_basic_catalog_examples_render() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/examples");
    let mut seen = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        let example: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let messages = example["messages"].as_array().unwrap();
        match a2ui::apply(None, messages) {
            Ok(a2ui::Outcome::Shown { .. }) => seen += 1,
            Ok(a2ui::Outcome::Deleted) => panic!("{path:?} deleted its surface"),
            Err(problems) => panic!("{path:?}: {problems:#?}"),
        }
    }
    assert_eq!(seen, 18);
}
