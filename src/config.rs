//! The config file: model providers for pi and settings for the sandbox.
//!
//! ```json
//! {
//!   "model": "local/qwen-coder",
//!   "providers": { "local": { "baseUrl": "http://localhost:8080/v1", ... } },
//!   "sandbox": { "packages": ["postgresql-client"], "env": { "GH_TOKEN": "$GH_TOKEN" } }
//! }
//! ```
//!
//! `providers` is pi's `models.json` format and is passed to pi as is, except
//! that a loopback `baseUrl` is pointed at the host (inside the container,
//! localhost is the container).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::error::{Error, Result};

pub const CONFIG_ENV: &str = "PIBOX_CONFIG";
pub const DEFAULT_RUNTIME: &str = "docker";
pub const DEFAULT_BASE_IMAGE: &str = "node:24-bookworm";
pub const DEFAULT_PI_VERSION: &str = "latest";

/// The toolchains the built-in image can add, in the order it installs them.
/// All of them by default; Node.js, Python and C are always there.
pub const TOOLCHAINS: &[&str] = &["rust", "go"];

/// The example written by `pibox --init-config`.
pub const EXAMPLE: &str = include_str!("../pibox.example.json");

/// Variables `sandbox.env` may not set: the image sets them for the
/// container. `DOCKER_*` would also change the docker command itself, which
/// receives the values in its environment.
const RESERVED_ENV: &[&str] = &["HOME", "USER", "PATH"];
const RESERVED_ENV_PREFIX: &str = "DOCKER_";

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// pi's default model, as `provider/id`. pi's `--model` overrides it.
    #[serde(default)]
    pub model: Option<String>,
    /// Model providers in pi's `models.json` format.
    #[serde(default)]
    pub providers: Map<String, Value>,
    #[serde(default)]
    pub sandbox: Sandbox,
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Sandbox {
    /// The container runtime. Only "docker" for now.
    pub runtime: String,
    /// The image the sandbox image is built on: Debian or Ubuntu, with
    /// Node.js 22.19 or later.
    pub base_image: String,
    /// The pi version to install: an npm version or tag.
    pub pi_version: String,
    /// More apt packages for the image.
    pub packages: Vec<String>,
    /// Toolchains for the image, from `TOOLCHAINS`.
    pub toolchains: Vec<String>,
    /// A Dockerfile to use instead of the built-in one, relative to the
    /// config file.
    pub dockerfile: Option<PathBuf>,
    /// Environment variables for the container. A value of `$NAME` or
    /// `${NAME}` takes the host's variable NAME; `$$` starts a literal `$`.
    pub env: BTreeMap<String, String>,
    /// Extra arguments for `docker run`, such as `["-p", "3000:3000"]`.
    pub run_args: Vec<String>,
}

impl Default for Sandbox {
    fn default() -> Self {
        Self {
            runtime: DEFAULT_RUNTIME.into(),
            base_image: DEFAULT_BASE_IMAGE.into(),
            pi_version: DEFAULT_PI_VERSION.into(),
            packages: Vec::new(),
            toolchains: TOOLCHAINS.iter().map(|t| t.to_string()).collect(),
            dockerfile: None,
            env: BTreeMap::new(),
            run_args: Vec::new(),
        }
    }
}

/// Where a `sandbox.env` value comes from.
#[derive(Debug, PartialEq, Eq)]
pub enum EnvSource {
    Literal(String),
    Host(String),
}

/// Where the config file is and whether it has to exist: one named by the
/// command line or `PIBOX_CONFIG` must, the default one may be missing.
pub fn locate(
    flag: Option<&Path>,
    env: &impl Fn(&str) -> Option<String>,
) -> Option<(PathBuf, bool)> {
    if let Some(path) = flag {
        return Some((path.to_path_buf(), true));
    }
    if let Some(path) = env(CONFIG_ENV).filter(|p| !p.is_empty()) {
        return Some((PathBuf::from(path), true));
    }
    default_path(env).map(|path| (path, false))
}

/// `$XDG_CONFIG_HOME/pibox/config.json`, else `~/.config/pibox/config.json`.
pub fn default_path(env: &impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let base = match env("XDG_CONFIG_HOME").filter(|d| Path::new(d).is_absolute()) {
        Some(dir) => PathBuf::from(dir),
        None => home_dir(env)?.join(".config"),
    };
    Some(base.join("pibox").join("config.json"))
}

