//! One pibox run: read the config, prepare the image and the home folder,
//! then hand the terminal to the container.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, ErrorKind, IsTerminal, Write};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::cli::{self, Command, Options};
use crate::config::{self, Config, EnvSource};
use crate::error::{Error, Result};
use crate::image::{self, HostUser, ImageSpec};
use crate::runtime::{self, RunSpec, Runtime};

pub const DATA_DIR_ENV: &str = "PIBOX_DATA_DIR";

/// Host variables passed to the container when set: the terminal's, so pi
/// draws, links and shows images as it does on the host, and pi's display
/// settings.
const PASSED_ENV: &[&str] = &[
    "TERM",
    "COLORTERM",
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    "LC_TERMINAL",
    "LC_TERMINAL_VERSION",
    "KITTY_WINDOW_ID",
    "WEZTERM_EXECUTABLE",
    "GHOSTTY_RESOURCES_DIR",
    "ITERM_SESSION_ID",
    "WT_SESSION",
    "TZ",
    "PI_IMAGE_PROTOCOL",
    "PI_TRUE_COLOR",
    "PI_HYPERLINKS",
    "PI_HARDWARE_CURSOR",
    "PI_TUI_ESC_TIMEOUT",
    "PI_CLEAR_ON_SHRINK",
    "PI_PROGRAM_STATUS",
    "PI_CACHE_RETENTION",
    "PI_OFFLINE",
];

/// Folders that are never a project: mounting one would hand the agent the
/// system, or mount over the container's own.
#[cfg(unix)]
const SYSTEM_DIRS: &[&str] = &[
    "/bin",
    "/boot",
    "/dev",
    "/etc",
    "/home",
    "/lib",
    "/lib64",
    "/opt",
    "/proc",
    "/root",
    "/run",
    "/sbin",
    "/srv",
    "/sys",
    "/tmp",
    "/usr",
    "/var",
    "/Applications",
    "/Library",
    "/System",
    "/Users",
    "/Volumes",
    "/private",
    "/private/etc",
    "/private/tmp",
    "/private/var",
];

/// Windows folders that are never a project. A drive's root is refused too.
#[cfg(windows)]
const SYSTEM_DIRS: &[&str] = &[
    r"C:\Windows",
    r"C:\Program Files",
    r"C:\Program Files (x86)",
    r"C:\ProgramData",
    r"C:\Users",
];

pub fn main(argv: Vec<OsString>) -> Result<ExitCode> {
    let argv = argv
        .into_iter()
        .map(|a| {
            a.into_string()
                .map_err(|a| Error::usage(format!("{a:?}: not valid UTF-8")))
        })
        .collect::<Result<Vec<_>>>()?;

    match cli::parse(&argv)? {
        Command::Help => print!("{}", cli::USAGE),
        Command::Version => println!("pibox {}", env!("CARGO_PKG_VERSION")),
        Command::InitConfig { config } => init_config(config.as_deref())?,
        Command::Run { options, dir, args } => return run(options, dir.as_deref(), args),
    }
    Ok(ExitCode::SUCCESS)
}

fn host_env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

