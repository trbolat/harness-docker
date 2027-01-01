use std::process::ExitCode;

fn main() -> ExitCode {
    if go_cache_daemon::passthrough::invoked_as_go() {
        return go_cache_daemon::passthrough::exec_next_go();
    }
    if let Some(code) = go_cache_daemon::passthrough::exec_wrapped_program() {
        return code;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    go_cache_daemon::cli::run(&args)
}
