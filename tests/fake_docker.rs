//! Runs the pibox binary against a fake docker that logs what it is asked
//! to do, so the whole flow is tested without Docker.
//!
//! The fake docker is a shell script, so these run on macOS and Linux.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const FAKE_DOCKER: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$FAKE_LOG"
case "$1" in
  version) [ -z "$FAKE_DOWN" ] || { echo "Cannot connect to the Docker daemon" >&2; exit 1; }; echo 27.0.0 ;;
  image) [ -f "$FAKE_LOG.built" ] ;;
  build) cat > "$FAKE_LOG.dockerfile"; touch "$FAKE_LOG.built" ;;
  run) echo "GH_TOKEN=$GH_TOKEN"; exit 7 ;;
esac
"#;

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("pibox-it-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for dir in ["bin", "home", "project", "data"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        let docker = root.join("bin/docker");
        fs::write(&docker, FAKE_DOCKER).unwrap();
        fs::set_permissions(&docker, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(
            root.join("config.json"),
            r#"{
              "model": "local/qwen",
              "providers": {"local": {"baseUrl": "http://localhost:8080/v1", "api": "openai-completions",
                                      "apiKey": "none", "models": [{"id": "qwen"}]}},
              "sandbox": {"env": {"GH_TOKEN": "$FAKE_SECRET"}}
            }"#,
        )
        .unwrap();
        Self { root }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    fn pibox(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_pibox"));
        cmd.args(args)
            .current_dir(self.path("project"))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.path("home"))
            .env("USER", "alice")
            .env("TERM", "xterm-256color")
            .env("PIBOX_DOCKER", self.path("bin/docker"))
            .env("PIBOX_CONFIG", self.path("config.json"))
            .env("PIBOX_DATA_DIR", self.path("data"))
            .env("FAKE_LOG", self.path("log"))
            .env("FAKE_SECRET", "s3cret");
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        cmd.output().unwrap()
    }

    fn log(&self) -> Vec<String> {
        fs::read_to_string(self.path("log"))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn builds_once_then_execs_docker_run() {
    let sb = Sandbox::new("flow");
    let project = sb.path("project");
    let project = project.to_str().unwrap();

    let out = sb.pibox(&[".", "hello there"], &[]);
    // The exit code and output are docker run's: pibox replaced itself with it.
    assert_eq!(out.status.code(), Some(7), "{}", stderr(&out));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "GH_TOKEN=s3cret\n");
    assert!(stderr(&out).contains("building the sandbox image"));

    let log = sb.log();
    assert!(log[0].starts_with("version"));
    assert!(log[1].starts_with("image inspect"));
    assert!(log[2].starts_with("build --tag pibox-"));
    assert!(log[2].contains("USER_NAME=alice") && log[2].ends_with(" -"));
    assert!(
        log[2].contains("--build-arg TOOLCHAINS=rust go "),
        "{}",
        log[2]
    );
    let run = &log[3];
    assert!(
        run.starts_with("run --rm --interactive --detach-keys="),
        "{run}"
    );
    assert!(
        run.contains(&format!("type=bind,source={project},target={project}")),
        "{run}"
    );
    assert!(run.contains(&format!("--workdir {project}")));
    assert!(run.contains("--env GH_TOKEN") && run.contains("--env TERM"));
    assert!(
        !run.contains("s3cret"),
        "secrets stay off the command line: {run}"
    );
    assert!(run.ends_with("pi --model local/qwen hello there"), "{run}");

    let dockerfile = fs::read_to_string(sb.path("log.dockerfile")).unwrap();
    assert!(dockerfile.contains("npm install -g"));
    assert!(dockerfile.contains("sh.rustup.rs") && dockerfile.contains("go.dev"));

    let models = fs::read_to_string(sb.path("data/home/.pi/agent/models.json")).unwrap();
    assert!(
        models.contains("http://host.docker.internal:8080/v1"),
        "{models}"
    );

    // Second run: the image exists, no build.
    fs::remove_file(sb.path("log")).unwrap();
    let out = sb.pibox(&["--shell", ".", "npm", "test"], &[]);
    assert_eq!(out.status.code(), Some(7), "{}", stderr(&out));
    let log = sb.log();
    assert_eq!(log.len(), 3, "{log:?}");
    assert!(
        log[2].starts_with("run ") && log[2].ends_with(" npm test"),
        "{log:?}"
    );
}

#[test]
fn rebuild_forces_a_fresh_build() {
    let sb = Sandbox::new("rebuild");
    sb.pibox(&[], &[]);
    fs::remove_file(sb.path("log")).unwrap();
    sb.pibox(&["--rebuild"], &[]);
    let log = sb.log();
    assert!(
        log.iter()
            .any(|l| l.starts_with("build ") && l.contains("--pull --no-cache")),
        "{log:?}"
    );
    assert!(
        !log.iter().any(|l| l.starts_with("image inspect")),
        "{log:?}"
    );
}

#[test]
fn dry_run_prints_and_touches_nothing() {
    let sb = Sandbox::new("dry");
    let out = sb.pibox(&["--dry-run", "."], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(" build --tag pibox-") && stdout.contains(" run --rm"),
        "{stdout}"
    );
    assert!(sb.log().is_empty());
    assert!(!Path::new(&sb.path("data/home")).exists());
}

#[test]
fn a_stopped_daemon_is_reported() {
    let sb = Sandbox::new("down");
    let out = sb.pibox(&[], &[("FAKE_DOWN", "1")]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr(&out);
    assert!(
        err.contains("cannot reach docker: Cannot connect to the Docker daemon"),
        "{err}"
    );
}

#[test]
fn a_missing_folder_is_a_usage_error() {
    let sb = Sandbox::new("nodir");
    let out = sb.pibox(&["fix the tests"], &[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("pibox . 'fix the tests'"));
}

#[test]
fn the_home_directory_is_refused() {
    let sb = Sandbox::new("home");
    let home = sb.path("home");
    let out = sb.pibox(&[home.to_str().unwrap()], &[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        stderr(&out).contains("your home directory"),
        "{}",
        stderr(&out)
    );
    assert!(sb.log().is_empty());
}

#[test]
fn init_config_writes_the_example_once() {
    let sb = Sandbox::new("init");
    let target = sb.path("new/config.json");
    let target = target.to_str().unwrap();
    let out = sb.pibox(&["--init-config", "--config", target], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        fs::read_to_string(target)
            .unwrap()
            .contains("\"providers\"")
    );
    let out = sb.pibox(&["--init-config", "--config", target], &[]);
    assert!(!out.status.success());
}
