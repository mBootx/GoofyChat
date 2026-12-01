#!/bin/sh
# Runs inside the Linux builder (see build-ui.sh). /src is read-only, /out is dist/.
set -eu

rm -rf /work/project-ui
mkdir -p /work/project-ui
cp -r /src/app /src/proto /src/crypto /src/tools /work/project-ui/

cd /work/project-ui/tools/ui-bundle
cargo build --release --quiet
tool="$CARGO_TARGET_DIR/release/goofy-ui"

cd /work/project-ui/app
rm -rf dist
trunk build --release
# trunk's lock file is not part of the interface.
rm -f dist/.trunk-lock
"$tool" manifest dist "$UI_VERSION"

rm -rf /out/ui
cp -r dist /out/ui
mkdir -p /out/tools
cp "$tool" /out/tools/goofy-ui
# Owned by the host user (like /src), so the PC can upload ui-manifest.sig over scp.
chown -R "$(stat -c %u:%g /src)" /out/ui /out/tools
echo "interface prête dans dist/ui"
