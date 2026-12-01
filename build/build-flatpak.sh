#!/bin/sh
# Builds the Linux Flatpak bundle into dist/GoofyChat.flatpak. Needs only Docker.
# Install on a PC with:  flatpak install --user GoofyChat.flatpak
#
# Two steps, both in containers:
#  1. the Linux builder (same image as the AppImage) compiles the app and gathers the
#     tray libraries, which the GNOME runtime does not ship;
#  2. a small Debian image with flatpak downloads the GNOME runtime (kept in a volume),
#     checks that every library the app needs is found in the runtime or the bundle,
#     and packs the bundle. No sandbox runs (icon validation uses --disable-sandbox),
#     so the container keeps Docker's default confinement.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$root/dist"

docker build --network host -t goofychat-builder "$root/build"
docker build --network host -t goofychat-builder-linux -f "$root/build/Dockerfile.linux" "$root/build"
docker build --network host -t goofychat-flatpak -f "$root/build/Dockerfile.flatpak" "$root/build"

docker volume rm goofychat-flatpak-stage >/dev/null 2>&1 || true

# Limits keep the other services on the machine responsive.
docker run --rm --network host --memory 4g --cpu-shares 256 \
    -v "$root:/src:ro" \
    -v goofychat-flatpak-stage:/stage \
    -v goofychat-cargo:/usr/local/cargo/registry \
    -v goofychat-target-linux:/work/target \
    -e CARGO_TARGET_DIR=/work/target \
    -e PREBUILT_UI="${PREBUILT_UI:-}" \
    goofychat-builder-linux sh /src/build/inside-flatpak-app.sh

docker run --rm --network host --memory 2g --cpu-shares 256 \
    -v "$root:/src:ro" \
    -v "$root/dist:/out" \
    -v goofychat-flatpak-stage:/stage:ro \
    -v goofychat-flatpak:/root/.local/share/flatpak \
    -e RUNTIME_BRANCH="${RUNTIME_BRANCH:-}" \
    goofychat-flatpak sh /src/build/inside-flatpak.sh

docker volume rm goofychat-flatpak-stage >/dev/null 2>&1 || true