/// The user's home folder: `$HOME`, else, on Windows, `%USERPROFILE%`.
pub fn home_dir(env: &impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let absolute = |dir: &String| Path::new(dir).is_absolute();
    env("HOME")
        .filter(absolute)
        .or_else(|| {
            env("USERPROFILE")
                .filter(|_| cfg!(windows))
                .filter(absolute)
        })
        .map(PathBuf::from)
}

/// Read and check the config file. `Ok(None)` when it is optional and missing.
pub fn load(path: &Path, required: bool) -> Result<Option<Config>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            if required {
                return Err(Error::new(format!("{}: no such file", path.display())));
            }
            return Ok(None);
        }
        Err(e) => return Err(Error::new(format!("{}: {e}", path.display()))),
    };
    let mut config = parse(&text).map_err(|e| Error::new(format!("{}: {e}", path.display())))?;
    if let (Some(file), Some(dir)) = (&config.sandbox.dockerfile, path.parent()) {
        config.sandbox.dockerfile = Some(dir.join(file));
    }
    Ok(Some(config))
}

pub fn parse(text: &str) -> Result<Config> {
    let config: Config = serde_json::from_str(text).map_err(|e| Error::new(e.to_string()))?;
    config.validate()?;
    Ok(config)
}

impl Config {
    fn validate(&self) -> Result<()> {
        if self.model.as_deref().is_some_and(|m| m.trim().is_empty()) {
            return Err(Error::new("\"model\" is empty"));
        }
        for (name, provider) in &self.providers {
            if !provider.is_object() {
                return Err(Error::new(format!(
                    "providers.{name} must be an object (pi's models.json provider format)"
                )));
            }
        }

        let sandbox = &self.sandbox;
        if sandbox.base_image.is_empty() || sandbox.base_image.contains(char::is_whitespace) {
            return Err(Error::new(format!(
                "sandbox.baseImage {:?} is not an image name",
                sandbox.base_image
            )));
        }
        let version = &sandbox.pi_version;
        let version_ok = !version.is_empty()
            && !version.starts_with('-')
            && version
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._^~*+-".contains(c));
        if !version_ok {
            return Err(Error::new(format!(
                "sandbox.piVersion {:?} is not an npm version or tag",
                sandbox.pi_version
            )));
        }
        for package in &sandbox.packages {
            if !is_token(package, ".+:=~_-") {
                return Err(Error::new(format!(
                    "sandbox.packages: {package:?} is not an apt package name"
                )));
            }
        }
        for toolchain in &sandbox.toolchains {
            if !TOOLCHAINS.contains(&toolchain.as_str()) {
                return Err(Error::new(format!(
                    "sandbox.toolchains: {toolchain:?} is not one of {}",
                    TOOLCHAINS.join(", ")
                )));
            }
        }
        for name in sandbox.env.keys() {
            if !is_env_name(name) {
                return Err(Error::new(format!(
                    "sandbox.env: {name:?} is not a variable name"
                )));
            }
            if RESERVED_ENV.contains(&name.as_str()) || name.starts_with(RESERVED_ENV_PREFIX) {
                return Err(Error::new(format!("sandbox.env: pibox sets {name} itself")));
            }
        }
        Ok(())
    }

    /// pi's `models.json` for the container, with loopback addresses pointed
    /// at `host_alias`. None when the config has no providers.
    pub fn models_json(&self, host_alias: &str) -> Option<Value> {
        if self.providers.is_empty() {
            return None;
        }
        let mut providers = self.providers.clone();
        for provider in providers.values_mut() {
            if let Some(Value::String(url)) = provider.get_mut("baseUrl")
                && let Some(rewritten) = rewrite_loopback(url, host_alias)
            {
                *url = rewritten;
            }
        }
        Some(json!({ "providers": providers }))
    }

    /// Host variables the providers read through `$NAME` in an `apiKey` or a
    /// header. pi resolves them in the container, so they have to be passed in.
    pub fn provider_env_refs(&self) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        for provider in self.providers.values() {
            collect_env_refs(provider, &mut names);
        }
        names
    }
}

