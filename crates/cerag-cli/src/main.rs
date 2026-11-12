//! The `cerag` command-line binary.
//!
//! BP-01 ships `--version`, `--help` and `flags list`. Search and indexing commands arrive with BP-11
//! and BP-12.

use cerag_core::flags::{FlagScope, REGISTRY};
use std::process::ExitCode;

const USAGE: &str = "\
Usage: cerag <command>

Commands:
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
