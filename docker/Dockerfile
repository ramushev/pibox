# The pibox sandbox image.
#
# pibox builds this file with no build context, so COPY and ADD of local
# files do not work. It tags the result pibox-<uid>:<hash>, where the hash
# covers this file and every build argument below: changing either builds a
# new image at the next start. `pibox --rebuild` builds afresh (pulls the base
# image and reinstalls pi).
#
# To change it, copy it, point "sandbox.dockerfile" in your config at the
# copy, and keep the build arguments. For a few more packages,
# "sandbox.packages" is enough.

ARG BASE_IMAGE=node:24-bookworm
FROM ${BASE_IMAGE}

ARG PI_PACKAGE=@earendil-works/pi-coding-agent
ARG PI_VERSION=latest
ARG EXTRA_PACKAGES=
ARG TOOLCHAINS="rust go"
ARG USER_NAME=piuser
ARG USER_UID=1000
ARG USER_GID=1000
ARG PIBOX_HOME=/home/pi

USER root
ENV DEBIAN_FRONTEND=noninteractive

# What a coding agent reaches for: ripgrep and fd, git, a C compiler
# toolchain, python, the usual command-line tools, and sudo to install more.
# Node.js comes with the base image; Rust and Go are further down.
# EXTRA_PACKAGES is unquoted on purpose: one word per package (pibox checks
# the names).
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      bash ca-certificates curl wget git openssh-client gnupg \
      less nano vim-tiny jq tree file procps psmisc lsof \
      unzip zip xz-utils ripgrep fd-find \
      build-essential pkg-config python3 python3-pip python3-venv \
      sudo tzdata \
      ${EXTRA_PACKAGES} \
 && ln -sf "$(command -v fdfind)" /usr/local/bin/fd \
 && rm -rf /var/lib/apt/lists/*

# pi itself. It needs Node.js 22.19 or later from the base image.
RUN command -v node >/dev/null \
      || { echo "pibox: the base image has no Node.js; pi needs 22.19 or later" >&2; exit 1; } \
 && node -e 'const [a, b] = process.versions.node.split(".").map(Number); \
      if (a < 22 || (a === 22 && b < 19)) { \
        console.error("pibox: pi needs Node.js 22.19 or later, the base image has " + process.version); \
        process.exit(1); }' \
 && npm install -g --ignore-scripts "${PI_PACKAGE}@${PI_VERSION}" \
 && npm cache clean --force \
 && command -v pi >/dev/null

# The project folder belongs to the host user, whatever uid the container
# sees for it: don't let git refuse it as "dubious ownership".
RUN git config --system --add safe.directory '*'

# Your user, with your uid and gid, so files the agent creates in the project
# are yours. Users with that uid or name (node images ship "node" as uid 1000)
# are removed first; a group with your gid is reused (macOS's gid 20 is
# "dialout" on Debian). The user gets sudo without a password. The home
# folder is replaced at run time by pibox's persistent one.
RUN set -eu; \
    if [ "${USER_UID}" != 0 ]; then \
      for u in "$(getent passwd "${USER_UID}" | cut -d: -f1)" "${USER_NAME}"; do \
        if [ -n "$u" ] && getent passwd "$u" >/dev/null; then userdel "$u"; fi; \
      done; \
      getent group "${USER_GID}" >/dev/null \
        || groupadd -g "${USER_GID}" "${USER_NAME}" \
        || groupadd -g "${USER_GID}" pibox; \
      useradd -u "${USER_UID}" -g "${USER_GID}" -d "${PIBOX_HOME}" -M -s /bin/bash "${USER_NAME}"; \
      echo "${USER_NAME} ALL=(ALL) NOPASSWD:ALL" > /etc/sudoers.d/pibox; \
      chmod 0440 /etc/sudoers.d/pibox; \
    fi; \
    mkdir -p "${PIBOX_HOME}"; \
    chown "${USER_UID}:${USER_GID}" "${PIBOX_HOME}"

# More toolchains, chosen by TOOLCHAINS (pibox's "sandbox.toolchains"; pibox
# checks the names). Each one is the latest stable release at build time;
# `pibox --rebuild` updates them.
#
# Rust, through rustup, with clippy and rustfmt. The toolchains are in
# /usr/local/rustup and belong to your user, so rustup can add targets and
# install the toolchain a rust-toolchain.toml asks for without sudo (for the
# session only, like apt). Cargo's registry cache and `cargo install` go to
# the home folder (CARGO_HOME, below) and persist.
RUN set -eu; \
    case " ${TOOLCHAINS} " in *" rust "*) ;; *) exit 0 ;; esac; \
    export RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo; \
    curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs \
      | sh -s -- -y --no-modify-path --profile minimal --default-toolchain stable \
          --component clippy --component rustfmt; \
    chown -R "${USER_UID}:${USER_GID}" "${RUSTUP_HOME}" "${CARGO_HOME}"; \
    "${CARGO_HOME}/bin/cargo" --version

# Go, from go.dev, checked against go.dev's checksum. The module and build
# caches and `go install` go to the home folder (~/go, ~/.cache) and persist,
# and so does a newer Go that a go.mod asks for.
RUN set -eu; \
    case " ${TOOLCHAINS} " in *" go "*) ;; *) exit 0 ;; esac; \
    arch="$(dpkg --print-architecture)"; \
    case "${arch}" in amd64|arm64) ;; \
      *) echo "pibox: no Go for ${arch}; leave go out of sandbox.toolchains" >&2; exit 1 ;; esac; \
    version="$(curl -fsSL 'https://go.dev/VERSION?m=text' | head -n 1)"; \
    file="${version}.linux-${arch}.tar.gz"; \
    sum="$(curl -fsSL 'https://go.dev/dl/?mode=json' \
      | jq -r --arg f "${file}" '.[].files[] | select(.filename == $f) | .sha256')"; \
    curl -fsSL -o /tmp/go.tar.gz "https://go.dev/dl/${file}"; \
    echo "${sum}  /tmp/go.tar.gz" | sha256sum -c -; \
    tar -C /usr/local -xzf /tmp/go.tar.gz; \
    rm /tmp/go.tar.gz; \
    /usr/local/go/bin/go version

# npm -g, cargo install and go install go to the home folder, which
# persists, so the agent can install tools without sudo. pi is updated with
# `pibox --rebuild`, not from inside, and copies to the clipboard through the
# terminal (OSC 52).
ENV HOME=${PIBOX_HOME} \
    USER=${USER_NAME} \
    LANG=C.UTF-8 \
    NPM_CONFIG_PREFIX=${PIBOX_HOME}/.npm-global \
    RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=${PIBOX_HOME}/.cargo \
    PATH=${PIBOX_HOME}/.npm-global/bin:${PIBOX_HOME}/.local/bin:${PIBOX_HOME}/.cargo/bin:${PIBOX_HOME}/go/bin:/usr/local/cargo/bin:/usr/local/go/bin:${PATH} \
    PI_SKIP_VERSION_CHECK=1 \
    PI_CLIPBOARD_OSC52=1

USER ${USER_NAME}
WORKDIR ${PIBOX_HOME}
ENTRYPOINT []
CMD ["pi"]
