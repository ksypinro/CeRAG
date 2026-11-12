//! Every language pack loads: queries compile, node kinds exist, captures use the ING-022 vocabulary,
//! and grammar versions match `Cargo.lock` (SEC-041).

#[test]
fn all_packs_load() {
    cerag_parse::validate_packs().unwrap();
    let reg = cerag_parse::Registry::builtin();
    let tier1: Vec<&str> = reg
        .languages()
        .iter()
        .filter(|l| l.tier == 1)
        .map(|l| l.name.as_str())
        .collect();
    for l in [
        "typescript",
        "javascript",
        "python",
        "java",
        "kotlin",
        "go",
        "rust",
        "c",
        "cpp",
        "csharp",
    ] {
        assert!(tier1.contains(&l), "Tier 1 language {l} missing (A4)");
        assert!(
            reg.get(l).unwrap().grammar.is_some(),
            "{l} must be parsed with a grammar (ING-020)"
        );
    }
}

#[test]
fn grammar_versions_match_the_lock_file() {
    let lock = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.lock")).unwrap();
    for g in cerag_parse::grammars::GRAMMARS {
        let (krate, version) = g.version.split_once(' ').unwrap();
        let entry = format!("name = \"{krate}\"\nversion = \"{version}\"");
        assert!(lock.contains(&entry), "{} is not what Cargo.lock pins", g.version);
    }
}
