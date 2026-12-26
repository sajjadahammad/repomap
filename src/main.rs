use std::process::ExitCode;

fn main() -> ExitCode {
    ExitCode::from(ctxctl::cli::run())
}
