//! A standalone parser worker, for tests and for deployments that run workers separately. The `cerag`
//! binary runs the same loop as `cerag __parse-worker`.

fn main() -> std::process::ExitCode {
    cerag_parse::worker_main()
}