fn run(options: Options, dir: Option<&str>, args: Vec<String>) -> Result<ExitCode> {
    let env = host_env;
    let cwd = std::env::current_dir()
        .map_err(|e| Error::new(format!("cannot read the current directory: {e}")))?;
    let project = resolve_project(dir, &cwd)?;
    if !options.allow_any_dir {
        check_project(&project, config::home_dir(&env).as_deref())?;
    }
    let project_str = utf8(&project)?;
    let workdir = container_path(&project_str)?;

    let config = match config::locate(options.config.as_deref(), &env) {
        Some((path, required)) => config::load(&path, required)?.unwrap_or_default(),
        None => Config::default(),
    };
    let runtime = runtime::select(&config.sandbox.runtime, &env)?;

    let dockerfile = match &config.sandbox.dockerfile {
        Some(path) => fs::read_to_string(path)
            .map_err(|e| Error::new(format!("sandbox.dockerfile {}: {e}", path.display())))?,
        None => image::DOCKERFILE.to_string(),
    };
    let image = ImageSpec::new(dockerfile, &config.sandbox, &HostUser::current());

    let home = data_dir(&env)?.join("home");
    let spec = RunSpec {
        name: container_name(&project),
        image: image.tag.clone(),
        project: project_str,
        workdir,
        home: utf8(&home)?,
        tty: io::stdin().is_terminal() && io::stdout().is_terminal(),
        env: container_env(&config, &env, host_timezone()),
        extra_args: config.sandbox.run_args.clone(),
        command: if options.shell {
            shell_command(args)
        } else {
            pi_command(config.model.as_deref(), args)
        },
    };
    let run = runtime.run(&spec);

    if options.dry_run {
        println!(
            "# image {} ({}; built when missing)",
            image.tag,
            runtime.name()
        );
        println!(
            "{} <<'DOCKERFILE'\n{}DOCKERFILE",
            runtime.build(&image, options.rebuild).display(),
            image.dockerfile
        );
        println!("{}", run.display());
        return Ok(ExitCode::SUCCESS);
    }

    prepare_home(&home, config.models_json(runtime.host_alias()).as_ref())?;
    probe(runtime.as_ref())?;
    ensure_image(runtime.as_ref(), &image, options.rebuild)?;

    let err = run.exec();
    Err(Error::with_code(
        format!("cannot run {}: {err}", run.program),
        127,
    ))
}

/// The project folder: the argument, or the current directory, with
/// symlinks resolved.
fn resolve_project(dir: Option<&str>, cwd: &Path) -> Result<PathBuf> {
    let Some(dir) = dir else {
        return Ok(cwd.to_path_buf());
    };
    let hint = || {
        format!(
            " (to give pi a message in the current folder: pibox . {})",
            runtime::shell_quote(dir)
        )
    };
    match canonical(&cwd.join(dir)) {
        Ok(path) if path.is_dir() => Ok(path),
        Ok(_) => Err(Error::usage(format!("{dir}: not a directory{}", hint()))),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            Err(Error::usage(format!("{dir}: no such directory{}", hint())))
        }
        Err(e) => Err(Error::usage(format!("{dir}: {e}"))),
    }
}

/// Refuse folders that hold much more than a project: `/`, the home
/// directory or one that contains it, and system folders.
fn check_project(project: &Path, home: Option<&Path>) -> Result<()> {
    let refuse = |what: &str| {
        Err(Error::usage(format!(
            "refusing to give the sandbox {} ({what}): the agent could read and change everything in it. \
             Pass --allow-any-dir to do it anyway.",
            project.display()
        )))
    };
    if project.parent().is_none() {
        return refuse("the root folder");
    }
    if let Some(home) = home {
        let home = canonical(home).unwrap_or_else(|_| home.to_path_buf());
        if home == project {
            return refuse("your home directory");
        }
        if home.starts_with(project) {
            return refuse("it contains your home directory");
        }
    }
    if SYSTEM_DIRS.iter().any(|d| project == Path::new(d)) {
        return refuse("a system folder");
    }
    Ok(())
}

