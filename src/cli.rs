//! The command line: pibox's own options, then the folder, then pi's arguments.

use std::path::PathBuf;

use crate::error::{Error, Result};

pub const USAGE: &str = "\
Usage: pibox [options] [DIR] [pi arguments...]

Runs pi in a container with DIR (default: the current directory) mounted
read-write at the same path. pi, its tools and every command it runs live in
the container. The network is open and the agent has sudo in the container.

  pibox                          pi in the current directory
  pibox ~/Projects/app           pi in that directory
  pibox . \"fix the failing test\"  anything after DIR goes to pi
  pibox . --model local/qwen     pi's own options work too (see: pibox . --help)
  pibox --shell .                a bash shell in the same sandbox
  pibox --shell . npm test       one command in the sandbox

Options (they go before DIR):
  --shell            run a shell, or the command after DIR, instead of pi
  --rebuild          rebuild the sandbox image: pulls the base image and
                     installs the latest pi (or sandbox.piVersion)
  --config FILE      the config file (default: $PIBOX_CONFIG, else
                     ~/.config/pibox/config.json)
  --init-config      write an example config file and exit
  --allow-any-dir    allow DIR to be /, your home directory, a folder that
                     contains it, or a system folder
  --dry-run          print the container commands instead of running them
  -h, --help         show this help
  -V, --version      show pibox's version
  --                 end of pibox's options

Environment:
  PIBOX_CONFIG       the config file
  PIBOX_DATA_DIR     where the sandbox's home folder is kept
                     (default: ~/.local/share/pibox)
  PIBOX_DOCKER       the docker command (default: docker)
";

/// pibox's own options.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub shell: bool,
    pub rebuild: bool,
    pub dry_run: bool,
    pub allow_any_dir: bool,
    pub config: Option<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Help,
    Version,
    InitConfig {
        config: Option<PathBuf>,
    },
    Run {
        options: Options,
        /// The folder argument, as given; None means the current directory.
        dir: Option<String>,
        /// Everything after the folder: pi's arguments, or the --shell command.
        args: Vec<String>,
    },
}

/// Parse the arguments after the command name.
///
/// pibox's options come first. The first argument after them is the folder
/// unless it starts with `-`, in which case pi's arguments start there and
/// the folder is the current directory.
pub fn parse(argv: &[String]) -> Result<Command> {
    let mut options = Options::default();
    let mut init_config = false;
    let mut i = 0;

    while let Some(arg) = argv.get(i) {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "-V" | "--version" => return Ok(Command::Version),
            "--shell" => options.shell = true,
            "--rebuild" => options.rebuild = true,
            "--dry-run" => options.dry_run = true,
            "--allow-any-dir" => options.allow_any_dir = true,
            "--init-config" => init_config = true,
            "--config" => {
                i += 1;
                options.config = Some(config_value(argv.get(i).map(String::as_str))?);
            }
            "--" => {
                i += 1;
                break;
            }
            other => match other.strip_prefix("--config=") {
                Some(value) => options.config = Some(config_value(Some(value))?),
                None => break,
            },
        }
        i += 1;
    }

    if init_config {
        return Ok(Command::InitConfig {
            config: options.config,
        });
    }

    let rest = &argv[i.min(argv.len())..];
    let (dir, args) = match rest.split_first() {
        Some((first, tail)) if !first.starts_with('-') => (Some(first.clone()), tail.to_vec()),
        _ => (None, rest.to_vec()),
    };
    Ok(Command::Run { options, dir, args })
}

fn config_value(value: Option<&str>) -> Result<PathBuf> {
    match value {
        Some(v) if !v.is_empty() => Ok(PathBuf::from(v)),
        _ => Err(Error::usage("--config needs a file")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn run(list: &[&str]) -> (Options, Option<String>, Vec<String>) {
        match parse(&args(list)).unwrap() {
            Command::Run { options, dir, args } => (options, dir, args),
            other => panic!("expected Run, got {other:?}"),
        }
    }

    #[test]
    fn no_arguments_is_the_current_directory() {
        assert_eq!(run(&[]), (Options::default(), None, vec![]));
    }

    #[test]
    fn first_argument_is_the_folder_and_the_rest_goes_to_pi() {
        let (_, dir, rest) = run(&[".", "fix the test", "--model", "x"]);
        assert_eq!(dir.as_deref(), Some("."));
        assert_eq!(rest, args(&["fix the test", "--model", "x"]));
    }

    #[test]
    fn an_option_first_means_no_folder() {
        let (_, dir, rest) = run(&["--model", "local/qwen", "hello"]);
        assert_eq!(dir, None);
        assert_eq!(rest, args(&["--model", "local/qwen", "hello"]));
    }

    #[test]
    fn pibox_options_come_before_the_folder() {
        let (options, dir, rest) = run(&[
            "--shell",
            "--rebuild",
            "--config",
            "/c.json",
            "/p",
            "npm",
            "test",
        ]);
        assert!(options.shell && options.rebuild);
        assert_eq!(options.config, Some(PathBuf::from("/c.json")));
        assert_eq!(dir.as_deref(), Some("/p"));
        assert_eq!(rest, args(&["npm", "test"]));
    }

    #[test]
    fn options_after_the_folder_belong_to_pi() {
        let (options, _, rest) = run(&[".", "--help", "--rebuild"]);
        assert_eq!(options, Options::default());
        assert_eq!(rest, args(&["--help", "--rebuild"]));
    }

    #[test]
    fn help_and_version() {
        assert_eq!(parse(&args(&["--help"])).unwrap(), Command::Help);
        assert_eq!(parse(&args(&["-V"])).unwrap(), Command::Version);
    }

    #[test]
    fn double_dash_ends_pibox_options() {
        let (_, dir, rest) = run(&["--", "--help"]);
        assert_eq!(dir, None);
        assert_eq!(rest, args(&["--help"]));
    }

    #[test]
    fn config_with_equals_and_missing_value() {
        let (options, _, _) = run(&["--config=/x.json"]);
        assert_eq!(options.config, Some(PathBuf::from("/x.json")));
        assert!(parse(&args(&["--config"])).is_err());
        assert!(parse(&args(&["--config="])).is_err());
    }

    #[test]
    fn init_config() {
        assert_eq!(
            parse(&args(&["--init-config", "--config", "/c.json"])).unwrap(),
            Command::InitConfig {
                config: Some(PathBuf::from("/c.json"))
            }
        );
    }
}
