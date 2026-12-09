//! pibox: run the pi coding agent in a container sandbox.
//!
//!   pibox [options] [DIR] [pi arguments...]

#[cfg(not(any(unix, windows)))]
compile_error!("pibox supports macOS, Linux and Windows");

mod cli;
mod config;
mod error;
mod image;
mod runtime;
mod session;

use std::process::ExitCode;

fn main() -> ExitCode {
    match session::main(std::env::args_os().skip(1).collect()) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("pibox: {err}");
            ExitCode::from(err.code())
        }
    }
}
