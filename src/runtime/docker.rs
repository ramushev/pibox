//! Docker, through its command-line client.

use super::{Invocation, RunSpec, Runtime};
use crate::image::{CONTAINER_HOME, ImageSpec, LABEL};

/// The environment variable that names another docker command.
pub const DOCKER_ENV: &str = "PIBOX_DOCKER";

/// Detaching is Ctrl-P Ctrl-Q by default, and docker holds back every Ctrl-P
/// to see whether Ctrl-Q follows. pi uses Ctrl-P, so move detaching to a
/// sequence nobody types by accident.
const DETACH_KEYS: &str = "ctrl-^,q";

pub struct Docker {
    program: String,
}

impl Docker {
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
        }
    }

    pub fn from_env(env: &impl Fn(&str) -> Option<String>) -> Self {
        Self::new(
            env(DOCKER_ENV)
                .filter(|p| !p.is_empty())
                .unwrap_or_else(|| "docker".into()),
        )
    }
}

impl Runtime for Docker {
    fn name(&self) -> &'static str {
        "docker"
    }

    fn host_alias(&self) -> &'static str {
        "host.docker.internal"
    }

    fn probe(&self) -> Invocation {
        Invocation::new(
            &self.program,
            ["version", "--format", "{{.Server.Version}}"],
        )
    }

    fn image_exists(&self, tag: &str) -> Invocation {
        Invocation::new(
            &self.program,
            ["image", "inspect", "--format", "{{.Id}}", tag],
        )
    }

    fn build(&self, image: &ImageSpec, fresh: bool) -> Invocation {
        let mut args = vec!["build".to_string(), "--tag".into(), image.tag.clone()];
        args.push(format!("--label={LABEL}=1"));
        if fresh {
            args.extend(["--pull".into(), "--no-cache".into()]);
        }
        for (name, value) in &image.build_args {
            args.extend(["--build-arg".into(), format!("{name}={value}")]);
        }
        // The Dockerfile comes on stdin, with no build context.
        args.push("-".into());
        Invocation {
            stdin: Some(image.dockerfile.clone()),
            ..Invocation::new(&self.program, args)
        }
    }

    fn run(&self, spec: &RunSpec) -> Invocation {
        let mut args: Vec<String> = vec!["run".into(), "--rm".into(), "--interactive".into()];
        if spec.tty {
            args.push("--tty".into());
        }
        args.extend([
            format!("--detach-keys={DETACH_KEYS}"),
            // A small init as PID 1: passes signals on and reaps zombies.
            "--init".into(),
            "--name".into(),
            spec.name.clone(),
            "--hostname".into(),
            "pibox".into(),
            format!("--label={LABEL}=1"),
            format!("--label={LABEL}.project={}", spec.project),
            // Docker Desktop has host.docker.internal; Linux needs this.
            format!("--add-host={}:host-gateway", self.host_alias()),
            "--mount".into(),
            bind_mount(&spec.project, &spec.workdir),
            "--mount".into(),
            bind_mount(&spec.home, CONTAINER_HOME),
            "--workdir".into(),
            spec.workdir.clone(),
        ]);

        let mut env = Vec::new();
        for (name, value) in &spec.env {
            // `-e NAME` takes the value from docker's own environment, which
            // keeps it off the command line.
            args.extend(["--env".into(), name.clone()]);
            if let Some(value) = value {
                env.push((name.clone(), value.clone()));
            }
        }

        args.extend(spec.extra_args.iter().cloned());
        args.push(spec.image.clone());
        args.extend(spec.command.iter().cloned());
        Invocation {
            env,
            ..Invocation::new(&self.program, args)
        }
    }
}

