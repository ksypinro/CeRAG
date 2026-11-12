//! Embeds `languages/<lang>/*` so the binary and the repository agree. Adding a directory there adds
//! a language without touching code (ING-009).

use std::fmt::Write as _;
use std::path::Path;

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../languages");
    println!("cargo:rerun-if-changed={}", root.display());
    let mut dirs: Vec<_> = std::fs::read_dir(&root)
        .expect("languages/ exists")
        .filter_map(|e| e.ok())
        .filter(|e| e.path().join("language.yaml").is_file())
        .map(|e| e.path())
        .collect();
    dirs.sort();
    let mut out = String::from("pub(crate) static PACKS: &[PackFiles] = &[\n");
    for d in &dirs {
        let name = d.file_name().unwrap().to_string_lossy().into_owned();
        let file = |f: &str| {
            let p = d.join(f);
            println!("cargo:rerun-if-changed={}", p.display());
            if p.is_file() {
                format!(
                    "Some(include_str!({:?}))",
                    p.canonicalize().unwrap().display().to_string()
                )
            } else {
                "None".to_string()
            }
        };
        writeln!(
            out,
            "    PackFiles {{ dir: {name:?}, language: include_str!({:?}), tags: {}, imports: {}, locals: {} }},",
            d.join("language.yaml").canonicalize().unwrap().display().to_string(),
            file("tags.scm"),
            file("imports.scm"),
            file("locals.scm"),
        )
        .unwrap();
    }
    out.push_str("];\n");
    let dest = Path::new(&std::env::var("OUT_DIR").unwrap()).join("packs.rs");
    std::fs::write(dest, out).unwrap();
}
