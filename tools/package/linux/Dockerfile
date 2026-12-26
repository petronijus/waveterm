# The system in which a release for Linux is built: the oldest one that has the
# libraries, as the packages ask for the glibc of the build. The versions are
# those of go.mod, rust-toolchain.toml and tools/dev/doctor.sh.
#
#   docker build --tag wave-build tools/package/linux
#   docker run --rm --volume "$PWD:/wave" --volume wave-cargo:/usr/local/cargo/registry \
#       wave-build tools/package/package.py
FROM golang:1.26.12-bookworm AS go
FROM node:26-bookworm-slim AS node
FROM rust:1.100.1-bookworm

RUN apt-get update && apt-get install --yes --no-install-recommends \
        libfontconfig-dev libgtk-3-dev libwayland-dev libwebkit2gtk-4.1-dev \
        libx11-xcb-dev libxkbcommon-dev libxkbcommon-x11-dev \
        clang cmake git pkg-config python3 squashfs-tools xz-utils \
        dbus-x11 mesa-vulkan-drivers xauth xvfb \
    && rm -rf /var/lib/apt/lists/*
COPY --from=go /usr/local/go /usr/local/go
COPY --from=node /usr/local/bin/node /usr/local/bin/
COPY --from=node /usr/local/lib/node_modules /usr/local/lib/node_modules
RUN ln -s ../lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm \
    && ln -s ../lib/node_modules/npm/bin/npx-cli.js /usr/local/bin/npx \
    && rustup component add clippy rustfmt

ARG ZIG=0.17.0
RUN set -eu; \
    case "$(uname -m)" in \
        x86_64) sum=1cbe9df9f27e6b78d14ccbca43b6703a404ef79ef1c463de901d7f088d4e2026 ;; \
        aarch64) sum=9e8d11661d4ae3bd57702a3832781e23ad151dde5798e16a5ccd503f65234ff8 ;; \
    esac; \
    curl --fail --silent --show-error --output /tmp/zig.tar.xz \
        "https://ziglang.org/download/$ZIG/zig-$(uname -m)-linux-$ZIG.tar.xz"; \
    echo "$sum  /tmp/zig.tar.xz" | sha256sum --check; \
    mkdir /opt/zig; tar --extract --file /tmp/zig.tar.xz --directory /opt/zig --strip-components 1; \
    rm /tmp/zig.tar.xz

ENV PATH=/usr/local/go/bin:/opt/zig:$PATH GOPATH=/usr/local/cargo/registry/go
# The sources belong to somebody else than who builds in here.
RUN git config --system --add safe.directory '*'
WORKDIR /wave
