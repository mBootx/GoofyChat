#!/bin/sh
# Runs inside the Windows builder container. /src is read-only, /out receives the installer.
set -eu

rm -rf /work/project-windows
mkdir -p /work/project-windows
cp -r /src/app /src/proto /src/crypto /work/project-windows/
cd /work/project-windows/app

# PREBUILT_UI=1: reuse the interface built once by build-ui.sh (same bytes as the
# published live update) instead of running trunk again.
if [ -n "${PREBUILT_UI:-}" ] && [ -f /src/dist/ui/ui-manifest.json ]; then
    rm -rf dist && cp -r /src/dist/ui dist
else
    trunk build --release
fi
cargo tauri icon icon.svg
# The target volume is kept between builds: drop older installers so the one copied
# below is the one built now.
rm -rf "$CARGO_TARGET_DIR/x86_64-pc-windows-msvc/release/bundle/nsis"
cargo tauri build --runner cargo-xwin --target x86_64-pc-windows-msvc --bundles nsis

setup=$(find "$CARGO_TARGET_DIR/x86_64-pc-windows-msvc/release/bundle/nsis" -name '*-setup.exe' | head -n 1)
if [ -z "$setup" ]; then
    echo "No installer found." >&2
    exit 1
fi
cp "$setup" /out/GoofyChat-setup.exe
ls -l /out/GoofyChat-setup.exe