/// `canonicalize`, but without the `\\?\` prefix it puts on Windows paths,
/// which container runtimes do not take.
fn canonical(path: &Path) -> io::Result<PathBuf> {
    let path = path.canonicalize()?;
    Ok(match path.to_str() {
        Some(s) if s.starts_with(r"\\?\") => PathBuf::from(strip_verbatim(s)),
        _ => path,
    })
}

fn strip_verbatim(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else {
        path.strip_prefix(r"\\?\").unwrap_or(path).to_string()
    }
}

/// Where the project is mounted in the container. On macOS and Linux that is
/// its own path. A Windows path has no place in a Linux container, so
/// `D:\work\app` becomes `/mnt/d/work/app`, as WSL names it.
fn container_path(project: &str) -> Result<String> {
    if cfg!(windows) {
        windows_container_path(project)
    } else {
        Ok(project.to_string())
    }
}

fn windows_container_path(path: &str) -> Result<String> {
    let drive = match path.as_bytes() {
        [d, b':'] | [d, b':', b'\\', ..] if d.is_ascii_alphabetic() => d.to_ascii_lowercase(),
        _ => {
            return Err(Error::usage(format!(
                "{path}: pibox mounts folders on a drive, such as D:\\work\\app, not network folders"
            )));
        }
    };
    let rest = path[2..].trim_matches('\\').replace('\\', "/");
    Ok(if rest.is_empty() {
        format!("/mnt/{}", drive as char)
    } else {
        format!("/mnt/{}/{rest}", drive as char)
    })
}

/// Where pibox keeps the container's home: `$PIBOX_DATA_DIR`, else
/// `$XDG_DATA_HOME/pibox`, else `~/.local/share/pibox`.
fn data_dir(env: &impl Fn(&str) -> Option<String>) -> Result<PathBuf> {
    if let Some(dir) = env(DATA_DIR_ENV).filter(|d| !d.is_empty()) {
        if !Path::new(&dir).is_absolute() {
            return Err(Error::new(format!(
                "{DATA_DIR_ENV} must be an absolute path, not {dir:?}"
            )));
        }
        return Ok(PathBuf::from(dir));
    }
    if let Some(dir) = env("XDG_DATA_HOME").filter(|d| Path::new(d).is_absolute()) {
        return Ok(Path::new(&dir).join("pibox"));
    }
    match config::home_dir(env) {
        Some(home) => Ok(home.join(".local").join("share").join("pibox")),
        None => Err(Error::new(format!("HOME is not set; set {DATA_DIR_ENV}"))),
    }
}

/// Create the home folder (and pi's folder in it, so the runtime does not
/// create it as root) and write pi's models.json from the config.
fn prepare_home(home: &Path, models: Option<&serde_json::Value>) -> Result<()> {
    let agent_dir = home.join(".pi").join("agent");
    create_private_dir(&agent_dir)
        .map_err(|e| Error::new(format!("cannot create {}: {e}", agent_dir.display())))?;

    if let Some(models) = models {
        let path = agent_dir.join("models.json");
        let text = serde_json::to_string_pretty(models).expect("JSON values serialize") + "\n";
        write_private(&path, &text)
            .map_err(|e| Error::new(format!("cannot write {}: {e}", path.display())))?;
    }
    Ok(())
}

/// Create a folder, and its parents, that only its owner can open. (On
/// Windows, folders in the user's profile are private already.)
fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(dir)
}

/// Write a file readable only by its owner, replacing it in one step.
fn write_private(path: &Path, text: &str) -> io::Result<()> {
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(&tmp)?;
    file.write_all(text.as_bytes())?;
    drop(file);
    fs::rename(&tmp, path)
}

fn probe(runtime: &dyn Runtime) -> Result<()> {
    let probe = runtime.probe();
    match probe.output() {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let reason = stderr
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("no answer");
            Err(Error::new(format!(
                "cannot reach {}: {}. Is it running?",
                runtime.name(),
                reason.trim()
            )))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Err(Error::new(format!(
            "{} not found. Install Docker (https://docs.docker.com/get-docker/) or set {}.",
            probe.program,
            runtime::DOCKER_ENV
        ))),
        Err(e) => Err(Error::new(format!("cannot run {}: {e}", probe.program))),
    }
}

fn ensure_image(runtime: &dyn Runtime, image: &ImageSpec, rebuild: bool) -> Result<()> {
    if !rebuild {
        let exists = runtime
            .image_exists(&image.tag)
            .output()
            .is_ok_and(|o| o.status.success());
        if exists {
            return Ok(());
        }
        eprintln!(
            "pibox: building the sandbox image {} (the first build takes a few minutes)",
            image.tag
        );
    } else {
        eprintln!("pibox: rebuilding the sandbox image {}", image.tag);
    }
    let build = runtime.build(image, rebuild);
    match build.status() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(Error::new(format!(
            "building the sandbox image failed ({status})"
        ))),
        Err(e) => Err(Error::new(format!("cannot run {}: {e}", build.program))),
    }
}

