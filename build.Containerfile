FROM alpine:latest

# Build tools
RUN apk add --no-cache \
    curl gcc g++ musl-dev pkgconf python3 git \
    clang clang-dev gn samurai \
    # UI dependencies (Slint linuxkms + skia-vulkan)
    fontconfig-dev libinput-dev libxkbcommon-dev eudev-dev freetype-dev \
    mesa-dev vulkan-loader-dev linux-headers

# Rust nightly via rustup — host target is x86_64-unknown-linux-musl
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
    | sh -s -- -y --default-toolchain nightly-2026-03-05

ENV PATH="/root/.cargo/bin:${PATH}"

# Force dynamically-linked host tools so bindgen can dlopen libclang
ENV RUSTFLAGS_HOST="-C target-feature=-crt-static"
ENV SKIA_GN_COMMAND="/usr/bin/gn"
ENV SKIA_NINJA_COMMAND="/usr/bin/ninja"

WORKDIR /build