fn collect_env_refs(value: &Value, names: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                match (key.as_str(), value) {
                    ("apiKey", Value::String(s)) => names.extend(env_refs(s)),
                    ("headers", Value::Object(headers)) => {
                        for header in headers.values() {
                            if let Value::String(s) = header {
                                names.extend(env_refs(s));
                            }
                        }
                    }
                    _ => collect_env_refs(value, names),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|v| collect_env_refs(v, names)),
        _ => {}
    }
}

/// The variables a pi config value reads: `$NAME` and `${NAME}`. `$$` and
/// `$!` are escapes, and a value starting with `!` is a command.
pub fn env_refs(value: &str) -> Vec<String> {
    let mut names = Vec::new();
    if value.starts_with('!') {
        return names;
    }
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '$' {
            continue;
        }
        match chars.peek().copied() {
            Some('$' | '!') => {
                chars.next();
            }
            Some('{') => {
                chars.next();
                let mut name = String::new();
                let mut closed = false;
                for c in chars.by_ref() {
                    if c == '}' {
                        closed = true;
                        break;
                    }
                    name.push(c);
                }
                if closed && is_env_name(&name) {
                    names.push(name);
                }
            }
            Some(c) if c == '_' || c.is_ascii_alphabetic() => {
                let mut name = String::new();
                while let Some(&c) = chars.peek() {
                    if c != '_' && !c.is_ascii_alphanumeric() {
                        break;
                    }
                    name.push(c);
                    chars.next();
                }
                names.push(name);
            }
            _ => {}
        }
    }
    names
}

/// Read a `sandbox.env` value: `$NAME` or `${NAME}` is the host's variable.
pub fn env_source(value: &str) -> EnvSource {
    if let Some(rest) = value.strip_prefix("$$") {
        return EnvSource::Literal(format!("${rest}"));
    }
    let name = value
        .strip_prefix("${")
        .and_then(|v| v.strip_suffix('}'))
        .or_else(|| value.strip_prefix('$'));
    match name {
        Some(name) if is_env_name(name) => EnvSource::Host(name.to_string()),
        _ => EnvSource::Literal(value.to_string()),
    }
}

/// Point a URL whose host is a loopback address at `alias`, keeping the rest.
pub fn rewrite_loopback(url: &str, alias: &str) -> Option<String> {
    let authority_start = url.find("://")? + 3;
    let rest = &url[authority_start..];
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let host_start = authority.rfind('@').map_or(0, |i| i + 1);
    let host_port = &authority[host_start..];
    let host_len = if host_port.starts_with('[') {
        host_port.find(']')? + 1
    } else {
        host_port.find(':').unwrap_or(host_port.len())
    };
    if !is_loopback(&host_port[..host_len]) {
        return None;
    }
    let start = authority_start + host_start;
    Some(format!(
        "{}{alias}{}",
        &url[..start],
        &url[start + host_len..]
    ))
}

fn is_loopback(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    if matches!(host.as_str(), "localhost" | "[::1]" | "0.0.0.0") {
        return true;
    }
    host.strip_prefix("127.").is_some_and(|rest| {
        let parts: Vec<&str> = rest.split('.').collect();
        parts.len() == 3
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    })
}

pub fn is_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c == '_' || c.is_ascii_alphabetic())
        && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

