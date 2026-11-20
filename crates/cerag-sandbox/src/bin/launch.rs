//! `cerag-sandbox-launch`: sets resource limits, then executes the command (see
//! `cerag_sandbox::launch`).

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(cerag_sandbox::launch::main(&args));
}