/// A `--mount` value. Docker reads it as CSV, so a field with a comma or a
/// quote is quoted.
fn bind_mount(source: &str, target: &str) -> String {
    let field = |s: String| {
        if s.contains([',', '"']) {
            format!("\"{}\"", s.replace('"', "\"\""))
        } else {
            s
        }
    };
    format!(
        "type=bind,{},{}",
        field(format!("source={source}")),
        field(format!("target={target}"))
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::config::Sandbox;
    use crate::image::HostUser;

    fn spec() -> RunSpec {
        RunSpec {
            name: "pibox-app-1".into(),
            image: "pibox-501:abc".into(),
            project: "/Users/alice/app".into(),
            workdir: "/Users/alice/app".into(),
            home: "/Users/alice/.local/share/pibox/home".into(),
            tty: true,
            env: BTreeMap::from([
                ("TERM".to_string(), None),
                ("GH_TOKEN".to_string(), Some("secret".to_string())),
            ]),
            extra_args: vec!["-p".into(), "3000:3000".into()],
            command: vec!["pi".into(), "--model".into(), "local/m".into()],
        }
    }

    fn has_pair(args: &[String], a: &str, b: &str) -> bool {
        args.windows(2).any(|w| w[0] == a && w[1] == b)
    }

    #[test]
    fn run_mounts_the_project_at_its_own_path_and_the_home() {
        let run = Docker::new("docker").run(&spec());
        assert_eq!(run.program, "docker");
        assert_eq!(&run.args[..4], ["run", "--rm", "--interactive", "--tty"]);
        assert!(has_pair(
            &run.args,
            "--mount",
            "type=bind,source=/Users/alice/app,target=/Users/alice/app"
        ));
        assert!(has_pair(
            &run.args,
            "--mount",
            "type=bind,source=/Users/alice/.local/share/pibox/home,target=/home/pi"
        ));
        assert!(has_pair(&run.args, "--workdir", "/Users/alice/app"));
        assert!(
            run.args
                .contains(&"--add-host=host.docker.internal:host-gateway".to_string())
        );
    }

    #[test]
    fn a_windows_folder_is_mounted_at_its_container_path() {
        let run = Docker::new("docker").run(&RunSpec {
            project: r"D:\work\app".into(),
            workdir: "/mnt/d/work/app".into(),
            ..spec()
        });
        assert!(has_pair(
            &run.args,
            "--mount",
            r"type=bind,source=D:\work\app,target=/mnt/d/work/app"
        ));
        assert!(has_pair(&run.args, "--workdir", "/mnt/d/work/app"));
        assert!(
            run.args
                .contains(&r"--label=pibox.project=D:\work\app".to_string())
        );
    }

    #[test]
    fn run_keeps_env_values_off_the_command_line() {
        let run = Docker::new("docker").run(&spec());
        assert!(has_pair(&run.args, "--env", "GH_TOKEN"));
        assert!(has_pair(&run.args, "--env", "TERM"));
        assert!(!run.args.iter().any(|a| a.contains("secret")));
        assert_eq!(
            run.env,
            vec![("GH_TOKEN".to_string(), "secret".to_string())]
        );
    }

    #[test]
    fn run_ends_with_extra_args_image_and_command() {
        let run = Docker::new("docker").run(&spec());
        let n = run.args.len();
        assert_eq!(
            &run.args[n - 6..],
            [
                "-p",
                "3000:3000",
                "pibox-501:abc",
                "pi",
                "--model",
                "local/m"
            ]
        );
    }

    #[test]
    fn no_tty_without_a_terminal() {
        let run = Docker::new("docker").run(&RunSpec {
            tty: false,
            ..spec()
        });
        assert!(!run.args.contains(&"--tty".to_string()));
    }

    #[test]
    fn mount_fields_with_commas_are_quoted() {
        assert_eq!(
            bind_mount("/a,b/\"c\"", "/x"),
            "type=bind,\"source=/a,b/\"\"c\"\"\",target=/x"
        );
    }

    #[test]
    fn build_reads_the_dockerfile_from_stdin() {
        let user = HostUser {
            name: "alice".into(),
            uid: 501,
            gid: 20,
        };
        let image = ImageSpec::new("FROM scratch\n".into(), &Sandbox::default(), &user);
        let build = Docker::new("docker").build(&image, false);
        assert_eq!(build.args.last().map(String::as_str), Some("-"));
        assert_eq!(build.stdin.as_deref(), Some("FROM scratch\n"));
        assert!(has_pair(&build.args, "--tag", &image.tag));
        assert!(has_pair(&build.args, "--build-arg", "USER_UID=501"));
        assert!(!build.args.contains(&"--no-cache".to_string()));

        let fresh = Docker::new("docker").build(&image, true);
        assert!(
            fresh.args.contains(&"--pull".to_string())
                && fresh.args.contains(&"--no-cache".to_string())
        );
    }

    #[test]
    fn the_docker_command_can_be_replaced() {
        let env = |k: &str| (k == DOCKER_ENV).then(|| "/opt/bin/docker".to_string());
        assert_eq!(Docker::from_env(&env).probe().program, "/opt/bin/docker");
        assert_eq!(Docker::from_env(&|_: &str| None).probe().program, "docker");
    }
}
