//! The sandbox image: the Dockerfile, its build arguments and its tag.

use crate::config::{Sandbox, TOOLCHAINS};

/// The built-in Dockerfile.
pub const DOCKERFILE: &str = include_str!("../docker/Dockerfile");

/// The npm package that provides pi.
pub const PI_PACKAGE: &str = "@earendil-works/pi-coding-agent";

/// The home folder in the container. pibox mounts its persistent home here.
pub const CONTAINER_HOME: &str = "/home/pi";

/// The label on everything pibox creates.
pub const LABEL: &str = "pibox";

/// The user name when the host's cannot be used in the container.
pub const FALLBACK_USER_NAME: &str = "piuser";

/// Debian's system accounts: the image build would delete one that the
/// host user's name matched.
const SYSTEM_USERS: &[&str] = &[
    "root", "daemon", "bin", "sys", "sync", "games", "man", "lp", "mail", "news", "uucp", "proxy",
    "www-data", "backup", "list", "irc", "gnats", "nobody", "_apt",
];

/// The host user, recreated in the image so the files the agent writes are
/// the user's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostUser {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
}

impl HostUser {
    #[cfg(unix)]
    pub fn current() -> Self {
        // SAFETY: getuid and getgid cannot fail and have no side effects.
        let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
        if uid == 0 {
            return Self {
                name: "root".into(),
                uid,
                gid,
            };
        }
        let name = std::env::var("USER")
            .or_else(|_| std::env::var("LOGNAME"))
            .ok();
        Self {
            name: sanitize_user_name(name.as_deref()),
            uid,
            gid,
        }
    }

    /// Windows users have no uid or gid. Any user in the container can
    /// write to a mounted Windows folder, so the usual first user's ids do.
    #[cfg(windows)]
    pub fn current() -> Self {
        let name = std::env::var("USERNAME").ok().map(|n| n.to_lowercase());
        Self {
            name: sanitize_user_name(name.as_deref()),
            uid: WINDOWS_UID,
            gid: WINDOWS_UID,
        }
    }
}

/// The uid and gid of the container user on Windows.
#[cfg(windows)]
const WINDOWS_UID: u32 = 1000;

/// The host user name if it is a portable Linux user name that is not a
/// system account, otherwise `piuser`. It reaches the Dockerfile's shell, so
/// nothing else gets through.
pub fn sanitize_user_name(name: Option<&str>) -> String {
    let valid = |n: &str| {
        let mut chars = n.chars();
        n.len() <= 32
            && matches!(chars.next(), Some(c) if c == '_' || c.is_ascii_lowercase())
            && chars.all(|c| c == '_' || c == '-' || c.is_ascii_lowercase() || c.is_ascii_digit())
            && !SYSTEM_USERS.contains(&n)
    };
    match name {
        Some(n) if valid(n) => n.to_string(),
        _ => FALLBACK_USER_NAME.to_string(),
    }
}

/// What to build and what to call it.
#[derive(Debug, Clone)]
pub struct ImageSpec {
    pub tag: String,
    pub dockerfile: String,
    pub build_args: Vec<(String, String)>,
}

