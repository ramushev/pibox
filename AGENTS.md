* Read README.md first: it describes what pibox does and the layout of the code.
* pibox is a launcher. pi runs entirely inside the container; pibox prepares the image and the home folder, then replaces itself with `docker run` (on Windows, which cannot replace a process, it waits for it and exits with its code). Keep it that way: no daemons, no cleanup after the run.
* Everything specific to a container runtime goes in `src/runtime/`, behind the `Runtime` trait, as an `Invocation` (a command and its arguments). Code outside `src/runtime/` must not mention `docker`.
* Values that reach the Dockerfile's shell (package names, the pi version, the user name) are checked against a strict character set. Keep it that way for new build arguments.
* Secrets reach the container through the runtime's environment (`--env NAME`), never on its command line.
* pibox builds on macOS, Linux and Windows. Keep platform code behind `cfg(unix)` and `cfg(windows)`, and check the Windows build with `cargo clippy --all-targets --target x86_64-pc-windows-msvc`.
* Run `cargo test` and `cargo clippy --all-targets` before you finish. The tests need no Docker: `tests/fake_docker.rs` drives the real binary against a fake `docker` script. Add unit tests next to the code and end-to-end tests there.
* Do not change the built-in Dockerfile without building it for real (`pibox --rebuild`, then `pibox --shell . pi --version`).