/// The container's environment: terminal and pi display variables from the
/// host, the variables the providers read, and `sandbox.env`.
fn container_env(
    config: &Config,
    env: &impl Fn(&str) -> Option<String>,
    timezone: Option<String>,
) -> BTreeMap<String, Option<String>> {
    let mut out = BTreeMap::new();
    for name in PASSED_ENV {
        if env(name).is_some() {
            out.insert(name.to_string(), None);
        }
    }
    if let (None, Some(tz)) = (env("TZ"), timezone) {
        out.insert("TZ".into(), Some(tz));
    }
    for name in config.provider_env_refs() {
        if env(&name).is_some() {
            out.insert(name, None);
        } else {
            eprintln!("pibox: warning: the providers read ${name}, which is not set");
        }
    }
    for (name, value) in &config.sandbox.env {
        match config::env_source(value) {
            EnvSource::Literal(value) => {
                out.insert(name.clone(), Some(value));
            }
            EnvSource::Host(source) => match env(&source) {
                Some(value) => {
                    out.insert(name.clone(), Some(value));
                }
                None => eprintln!(
                    "pibox: warning: sandbox.env.{name} reads ${source}, which is not set"
                ),
            },
        }
    }
    out
}

/// pi with its arguments, and the config's model unless they choose one.
fn pi_command(model: Option<&str>, args: Vec<String>) -> Vec<String> {
    let chooses_model = args.iter().any(|a| {
        matches!(a.as_str(), "--model" | "--models")
            || a.starts_with("--model=")
            || a.starts_with("--models=")
    });
    let mut command = vec!["pi".to_string()];
    if let (Some(model), false) = (model, chooses_model) {
        command.extend(["--model".to_string(), model.to_string()]);
    }
    command.extend(args);
    command
}

fn shell_command(args: Vec<String>) -> Vec<String> {
    if args.is_empty() {
        vec!["bash".into(), "-l".into()]
    } else {
        args
    }
}

/// `pibox-<folder>-<unique>`: recognizable in `docker ps`, and unique so
/// sessions in the same folder can run side by side.
fn container_name(project: &Path) -> String {
    let base: String = project
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .take(40)
        .collect();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let unique = (std::process::id() << 16) ^ nanos;
    if base.is_empty() {
        format!("pibox-{unique:x}")
    } else {
        format!("pibox-{base}-{unique:x}")
    }
}

/// The host's time zone, from where /etc/localtime points (macOS and most
/// Linux systems), so times in the container match the host's.
fn host_timezone() -> Option<String> {
    timezone_from_link(&fs::read_link("/etc/localtime").ok()?.to_string_lossy())
}

fn timezone_from_link(target: &str) -> Option<String> {
    let (_, zone) = target.split_once("zoneinfo/")?;
    let valid = !zone.is_empty()
        && !zone.contains("..")
        && zone
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/_+-".contains(c));
    valid.then(|| zone.to_string())
}

fn utf8(path: &Path) -> Result<String> {
    path.to_str()
        .map(str::to_string)
        .ok_or_else(|| Error::new(format!("{}: pibox needs paths in UTF-8", path.display())))
}