impl ImageSpec {
    pub fn new(dockerfile: String, sandbox: &Sandbox, user: &HostUser) -> Self {
        // A checkout on Windows may have CRLF line ends: same file, same tag.
        let dockerfile = dockerfile.replace("\r\n", "\n");
        let build_args: Vec<(String, String)> = [
            ("BASE_IMAGE", sandbox.base_image.clone()),
            ("PI_PACKAGE", PI_PACKAGE.to_string()),
            ("PI_VERSION", sandbox.pi_version.clone()),
            ("EXTRA_PACKAGES", sandbox.packages.join(" ")),
            ("TOOLCHAINS", toolchains(sandbox)),
            ("USER_NAME", user.name.clone()),
            ("USER_UID", user.uid.to_string()),
            ("USER_GID", user.gid.to_string()),
            ("PIBOX_HOME", CONTAINER_HOME.to_string()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();

        let mut key = dockerfile.clone();
        for (k, v) in &build_args {
            key.push_str(&format!("\0{k}={v}"));
        }
        let tag = format!("pibox-{}:{:016x}", user.uid, fnv1a64(key.as_bytes()));
        Self {
            tag,
            dockerfile,
            build_args,
        }
    }
}

/// The known toolchains the config asks for, in a fixed order: the order in
/// the config and repeats do not change the image.
fn toolchains(sandbox: &Sandbox) -> String {
    TOOLCHAINS
        .iter()
        .copied()
        .filter(|t| sandbox.toolchains.iter().any(|c| c == t))
        .collect::<Vec<_>>()
        .join(" ")
}

/// FNV-1a: a stable hash for the image tag. Not for security.
fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &b| {
        (hash ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user() -> HostUser {
        HostUser {
            name: "alice".into(),
            uid: 501,
            gid: 20,
        }
    }

    #[test]
    fn user_names() {
        assert_eq!(sanitize_user_name(Some("alice")), "alice");
        assert_eq!(sanitize_user_name(Some("_svc-2")), "_svc-2");
        assert_eq!(sanitize_user_name(Some("Alice")), FALLBACK_USER_NAME);
        assert_eq!(sanitize_user_name(Some("a b")), FALLBACK_USER_NAME);
        assert_eq!(sanitize_user_name(Some("x$(id)")), FALLBACK_USER_NAME);
        assert_eq!(sanitize_user_name(Some("root")), FALLBACK_USER_NAME);
        assert_eq!(sanitize_user_name(Some("")), FALLBACK_USER_NAME);
        assert_eq!(sanitize_user_name(None), FALLBACK_USER_NAME);
    }

    #[test]
    fn build_args_carry_the_config_and_the_user() {
        let sandbox = Sandbox {
            packages: vec!["jq".into(), "htop".into()],
            ..Sandbox::default()
        };
        let spec = ImageSpec::new(DOCKERFILE.into(), &sandbox, &user());
        let arg = |k: &str| {
            spec.build_args
                .iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(arg("EXTRA_PACKAGES"), Some("jq htop"));
        assert_eq!(arg("TOOLCHAINS"), Some("rust go"));
        assert_eq!(arg("USER_UID"), Some("501"));
        assert_eq!(arg("PI_PACKAGE"), Some(PI_PACKAGE));
        assert!(spec.tag.starts_with("pibox-501:"));
    }

    #[test]
    fn the_tag_changes_with_any_input_and_only_then() {
        let base = ImageSpec::new(DOCKERFILE.into(), &Sandbox::default(), &user()).tag;
        assert_eq!(
            base,
            ImageSpec::new(DOCKERFILE.into(), &Sandbox::default(), &user()).tag
        );

        let crlf = ImageSpec::new(
            DOCKERFILE.replace('\n', "\r\n"),
            &Sandbox::default(),
            &user(),
        );
        assert_eq!(crlf.tag, base, "line ends do not change the image");
        assert!(!crlf.dockerfile.contains('\r'));

        let other_file =
            ImageSpec::new(format!("{DOCKERFILE}\n"), &Sandbox::default(), &user()).tag;
        let other_version = Sandbox {
            pi_version: "1.8.0".into(),
            ..Sandbox::default()
        };
        let other_version = ImageSpec::new(DOCKERFILE.into(), &other_version, &user()).tag;
        let other_gid = HostUser {
            gid: 1000,
            ..user()
        };
        let other_gid = ImageSpec::new(DOCKERFILE.into(), &Sandbox::default(), &other_gid).tag;
        for tag in [other_file, other_version, other_gid] {
            assert_ne!(tag, base);
        }
    }

    #[test]
    fn toolchains_are_known_names_in_a_fixed_order() {
        let tag_and_arg = |toolchains: &[&str]| {
            let sandbox = Sandbox {
                toolchains: toolchains.iter().map(|t| t.to_string()).collect(),
                ..Sandbox::default()
            };
            let spec = ImageSpec::new(DOCKERFILE.into(), &sandbox, &user());
            let arg = spec.build_args.iter().find(|(n, _)| n == "TOOLCHAINS");
            (spec.tag.clone(), arg.unwrap().1.clone())
        };
        let (all, arg) = tag_and_arg(&["rust", "go"]);
        assert_eq!(arg, "rust go");
        assert_eq!(tag_and_arg(&["go", "rust", "go"]), (all.clone(), arg));
        assert_eq!(tag_and_arg(&["go", "$(id)"]).1, "go");
        let (none, arg) = tag_and_arg(&[]);
        assert_eq!(arg, "");
        assert_ne!(none, all);
    }

    #[test]
    fn the_dockerfile_declares_every_build_arg() {
        let spec = ImageSpec::new(DOCKERFILE.into(), &Sandbox::default(), &user());
        for (name, _) in &spec.build_args {
            assert!(
                DOCKERFILE.contains(&format!("ARG {name}=")),
                "ARG {name} missing"
            );
        }
    }
}
