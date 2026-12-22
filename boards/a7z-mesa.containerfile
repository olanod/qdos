# Builds Mesa's PowerVR Vulkan driver with a7z-mesa.patch, for aarch64 and the musl of
# the Alpine release the A7Z takes its libraries from: `just mesa_driver` runs it.
# Without a window system, as the shell draws on the display itself.
# To move it: in FROM, the release and its digest (the tag is only a label); in ADD,
# Mesa's version and its tarball's hash. Then `just mesa_driver`, and pin the hash it
# prints in a7z.toml. A library added to /sysroot below must be in `libraries` there.
FROM docker.io/library/alpine:3.25@sha256:deacde40308b959536d03736c06b3d40e090189155a25fe244ec5c606cf9dc2e AS build
RUN apk add --no-cache build-base clang lld llvm meson pkgconf bison flex patch glslang \
        py3-mako py3-packaging py3-yaml \
        clang-dev llvm-dev libclc-dev spirv-llvm-translator-dev spirv-tools-dev \
        libdrm-dev expat-dev zlib-dev zstd-dev elfutils-dev \
 && mkdir -p /sysroot/etc/apk/keys \
 && cp /etc/apk/repositories /sysroot/etc/apk/ \
 && cp /usr/share/apk/keys/aarch64/* /sysroot/etc/apk/keys/ \
 && apk add --root /sysroot --arch aarch64 --initdb --no-scripts --no-cache \
        g++ linux-headers libdrm-dev expat-dev zlib-dev zstd-dev spirv-tools-dev eudev-dev
ADD --checksum=sha256:a517285df253e605b5f5cb3ed600c2b2d44540e32ce46aa118d244bec89b103d \
    https://archive.mesa3d.org/mesa-26.3.2.tar.xz /mesa.tar.xz
COPY a7z-mesa.patch a7z-mesa.ini /
RUN mkdir /src && tar xJf /mesa.tar.xz -C /src --strip-components=1 \
 && patch -d /src -p1 --fuzz=0 < /a7z-mesa.patch
ENV OPTIONS="-Dvulkan-drivers=imagination -Dgallium-drivers= -Dplatforms= -Dvideo-codecs= \
    -Dopengl=false -Dglx=disabled -Degl=disabled -Dgbm=disabled -Dgles1=disabled -Dgles2=disabled \
    -Dbuildtype=release -Db_ndebug=true"
# First, for this machine, the compilers of the driver's own shaders.
RUN meson setup /native /src $OPTIONS \
        -Dllvm=enabled -Dinstall-mesa-clc=true -Dinstall-precomp-compiler=true \
 && ninja -C /native install
# Mesa's build doesn't say that the driver needs the header made first.
RUN meson setup /cross /src $OPTIONS --cross-file /a7z-mesa.ini \
        -Dllvm=disabled -Dmesa-clc=system -Dprecomp-compiler=system \
 && ninja -C /cross src/imagination/pco/usclib/pco_usclib.h \
 && ninja -C /cross src/imagination/vulkan/libvulkan_powervr_mesa.so \
 && llvm-strip -o /libvulkan_powervr_mesa.so /cross/src/imagination/vulkan/libvulkan_powervr_mesa.so

FROM scratch
COPY --from=build /libvulkan_powervr_mesa.so /