/// Starts with a letter or digit, then letters, digits and `extra`. Values
/// checked with it reach a shell in the Dockerfile, so nothing else passes.
fn is_token(value: &str, extra: &str) -> bool {
    let mut chars = value.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_example_parses() {
        let config = parse(EXAMPLE).unwrap();
        assert_eq!(config.model.as_deref(), Some("local/MODEL-ID"));
        assert_eq!(config.sandbox.runtime, "docker");
        assert_eq!(config.sandbox.base_image, DEFAULT_BASE_IMAGE);
    }

    #[test]
    fn an_empty_object_is_all_defaults() {
        let config = parse("{}").unwrap();
        assert!(config.model.is_none() && config.providers.is_empty());
        assert_eq!(config.sandbox.pi_version, "latest");
        assert_eq!(config.sandbox.toolchains, TOOLCHAINS);
        assert!(config.models_json("h").is_none());
    }

    #[test]
    fn unknown_fields_are_errors() {
        assert!(parse(r#"{"modle": "x"}"#).is_err());
        assert!(parse(r#"{"sandbox": {"basImage": "x"}}"#).is_err());
    }

    #[test]
    fn providers_must_be_objects() {
        assert!(parse(r#"{"providers": {"a": "x"}}"#).is_err());
    }

    #[test]
    fn values_that_reach_the_dockerfile_are_checked() {
        assert!(
            parse(r#"{"sandbox": {"packages": ["postgresql-client", "libfoo=1.2-3"]}}"#).is_ok()
        );
        assert!(parse(r#"{"sandbox": {"packages": ["a; rm -rf /"]}}"#).is_err());
        assert!(parse(r#"{"sandbox": {"packages": ["-o"]}}"#).is_err());
        assert!(parse(r#"{"sandbox": {"piVersion": "^1.8.0"}}"#).is_ok());
        assert!(parse(r#"{"sandbox": {"piVersion": "$(id)"}}"#).is_err());
        assert!(parse(r#"{"sandbox": {"baseImage": "a b"}}"#).is_err());
        assert!(parse(r#"{"sandbox": {"toolchains": ["go"]}}"#).is_ok());
        assert!(parse(r#"{"sandbox": {"toolchains": []}}"#).is_ok());
        assert!(parse(r#"{"sandbox": {"toolchains": ["java"]}}"#).is_err());
        assert!(parse(r#"{"sandbox": {"toolchains": ["rust go"]}}"#).is_err());
    }

    #[test]
    fn env_names_are_checked() {
        assert!(parse(r#"{"sandbox": {"env": {"GH_TOKEN": "$GH_TOKEN"}}}"#).is_ok());
        assert!(parse(r#"{"sandbox": {"env": {"1X": "a"}}}"#).is_err());
        assert!(parse(r#"{"sandbox": {"env": {"HOME": "/x"}}}"#).is_err());
        assert!(parse(r#"{"sandbox": {"env": {"DOCKER_HOST": "x"}}}"#).is_err());
    }

    #[test]
    fn loopback_urls_point_at_the_host() {
        let alias = "host.docker.internal";
        let cases = [
            (
                "http://localhost:11434/v1",
                Some("http://host.docker.internal:11434/v1"),
            ),
            (
                "http://127.0.0.1/v1",
                Some("http://host.docker.internal/v1"),
            ),
            (
                "http://[::1]:8080",
                Some("http://host.docker.internal:8080"),
            ),
            (
                "http://user:pw@LOCALHOST:1/x",
                Some("http://user:pw@host.docker.internal:1/x"),
            ),
            (
                "http://0.0.0.0:8080/v1?x=localhost",
                Some("http://host.docker.internal:8080/v1?x=localhost"),
            ),
            ("https://api.example.com/v1", None),
            ("http://localhost.example.com/v1", None),
            ("http://192.168.0.10:8080/v1", None),
            ("http://127.0.0/v1", None),
            ("not a url", None),
        ];
        for (url, want) in cases {
            assert_eq!(rewrite_loopback(url, alias).as_deref(), want, "{url}");
        }
    }

    #[test]
    fn models_json_rewrites_base_urls_only() {
        let config = parse(
            r#"{"providers": {
                "a": {"baseUrl": "http://localhost:8080/v1", "apiKey": "none", "models": [{"id": "m"}]},
                "b": {"baseUrl": "https://api.example.com/v1"}
            }}"#,
        )
        .unwrap();
        let models = config.models_json("host.docker.internal").unwrap();
        assert_eq!(
            models["providers"]["a"]["baseUrl"],
            "http://host.docker.internal:8080/v1"
        );
        assert_eq!(models["providers"]["a"]["models"][0]["id"], "m");
        assert_eq!(
            models["providers"]["b"]["baseUrl"],
            "https://api.example.com/v1"
        );
    }

    #[test]
    fn env_refs_follow_pi_syntax() {
        assert_eq!(env_refs("$OPENAI_KEY"), vec!["OPENAI_KEY"]);
        assert_eq!(env_refs("Bearer ${TOKEN}"), vec!["TOKEN"]);
        assert_eq!(env_refs("a$A-$B_2"), vec!["A", "B_2"]);
        assert!(env_refs("$$NOT").is_empty());
        assert!(env_refs("$!x").is_empty());
        assert!(env_refs("!cat $HOME/key").is_empty());
        assert!(env_refs("literal-key").is_empty());
        assert!(env_refs("${unclosed").is_empty());
    }

    #[test]
    fn provider_env_refs_cover_api_keys_and_headers() {
        let config = parse(
            r#"{"providers": {
                "a": {"apiKey": "$KEY_A", "headers": {"X-Org": "${ORG}"}},
                "b": {"apiKey": "none", "models": [{"id": "m", "headers": {"X": "$MODEL_H"}}]}
            }}"#,
        )
        .unwrap();
        let names: Vec<_> = config.provider_env_refs().into_iter().collect();
        assert_eq!(names, vec!["KEY_A", "MODEL_H", "ORG"]);
    }

    #[test]
    fn env_values() {
        assert_eq!(env_source("$GH_TOKEN"), EnvSource::Host("GH_TOKEN".into()));
        assert_eq!(
            env_source("${GH_TOKEN}"),
            EnvSource::Host("GH_TOKEN".into())
        );
        assert_eq!(env_source("$$HOME"), EnvSource::Literal("$HOME".into()));
        assert_eq!(env_source("plain"), EnvSource::Literal("plain".into()));
        assert_eq!(
            env_source("$not a name"),
            EnvSource::Literal("$not a name".into())
        );
    }

    #[test]
    #[cfg(unix)]
    fn home_is_home_and_userprofile_counts_only_on_windows() {
        let env = |k: &str| (k == "HOME").then(|| "/h".to_string());
        assert_eq!(home_dir(&env), Some(PathBuf::from("/h")));
        let env = |k: &str| (k == "HOME").then(|| "relative".to_string());
        assert_eq!(home_dir(&env), None);
        let env = |k: &str| (k == "USERPROFILE").then(|| "/u".to_string());
        assert_eq!(home_dir(&env), None);
    }

    #[test]
    #[cfg(windows)]
    fn userprofile_stands_in_for_home_on_windows() {
        let env = |k: &str| (k == "USERPROFILE").then(|| r"C:\Users\alice".to_string());
        assert_eq!(home_dir(&env), Some(PathBuf::from(r"C:\Users\alice")));
        assert_eq!(
            default_path(&env),
            Some(PathBuf::from(r"C:\Users\alice\.config\pibox\config.json"))
        );
    }

    #[test]
    #[cfg(unix)]
    fn locate_prefers_flag_then_env_then_default() {
        let env = |k: &str| match k {
            "HOME" => Some("/home/u".to_string()),
            "PIBOX_CONFIG" => Some("/env.json".to_string()),
            _ => None,
        };
        assert_eq!(
            locate(Some(Path::new("/f.json")), &env),
            Some((PathBuf::from("/f.json"), true))
        );
        assert_eq!(locate(None, &env), Some((PathBuf::from("/env.json"), true)));

        let env = |k: &str| (k == "HOME").then(|| "/home/u".to_string());
        assert_eq!(
            locate(None, &env),
            Some((PathBuf::from("/home/u/.config/pibox/config.json"), false))
        );

        let env = |k: &str| match k {
            "HOME" => Some("/home/u".to_string()),
            "XDG_CONFIG_HOME" => Some("/xdg".to_string()),
            _ => None,
        };
        assert_eq!(
            default_path(&env),
            Some(PathBuf::from("/xdg/pibox/config.json"))
        );
    }

    #[test]
    fn load_resolves_the_dockerfile_next_to_the_config() {
        let dir = std::env::temp_dir().join(format!("pibox-config-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        fs::write(&path, r#"{"sandbox": {"dockerfile": "my.Dockerfile"}}"#).unwrap();
        let config = load(&path, true).unwrap().unwrap();
        assert_eq!(config.sandbox.dockerfile, Some(dir.join("my.Dockerfile")));
        assert!(load(&dir.join("missing.json"), false).unwrap().is_none());
        assert!(load(&dir.join("missing.json"), true).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
