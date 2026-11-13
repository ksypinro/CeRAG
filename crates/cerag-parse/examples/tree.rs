//! Prints a tree-sitter tree: `cargo run -p cerag-parse --example tree -- <grammar> <file>`.

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let g = cerag_parse::grammars::grammar(&args[1]).expect("grammar");
    let src = std::fs::read(&args[2]).expect("file");
    let mut p = tree_sitter::Parser::new();
    p.set_language(&(g.language)()).expect("language");
    let t = p.parse(&src, None).expect("tree");
    println!("{}", t.root_node().to_sexp());
}
