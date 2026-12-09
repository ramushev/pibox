<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo/pibox-logo-dark.svg">
    <img src="assets/logo/pibox-logo.svg" alt="pibox" width="420">
  </picture>
</h1>

<p align="center">Run <a href="https://github.com/earendil-works/pi">pi</a> in a container with one command.</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License: MIT"></a>
  <img src="https://img.shields.io/badge/rust-1.88%2B-orange.svg" alt="Rust 1.88 or later">
  <img src="https://img.shields.io/badge/runtime-Docker-2496ED.svg" alt="Runtime: Docker">
</p>

```bash
pibox .                       # pi in the current folder
pibox ~/Projects/testABC      # pi in that folder
```

pibox starts pi inside a Docker container with your folder mounted, and gives you pi's normal terminal interface. pi, its tools, your `!` commands and everything the agent runs are in the container. Inside, nothing is restricted: the agent can reach the internet, run any command, install packages with `sudo`, and change anything in the folder. The only thing it can't reach is the rest of your machine.

pibox is one Rust binary. Docker is its only container runtime for now; the code keeps the runtime behind one trait so others can be added (see [Container runtimes](#container-runtimes)).

## Install

You need Docker (Docker Desktop on macOS and Windows, Docker Engine on Linux) and Rust 1.88 or later to build.

```bash
cd ~/Projects/pibox
cargo install --path .        # puts pibox in ~/.cargo/bin
pibox --init-config           # writes ~/.config/pibox/config.json
```

Edit the config (see [Models](#models-the-config-file)), then run `pibox` in a project. The first run builds the sandbox image, which takes a few minutes. Later runs start right away.

### Windows

pibox runs in PowerShell or cmd, with Docker Desktop running Linux containers (its default). A few things differ from macOS and Linux:

- **Paths.** Your folder is mounted at its WSL-style path: `D:\work\app` is `/mnt/d/work/app` in the container. Network folders (`\\server\share`) can't be mounted.
- **`~` is `%USERPROFILE%`.** The config is `%USERPROFILE%\.config\pibox\config.json`, and the sandbox's home folder is `%USERPROFILE%\.local\share\pibox\home`.
- **The user.** Windows has no uid or gid, so the container user has uid 1000. Docker Desktop lets it write to your folder.
- **Running.** Windows can't replace one program with another, so pibox starts `docker run`, waits for it and exits with its exit code.
- **Refused folders.** A drive's root, `C:\Windows`, `C:\Program Files`, `C:\ProgramData` and `C:\Users`, unless you pass `--allow-any-dir`.

## Usage

```
pibox [options] [DIR] [pi arguments...]
```

```bash
pibox                               # pi in the current folder
pibox ~/Projects/app                # pi in that folder
pibox . "fix the failing test"      # anything after DIR goes to pi
pibox . -p "summarize README.md"    # print mode, as with plain pi
pibox . --model local/qwen          # pi's options override the config
pibox . -c                          # continue the last session in this folder
pibox . --help                      # pi's own help

pibox --shell .                     # a bash shell in the same sandbox
pibox --shell . npm test            # one command in the sandbox
```

pibox's options go **before** DIR. Everything after DIR goes to pi (or, with `--shell`, is the command to run). If the first argument starts with `-`, the folder is the current directory and all arguments go to pi.

| Option | |
|---|---|
| `--shell` | Run `bash -l`, or the command after DIR, instead of pi |
| `--rebuild` | Rebuild the image: pull the base image and install the latest pi |
| `--config FILE` | Use this config file |
| `--init-config` | Write an example config and exit |
| `--allow-any-dir` | Allow `/`, your home directory, a folder that contains it, or a system folder |
| `--dry-run` | Print the `docker build` and `docker run` commands instead of running them |
| `-h`, `--help` / `-V`, `--version` | |

The container is removed when pi exits. pibox exits with pi's exit code.

## Models: the config file

pibox reads `~/.config/pibox/config.json` (or `$XDG_CONFIG_HOME/pibox/config.json`, or the file in `$PIBOX_CONFIG` or `--config`). It is a file on your machine, outside every project, so addresses and keys stay out of git. Without a config file, pi starts with no models and you can use `/login` inside it.

```json
{
  "model": "local/qwen3-coder",
  "providers": {
    "local": {
      "name": "Local server",
      "baseUrl": "http://localhost:8080/v1",
      "api": "openai-completions",
      "apiKey": "none",
      "models": [
        { "id": "qwen3-coder", "contextWindow": 262144 }
      ]
    },
    "work": {
      "baseUrl": "https://llm.example.com/v1",
      "api": "openai-completions",
      "apiKey": "$WORK_LLM_KEY",
      "models": [{ "id": "big-model" }]
    }
  }
}
```

- **`providers`** uses pi's [`models.json`](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/models.md#configure-a-compatible-endpoint) format and is passed to pi unchanged. For an OpenAI-compatible server, use `"api": "openai-completions"`, with `baseUrl` being the URL up to `/chat/completions`. A model's `id` must match the server's `/v1/models` list, and the model must support tool calls.
- **`model`** is the default model, as `provider/id`. A `--model` or `--models` on the command line overrides it, and `/model` inside pi switches models.
- **`localhost` works.** In the container, `localhost` is the container itself, so pibox points a `baseUrl` on `localhost`, `127.x.x.x`, `[::1]` or `0.0.0.0` at `host.docker.internal` (your machine). The server has to listen on an address the container can reach: on Linux, `0.0.0.0` or the Docker bridge, not only `127.0.0.1`.
- **API keys**: `apiKey` (and header values) can be a literal, or `$NAME` / `${NAME}` to read your environment variable `NAME`. pibox passes each variable it finds that way into the container. A value starting with `!` is a command, and pi runs it *inside the container*.

pi runs in the container, so the keys it uses are in the container too, and the agent can read them. pibox writes `providers` to `~/.local/share/pibox/home/.pi/agent/models.json` (mode 600) at each start. Edit the config, not that file.

## The sandbox

| | |
|---|---|
| **Your folder** | Mounted read-write at the **same path** (`/Users/you/app` is `/Users/you/app` in the container; on [Windows](#windows), `D:\work\app` is `/mnt/d/work/app`), and it is the working directory. This includes `.git`, so the agent can commit. |
| **Home** | `/home/pi` in the container is `~/.local/share/pibox/home` on your machine (`$PIBOX_DATA_DIR/home`), and is shared by every project. pi's settings, sessions, `/login` credentials, shell history, `npm -g`, `cargo install` and `go install` tools, and cargo's and Go's download and build caches persist there. Sessions are stored by folder path, so `pibox . -c` continues where you left off. |
| **User** | Your user name, uid and gid, so files the agent creates are yours. `sudo` works without a password. |
| **Network** | Open. Your machine is `host.docker.internal`. |
| **Tools** | Node.js 24 and npm, Rust (stable, with clippy and rustfmt), Go, python3 with pip and venv, gcc and make, git, ripgrep, fd, jq, curl, wget, vim-tiny, nano, and more. Rust and Go are the latest releases when the image is built (`pibox --rebuild` updates them); `sandbox.toolchains` leaves them out. The agent can `sudo apt-get install` anything else, but that lasts only for the session; use `sandbox.packages` for things you always want. |
| **Environment** | Your terminal's variables (`TERM`, `COLORTERM`, `TERM_PROGRAM`, …), pi's display variables (`PI_IMAGE_PROTOCOL`, …), your time zone, the variables your providers read, and `sandbox.env`. Nothing else from your shell. |
| **Clipboard** | pi copies through the terminal (OSC 52). In iTerm2, turn on *Applications in terminal may access clipboard*. |
| **Detaching** | Docker's detach keys are moved to `Ctrl-^ q`, because the default `Ctrl-P Ctrl-Q` would swallow pi's `Ctrl-P`. |

### Sandbox settings

All optional, under `"sandbox"` in the config:

```json
{
  "sandbox": {
    "packages": ["postgresql-client", "htop"],
    "toolchains": ["rust", "go"],
    "env": {
      "GH_TOKEN": "$GH_TOKEN",
      "GIT_AUTHOR_NAME": "Your Name", "GIT_AUTHOR_EMAIL": "you@example.com",
      "GIT_COMMITTER_NAME": "Your Name", "GIT_COMMITTER_EMAIL": "you@example.com"
    },
    "runArgs": ["-p", "3000:3000", "--memory", "8g"],
    "piVersion": "latest",
    "baseImage": "node:24-bookworm",
    "dockerfile": "my.Dockerfile",
    "runtime": "docker"
  }
}
```

| Key | Default | |
|---|---|---|
| `packages` | `[]` | More apt packages for the image |
| `toolchains` | `["rust", "go"]` | Toolchains for the image, from `rust` and `go`. `[]` builds a smaller image faster. Node.js, Python and C are always there |
| `env` | `{}` | Container variables. `"$NAME"` or `"${NAME}"` takes your variable `NAME`; `"$$…"` is a literal `$…`. Values reach docker through its environment, not its command line |
| `runArgs` | `[]` | Extra `docker run` arguments: published ports, extra mounts, resource limits |
| `piVersion` | `latest` | npm version or tag of pi to install |
| `baseImage` | `node:24-bookworm` | Image to build on: Debian or Ubuntu with Node.js 22.19 or later |
| `dockerfile` | built in | Your own Dockerfile, relative to the config file. Start from [`docker/Dockerfile`](docker/Dockerfile) and keep its build arguments |
| `runtime` | `docker` | The container runtime |

The image is tagged `pibox-<uid>:<hash>`, where the hash covers the Dockerfile and every setting that goes into it. Changing one builds a new image at the next start. To pick up a new pi or base image, run `pibox --rebuild`. To remove old images: `docker image prune -a --filter label=pibox=1`.

## What it does not protect

pibox keeps the agent away from the rest of your machine. It does not make the agent safe to trust.

- **The network is open.** Anything in the folder, such as secrets in `.env` files, and the API keys in the container can be sent anywhere. The agent can also reach services on your machine (`host.docker.internal`) and your local network.
- **Your machine runs what the agent writes.** The folder, `.git` included, is writable, so the agent can add a git hook, an npm `postinstall` script, a `Makefile` target, an `.envrc`, or a `.vscode/tasks.json`. These run **on your machine** the next time you use git, npm, make, direnv or your editor in that folder. Review the changes (`git status`, `git diff`, `ls .git/hooks`) before running anything there.
- **The home folder is shared.** Every project's sandbox can read and change `~/.local/share/pibox/home`, including other projects' pi sessions and your `/login` credentials.
- **Docker is not a virtual machine.** Containers share the Docker host's kernel. On macOS, Docker Desktop's VM stands between the container and your Mac. On Linux, a kernel or Docker bug could be a way out.
- **`runArgs` can undo all of it.** Mounting your home directory or the Docker socket, or using `--privileged`, gives the agent your machine.

pibox refuses to mount `/`, your home directory, a folder that contains it, or a system folder (`/etc`, `/usr`, …), unless you pass `--allow-any-dir`.

## Container runtimes

Docker is the only runtime for now. pibox drives it through the `docker` command (`$PIBOX_DOCKER` names another one). Everything specific to the runtime is in `src/runtime/`: the `Runtime` trait describes the operations as commands to run (check that the runtime answers, check for an image, build one, run the sandbox), and `docker.rs` implements them. Adding Podman or another runtime means implementing the trait and registering it in `runtime::select`. `"sandbox": {"runtime": "..."}` then selects it.

## Development

```bash
cargo test        # unit tests, and end-to-end tests against a fake docker
cargo clippy --all-targets
cargo run -- --dry-run .
```

The tests do not need Docker: `tests/fake_docker.rs` runs the real binary with `PIBOX_DOCKER` pointing at a script that logs its arguments. That script needs a POSIX shell, so on Windows only the unit tests run. To check the Windows build from macOS or Linux:

```bash
rustup target add x86_64-pc-windows-msvc
cargo clippy --all-targets --target x86_64-pc-windows-msvc
```

```
src/
├── main.rs            entry point and exit codes
├── cli.rs             arguments: pibox's options, the folder, pi's arguments
├── config.rs          the config file, models.json, env references, localhost rewriting
├── image.rs           the image: Dockerfile, build arguments, tag, host user
├── session.rs         one run: folder checks, home folder, environment, build, exec
└── runtime/
    ├── mod.rs         the Runtime trait, and Invocation (a command to run)
    └── docker.rs      Docker
docker/Dockerfile      the sandbox image (compiled into the binary)
pibox.example.json     the config written by --init-config
assets/logo/           the logo: for light and dark backgrounds, the mascot alone, a small-size icon
```

## License

MIT. See [LICENSE](LICENSE).
