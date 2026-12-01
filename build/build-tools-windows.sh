#!/bin/sh
# Cross-builds dist/tools/goofy-ui.exe (signs interface bundles on the release PC).
# Rebuild it whenever proto/ui-signing.pub changes: it refuses any other key.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$root/dist/tools"

docker build --network host -q -t goofychat-builder "$root/build" > /dev/null
docker build --network host -q -t goofychat-builder-windows -f "$root/build/Dockerfile.windows" "$root/build" > /dev/null

docker run --rm --network host --memory 4g --cpu-shares 256 \
    -v "$root:/src:ro" \
    -v "$root/dist:/out" \
    -v goofychat-cargo:/usr/local/cargo/registry \
    -v goofychat-target-windows:/work/target \
    -v goofychat-xwin:/root/.cache/cargo-xwin \
    -e CARGO_TARGET_DIR=/work/target \
    -e XWIN_ACCEPT_LICENSE=1 \
    --entrypoint sh goofychat-builder-windows -c '
set -eu
rm -rf /work/tools-src && mkdir -p /work/tools-src
cp -r /src/proto /src/tools /work/tools-src/
cd /work/tools-src/tools/ui-bundle
cargo xwin build --release --quiet --target x86_64-pc-windows-msvc
mkdir -p /out/tools
cp "$CARGO_TARGET_DIR/x86_64-pc-windows-msvc/release/goofy-ui.exe" /out/tools/
ls -l /out/tools/goofy-ui.exe
'
