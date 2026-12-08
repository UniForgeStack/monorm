//! The `monorm` command line with the admin command registered: the standalone binary registers no command.

use std::process::ExitCode;

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    ExitCode::from(monorm_cli::run_blocking_with(&argv, monorm_cli::Host::Binary, &[monorm_admin::command()]) as u8)
}
