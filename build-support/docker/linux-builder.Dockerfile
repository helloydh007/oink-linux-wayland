# Linux build environment for Oink (Wayland port).
#
# Provides toolchains only; sources are bind-mounted at /src and Cargo caches
# live in named volumes (see build-support/docker/run-builder.sh).
FROM rust:1.99-slim AS rust

# Node 24 for the Vite/Tauri frontend.
FROM node:24-bookworm-slim AS node

FROM rust

COPY --from=node /usr/local/bin/node /usr/local/bin/node
COPY --from=node /usr/local/lib/node_modules /usr/local/lib/node_modules
RUN ln -s /usr/local/lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm \
    && ln -s /usr/local/lib/node_modules/npm/bin/npx-cli.js /usr/local/bin/npx

ENV DEBIAN_FRONTEND=noninteractive \
    CARGO_TERM_COLOR=always \
    CARGO_INCREMENTAL=0

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        build-essential \
        pkg-config \
        libssl-dev \
        cmake \
        clang \
        libclang-dev \
        python3 \
        file \
        patchelf \
        wget \
        xz-utils \
        libfuse2 \
        libasound2-dev \
        libwayland-dev \
        libxkbcommon-dev \
        libudev-dev \
        libgbm-dev \
        libegl1-mesa-dev \
        libwebkit2gtk-4.1-dev \
        libgtk-3-dev \
        libayatana-appindicator3-dev \
        librsvg2-dev \
        libjson-glib-dev \
        desktop-file-utils \
        xvfb \
    && rm -rf /var/lib/apt/lists/*

# Cache locations are overridden at run time to named volumes.
ENV CARGO_HOME=/usr/local/cargo \
    RUSTUP_HOME=/usr/local/rustup \
    CARGO_NET_GIT_FETCH_WITH_CLI=false

WORKDIR /src
