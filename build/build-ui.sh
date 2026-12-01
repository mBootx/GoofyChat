#!/bin/sh
# Builds the interface ONCE into dist/ui (trunk, release) with its unsigned manifest,
# and the Linux goofy-ui tool into dist/tools. Then:
#   - build/release-ui.ps1 signs the manifest on the PC and publishes it (live update),
#   - the package builds reuse it with PREBUILT_UI=1 instead of running trunk again.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$root/dist"

version=$(sed -n 's/^pub const APP_VERSION: &str = "\(.*\)";.*/\1/p' "$root/app/src/changelog.rs")
[ -n "$version" ] || { echo "APP_VERSION introuvable dans app/src/changelog.rs" >&2; exit 1; }

docker build --network host -q -t goofychat-builder "$root/build" > /dev/null
docker build --network host -q -t goofychat-builder-linux -f "$root/build/Dockerfile.linux" "$root/build" > /dev/null

docker run --rm --network host --memory 4g --cpu-shares 256 \
    -v "$root:/src:ro" \
    -v "$root/dist:/out" \
    -v goofychat-cargo:/usr/local/cargo/registry \
    -v goofychat-target-ui:/work/target \
    -e CARGO_TARGET_DIR=/work/target \
    -e UI_VERSION="$version" \
    goofychat-builder-linux sh /src/build/inside-ui.sh
