use std::process::ExitCode;

fn main() -> ExitCode {
    ExitCode::from(t3wire::cli::run(std::env::args_os().collect()))
}