fn init_config(flag: Option<&Path>) -> Result<()> {
    let Some((path, _)) = config::locate(flag, &host_env) else {
        return Err(Error::new("HOME is not set; pass --config FILE"));
    };
    if path.exists() {
        return Err(Error::new(format!("{} already exists", path.display())));
    }
    if let Some(dir) = path.parent() {
        create_private_dir(dir)
            .map_err(|e| Error::new(format!("cannot create {}: {e}", dir.display())))?;
    }
    write_private(&path, config::EXAMPLE)
        .map_err(|e| Error::new(format!("cannot write {}: {e}", path.display())))?;
    println!(
        "Wrote {}. Edit its providers and model, then run pibox.",
        path.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn pi_gets_the_config_model_unless_the_arguments_choose_one() {
        assert_eq!(
            pi_command(Some("a/b"), strings(&["hi"])),
            strings(&["pi", "--model", "a/b", "hi"])
        );
        assert_eq!(pi_command(None, strings(&["hi"])), strings(&["pi", "hi"]));
        for args in [
            &["--model", "x"][..],
            &["--model=x"],
            &["--models", "x,y"],
            &["--models=x"],
        ] {
            let args = strings(args);
            let mut want = strings(&["pi"]);
            want.extend(args.clone());
            assert_eq!(pi_command(Some("a/b"), args), want);
        }
    }

    #[test]
    fn shell_runs_bash_or_the_given_command() {
        assert_eq!(shell_command(vec![]), strings(&["bash", "-l"]));
        assert_eq!(
            shell_command(strings(&["npm", "test"])),
            strings(&["npm", "test"])
        );
    }

    #[test]
    #[cfg(unix)]
    fn project_guard() {
        let home = Path::new("/home/alice");
        assert!(check_project(Path::new("/home/alice/app"), Some(home)).is_ok());
        assert!(check_project(Path::new("/srv/data/app"), Some(home)).is_ok());
        assert!(check_project(Path::new("/"), Some(home)).is_err());
        assert!(check_project(Path::new("/home/alice"), Some(home)).is_err());
        assert!(check_project(Path::new("/home"), Some(home)).is_err());
        assert!(check_project(Path::new("/etc"), None).is_err());
        assert!(check_project(Path::new("/usr"), None).is_err());
    }

    #[test]
    #[cfg(windows)]
    fn windows_project_guard() {
        let home = Path::new(r"C:\Users\alice");
        assert!(check_project(Path::new(r"C:\Users\alice\app"), Some(home)).is_ok());
        assert!(check_project(Path::new(r"D:\work\app"), Some(home)).is_ok());
        assert!(check_project(Path::new(r"D:\"), Some(home)).is_err());
        assert!(check_project(Path::new(r"C:\Users\alice"), Some(home)).is_err());
        assert!(check_project(Path::new(r"C:\Users"), Some(home)).is_err());
        assert!(check_project(Path::new(r"C:\Windows"), None).is_err());
    }

    #[test]
    fn windows_paths_get_a_container_path() {
        let path = |p: &str| windows_container_path(p).unwrap();
        assert_eq!(path(r"D:\work\app"), "/mnt/d/work/app");
        assert_eq!(
            path(r"c:\Users\Alice\My Projects\x"),
            "/mnt/c/Users/Alice/My Projects/x"
        );
        assert_eq!(path(r"E:\"), "/mnt/e");
        assert!(windows_container_path(r"\\server\share\app").is_err());
        assert!(windows_container_path("/Users/alice/app").is_err());
    }

    #[test]
    fn verbatim_prefixes_are_dropped() {
        assert_eq!(strip_verbatim(r"\\?\D:\work"), r"D:\work");
        assert_eq!(strip_verbatim(r"\\?\UNC\srv\share"), r"\\srv\share");
        assert_eq!(strip_verbatim("/Users/alice"), "/Users/alice");
    }

    #[test]
    fn project_resolution() {
        let cwd = canonical(&std::env::temp_dir()).unwrap();
        assert_eq!(resolve_project(None, &cwd).unwrap(), cwd);
        assert_eq!(resolve_project(Some("."), &cwd).unwrap(), cwd);
        let err = resolve_project(Some("fix the tests"), &cwd)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("no such directory") && err.contains("pibox . 'fix the tests'"),
            "{err}"
        );
    }

    #[test]
    #[cfg(unix)]
    fn data_dir_order() {
        let env = |k: &str| match k {
            "HOME" => Some("/h".to_string()),
            "XDG_DATA_HOME" => Some("/x".to_string()),
            _ => None,
        };
        assert_eq!(data_dir(&env).unwrap(), PathBuf::from("/x/pibox"));
        let env = |k: &str| (k == "HOME").then(|| "/h".to_string());
        assert_eq!(
            data_dir(&env).unwrap(),
            PathBuf::from("/h/.local/share/pibox")
        );
        let env = |k: &str| (k == DATA_DIR_ENV).then(|| "/d".to_string());
        assert_eq!(data_dir(&env).unwrap(), PathBuf::from("/d"));
        let env = |k: &str| (k == DATA_DIR_ENV).then(|| "rel".to_string());
        assert!(data_dir(&env).is_err());
    }

    #[test]
    fn container_env_combines_terminal_providers_and_config() {
        let config = config::parse(
            r#"{"providers": {"p": {"apiKey": "$P_KEY"}, "q": {"apiKey": "$MISSING"}},
                "sandbox": {"env": {"GH_TOKEN": "$GITHUB_TOKEN", "MODE": "dev", "GONE": "$NOPE"}}}"#,
        )
        .unwrap();
        let env = |k: &str| match k {
            "TERM" | "P_KEY" => Some("v".to_string()),
            "GITHUB_TOKEN" => Some("ghp".to_string()),
            _ => None,
        };
        let got = container_env(&config, &env, Some("Europe/Berlin".into()));
        let want = BTreeMap::from([
            ("GH_TOKEN".to_string(), Some("ghp".to_string())),
            ("MODE".to_string(), Some("dev".to_string())),
            ("P_KEY".to_string(), None),
            ("TERM".to_string(), None),
            ("TZ".to_string(), Some("Europe/Berlin".to_string())),
        ]);
        assert_eq!(got, want);
    }

    #[test]
    fn the_host_tz_wins_over_localtime() {
        let env = |k: &str| (k == "TZ").then(|| "UTC".to_string());
        let got = container_env(&Config::default(), &env, Some("Europe/Berlin".into()));
        assert_eq!(got.get("TZ"), Some(&None));
    }

    #[test]
    fn timezones() {
        assert_eq!(
            timezone_from_link("/var/db/timezone/zoneinfo/Europe/Berlin").as_deref(),
            Some("Europe/Berlin")
        );
        assert_eq!(
            timezone_from_link("/usr/share/zoneinfo/America/New_York").as_deref(),
            Some("America/New_York")
        );
        assert_eq!(
            timezone_from_link("../usr/share/zoneinfo/Etc/GMT+3").as_deref(),
            Some("Etc/GMT+3")
        );
        assert_eq!(timezone_from_link("/etc/foo"), None);
        assert_eq!(timezone_from_link("/zoneinfo/../x"), None);
    }

    #[test]
    fn container_names() {
        let name = container_name(Path::new("/Users/a/My App"));
        assert!(name.starts_with("pibox-my-app-"), "{name}");
        assert!(
            name.chars()
                .all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
        );
        assert!(container_name(Path::new("/")).starts_with("pibox-"));
    }

    #[test]
    fn prepare_home_writes_a_private_models_json() {
        let home = std::env::temp_dir().join(format!("pibox-home-test-{}", std::process::id()));
        let models = serde_json::json!({"providers": {"p": {"apiKey": "k"}}});
        prepare_home(&home, Some(&models)).unwrap();
        let path = home.join(".pi/agent/models.json");
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&text).unwrap(),
            models
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        prepare_home(&home, None).unwrap();
        assert!(
            path.exists(),
            "without providers, models.json is left alone"
        );
        fs::remove_dir_all(&home).unwrap();
    }
}
