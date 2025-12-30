set shell := ["nu", "-c"]

alpine_mirror := "https://ftp.halifax.rwth-aachen.de"
# alpine_mirror := "https://mirror1.hs-esslingen.de/pub/Mirrors"
alpine_kernel := "linux-lts-6.18.1-r0.apk"
alpine_kernel_url := alpine_mirror / "alpine/latest-stable/main/aarch64" / alpine_kernel

test:
    http get {{ alpine_kernel_url }} | save linux-lts.apk
