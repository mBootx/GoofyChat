#!/bin/sh
# Runs inside the Linux builder container (step 1 of build-flatpak.sh). /src is
# read-only; /stage receives the binary, the icons and the libraries the bundle may need.
set -eu

rm -rf /work/project-flatpak
mkdir -p /work/project-flatpak
cp -r /src/app /src/proto /src/crypto /work/project-flatpak/
cd /work/project-flatpak/app

# PREBUILT_UI=1: reuse the interface built once by build-ui.sh (same bytes as the
# published live update) instead of running trunk again.
if [ -n "${PREBUILT_UI:-}" ] && [ -f /src/dist/ui/ui-manifest.json ]; then
    rm -rf dist && cp -r /src/dist/ui dist
else
    trunk build --release
fi
cargo tauri icon icon.svg
# The Flatpak brings its own desktop file and icons: only the binary is needed.
cargo tauri build --no-bundle

rm -rf /stage/*
mkdir -p /stage/bin /stage/icons /stage/tray /stage/candidates
cp "$CARGO_TARGET_DIR/release/goofychat" /stage/bin/
cp src-tauri/icons/32x32.png src-tauri/icons/128x128.png src-tauri/icons/128x128@2x.png \
    src-tauri/icons/icon.png /stage/icons/

# The tray icon loads libayatana-appindicator at run time (dlopen), so it never shows
# up as a link dependency. The GNOME runtime does not ship it: bundle it.
lib=/usr/lib/x86_64-linux-gnu
for name in libayatana-appindicator3.so.1 libayatana-indicator3.so.7 libayatana-ido3-0.4.so.0 \
        libdbusmenu-glib.so.4 libdbusmenu-gtk3.so.4; do
    cp -L "$lib/$name" /stage/tray/
done

# Every library these files link against, as found on this Debian. Step 2 copies only
# the ones the runtime lacks.
for file in /stage/bin/goofychat /stage/tray/*; do
    ldd "$file" | awk '$2 == "=>" && $3 ~ /^\// { print $1, $3 }'
done | sort -u | while read -r name path; do
    cp -L "$path" "/stage/candidates/$name"
done

ls -l /stage/bin /stage/tray
