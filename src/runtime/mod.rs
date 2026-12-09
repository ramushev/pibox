//! Container runtimes. A runtime turns what pibox wants (an image, a
//! sandbox to run) into the commands that do it; pibox runs them.
//!
//! Docker is the only one so far. Another runtime (Podman, Apple's
//! `container`, ...) implements [`Runtime`] and is added to [`select`].

mod docker;

pub use docker::{DOCKER_ENV, Docker};

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitStatus, Output, Stdio};

use crate::error::{Error, Result};
use crate::image::ImageSpec;

/// One container to run.
#[derive(Debug, Clone)]
pub struct RunSpec {
    /// Container name, unique per session.
    pub name: String,
    pub image: String,
    /// The project folder on the host, mounted read-write at the same path
    /// and used as the working directory.
    pub project: String,
    /// The host folder mounted as the container's home.
    pub home: String,
    /// Attach a terminal (stdin and stdout are terminals).
    pub tty: bool,
    /// Environment for the container. `None` passes the host's value, if any.
    pub env: BTreeMap<String, Option<String>>,
    /// Extra runtime arguments from the config.
    pub extra_args: Vec<String>,
    /// The command to run in the container.
    pub command: Vec<String>,
}

pub trait Runtime {
    fn name(&self) -> &'static str;

    /// The host name under which the container reaches the host.
    fn host_alias(&self) -> &'static str;

    /// Succeeds when the runtime is installed and answers.
    fn probe(&self) -> Invocation;

    /// Succeeds when the image exists locally.
    fn image_exists(&self, tag: &str) -> Invocation;

    /// Build the image. `fresh` pulls the base image and skips the cache.
    fn build(&self, image: &ImageSpec, fresh: bool) -> Invocation;

    /// Run the sandbox in the foreground; the container is removed when it ends.
    fn run(&self, spec: &RunSpec) -> Invocation;
}

/// The runtime the config names.
pub fn select(name: &str, env: &impl Fn(&str) -> Option<String>) -> Result<Box<dyn Runtime>> {
    match name {
        "docker" => Ok(Box::new(Docker::from_env(env))),
        "podman" => Err(Error::new(
            "sandbox.runtime \"podman\" is not supported yet; use \"docker\"",
        )),
        other => Err(Error::new(format!(
            "sandbox.runtime {other:?} is not a known runtime; use \"docker\""
        ))),
    }
}

/// A command to run: program, arguments, and what to give it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Invocation {
    pub program: String,
    pub args: Vec<String>,
    /// Set in the command's environment rather than on its command line,
    /// which other users of the machine can read.
    pub env: Vec<(String, String)>,
    /// Written to the command's standard input.
    pub stdin: Option<String>,
}

impl Invocation {
    pub fn new<S: Into<String>>(program: &str, args: impl IntoIterator<Item = S>) -> Self {
        Self {
            program: program.to_string(),
            args: args.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command
            .args(&self.args)
            .envs(self.env.iter().map(|(k, v)| (k, v)));
        command
    }

    /// Run it and capture its output.
    pub fn output(&self) -> io::Result<Output> {
        self.command().stdin(Stdio::null()).output()
    }

    /// Run it with its output on stderr (stdout may be pi's, piped somewhere).
    pub fn status(&self) -> io::Result<ExitStatus> {
        let mut command = self.command();
        command.stdout(Stdio::from(io::stderr()));
        if self.stdin.is_some() {
            command.stdin(Stdio::piped());
        }
        let mut child = command.spawn()?;
        if let (Some(input), Some(mut pipe)) = (&self.stdin, child.stdin.take()) {
            // An error here means the command stopped reading; its exit
            // status says why.
            let _ = pipe.write_all(input.as_bytes());
        }
        child.wait()
    }

    /// Replace this process with it. Returns only if that fails.
    pub fn exec(&self) -> io::Error {
        self.command().exec()
    }

    /// The command line, quoted for a POSIX shell. Values passed through the
    /// environment are not shown.
    pub fn display(&self) -> String {
        std::iter::once(&self.program)
            .chain(&self.args)
            .map(|a| shell_quote(a))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

pub fn shell_quote(arg: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "@%+=:,./_-".contains(c);
    if !arg.is_empty() && arg.chars().all(safe) {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(shell_quote("--name"), "--name");
        assert_eq!(shell_quote("type=bind,source=/a"), "type=bind,source=/a");
        assert_eq!(shell_quote("fix the test"), "'fix the test'");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("{{.Id}}"), "'{{.Id}}'");
    }

    #[test]
    fn unknown_runtimes_are_errors() {
        let env = |_: &str| None;
        assert!(select("docker", &env).is_ok());
        assert!(select("podman", &env).is_err());
        assert!(select("lxc", &env).is_err());
    }

    #[test]
    fn status_feeds_stdin_and_reports_the_exit_code() {
        let mut ok = Invocation::new("sh", ["-c", "test \"$(cat)\" = hello"]);
        ok.stdin = Some("hello".into());
        assert!(ok.status().unwrap().success());

        let mut env = Invocation::new("sh", ["-c", "test \"$PIBOX_T\" = 1"]);
        env.env.push(("PIBOX_T".into(), "1".into()));
        assert!(env.status().unwrap().success());

        assert!(
            !Invocation::new("sh", ["-c", "exit 3"])
                .status()
                .unwrap()
                .success()
        );
    }
}
