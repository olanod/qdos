FROM docker.io/library/alpine:latest

RUN apk add --no-cache \
    curl gcc g++ musl-dev pkgconf python3 git \
    clang clang-dev gn samurai \
    fontconfig-dev libinput-dev libxkbcommon-dev eudev-dev freetype-dev \
    mesa-dev vulkan-loader-dev linux-headers \
    wayland-dev

RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
    | sh -s -- -y --default-toolchain nightly-2026-03-05

ENV PATH="/root/.cargo/bin:${PATH}"
ENV RUSTFLAGS_HOST="-C target-feature=-crt-static"
ENV SKIA_GN_COMMAND="/usr/bin/gn"
ENV SKIA_NINJA_COMMAND="/usr/bin/ninja"

WORKDIR /build
