#!/bin/sh
# Publishes the signed interface in dist/ui (build-ui.sh, then the PC added
# ui-manifest.sig). goofy-ui checks the signature and every file first, then switches
# UI_HOST_DIR/latest.json: installed apps pick it up within hours, or at next start.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
ui_dir=${UI_HOST_DIR:-$HOME/goofychat-ui}
mkdir -p "$ui_dir"
"$root/dist/tools/goofy-ui" publish "$root/dist/ui" "$ui_dir"
