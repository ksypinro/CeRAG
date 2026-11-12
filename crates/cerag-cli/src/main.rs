//! The `cerag` command-line binary.
//!
//! BP-01 ships `--version`, `--help` and `flags list`; BP-02 adds `config check` and `config schema`.
//! Search and indexing commands arrive with BP-11 and BP-12.

mod config_cmd;

use cerag_core::flags::{FlagScope, REGISTRY};
use std::process::ExitCode;

const USAGE: &str = "\
Usage: cerag <command>

Commands:
  config check [PATH] [--explain]
                 Validate PATH/.cerag.yaml and show what would be indexed
                 (--explain lists every file that is not plain source, and why)
  config schema  Print the JSON Schema for .cerag.yaml
  flags list     List the feature flags known to this build
  --version      Print the version
  --help         Print this help
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["--version"] | ["-V"] => {
            println!("cerag {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        [] | ["--help"] | ["-h"] => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        ["config", "check", rest @ ..] => config_cmd::check(rest),
        ["config", "schema"] => config_cmd::schema(),
        ["flags", "list"] => {
            println!(
                "{:<28} {:<6} {:<8} {:<10} {:<6} DESCRIPTION",
                "NAME", "OWNER", "DEFAULT", "SCOPE", "INDEX"
            );
            for f in REGISTRY {
                let scope = match f.scope {
                    FlagScope::Global => "global",
                    FlagScope::Tenant => "tenant",
                    FlagScope::Repository => "repository",
                };
                println!(
                    "{:<28} {:<6} {:<8} {:<10} {:<6} {}",
                    f.name,
                    f.owner,
                    f.default,
                    scope,
                    if f.affects_index { "yes" } else { "no" },
                    f.description
                );
            }
            ExitCode::SUCCESS
        }
        _ => {
            eprint!("cerag: unknown command\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}
