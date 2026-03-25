#!/bin/sh
# Create an Alpine sysroot for cross-compilation.
# Usage: ./scripts/alpine-sysroot.sh <arch> [output_dir]
# Example: ./scripts/alpine-sysroot.sh aarch64 /tmp/alpine-sysroot-aarch64

set -e

ARCH="${1:?Usage: $0 <arch> [output_dir]}"
SYSROOT="${2:-/tmp/alpine-sysroot-$ARCH}"
MIRROR="http://ftp.halifax.rwth-aachen.de/alpine/latest-stable"

echo "Creating Alpine sysroot for $ARCH at $SYSROOT"
rm -rf "$SYSROOT"
mkdir -p "$SYSROOT"

# Fetch package indexes
for repo in main community; do
    curl -sf "$MIRROR/$repo/$ARCH/APKINDEX.tar.gz" \
        | tar xzf - -O APKINDEX > "/tmp/apkidx_${repo}_${ARCH}" 2>/dev/null || true
done

get_url() {
    pkg="$1"
    for repo in main community; do
        ver=$(grep -A1 "^P:$pkg\$" "/tmp/apkidx_${repo}_${ARCH}" 2>/dev/null | grep "^V:" | sed "s/V://")
        if [ -n "$ver" ]; then
            echo "$MIRROR/$repo/$ARCH/$pkg-$ver.apk"
            return
        fi
    done
}

# Dev packages (headers + pkg-config) and runtime libraries
PACKAGES="
    musl-dev linux-headers
    libinput-dev libxkbcommon-dev eudev-dev freetype-dev fontconfig-dev
    mesa-dev libdrm-dev
    libstdc++ libgcc
    libinput-libs eudev-libs libevdev mtdev
    libxkbcommon fontconfig freetype
    mesa mesa-gbm mesa-dri-gallium mesa-egl mesa-gl libdrm
    llvm21-libs spirv-tools libelf libxml2 xz-libs zstd-libs libffi
    libxcb libx11 libxau libxdmcp libmd libbsd
    libpciaccess hwdata-pci libxshmfence
    libexpat zlib libbz2 libpng brotli-libs
    wayland-libs-client wayland-libs-server
"

for pkg in $PACKAGES; do
    url=$(get_url "$pkg")
    if [ -n "$url" ]; then
        curl -sf "$url" | tar xzf - -C "$SYSROOT" 2>/dev/null || echo "WARN: $pkg extract failed"
    else
        echo "SKIP: $pkg not found for $ARCH"
    fi
done

# Ensure linker symlinks exist (some packages only ship versioned .so)
for lib in "$SYSROOT"/usr/lib/*.so.*; do
    base="${lib%%\.so\.*}.so"
    [ ! -e "$base" ] && ln -sf "$(basename "$lib")" "$base" 2>/dev/null || true
done

echo "Done: $(ls "$SYSROOT"/usr/lib/pkgconfig/*.pc 2>/dev/null | wc -l) pkg-config files"
echo "Sysroot: $SYSROOT"
