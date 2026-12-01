#!/bin/sh
# Fast checks on the build machine, without making any app package:
#   sh build/check.sh          everything below except android
#   sh build/check.sh server   server tests only
#   sh build/check.sh app      app (wasm) compile check only
#   sh build/check.sh crypto   crypto crate tests + its wasm compile check
#   sh build/check.sh shell    proto + goofy-ui tool tests, Linux shell (src-tauri) check + tests
#   sh build/check.sh android  Android shell compile check (aarch64)
# Uses the Linux builder image (it has Rust, the wasm target and the desktop libraries),
# and the Android builder image for `android`.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
what=${1:-all}

if [ "$what" = android ]; then
    docker run --rm --network host --memory 4g --cpu-shares 256 \
        -v "$root:/src:ro" \
        -v goofychat-cargo:/usr/local/cargo/registry \
        -v goofychat-target-check-android:/work/target \
        -e CARGO_TARGET_DIR=/work/target \
        --entrypoint sh goofychat-builder -c '
set -e
rm -rf /work/shell && mkdir -p /work/shell
cp -r /src/app /src/proto /src/crypto /work/shell/
cd /work/shell/app
mkdir -p dist && echo "<!doctype html>" > dist/index.html
cargo tauri icon icon.svg > /dev/null 2>&1
bin=$NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin
export CC_aarch64_linux_android=$bin/aarch64-linux-android26-clang
export AR_aarch64_linux_android=$bin/llvm-ar
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$CC_aarch64_linux_android
echo "=== shell: cargo check (aarch64-linux-android)"
cd src-tauri && cargo check --quiet --lib --target aarch64-linux-android 2>&1 && echo "=== CHECK OK"
'
    exit $?
fi

docker run --rm --network host --memory 4g --cpu-shares 256 \
    -v "$root:/src" \
    -v goofychat-cargo:/usr/local/cargo/registry \
    -v goofychat-target-check:/work/target \
    -e CARGO_TARGET_DIR=/work/target \
    -e WHAT="$what" \
    --entrypoint sh goofychat-builder-linux -c '
set -e
status=0
if [ "$WHAT" = all ] || [ "$WHAT" = crypto ]; then
    echo "=== crypto: cargo test"
    (cd /src/crypto && cargo test --quiet 2>&1) || status=1
    echo "=== crypto: cargo check (wasm32)"
    (cd /src/crypto && cargo check --quiet --target wasm32-unknown-unknown 2>&1) || status=1
fi
if [ "$WHAT" = all ] || [ "$WHAT" = server ]; then
    echo "=== server: cargo test"
    (cd /src/server && cargo test --quiet 2>&1) || status=1
fi
if [ "$WHAT" = all ] || [ "$WHAT" = app ]; then
    echo "=== app: cargo check (wasm32)"
    (cd /src/app && cargo check --quiet --target wasm32-unknown-unknown 2>&1) || status=1
fi
if [ "$WHAT" = all ] || [ "$WHAT" = shell ]; then
    echo "=== proto: cargo test (ui-verify)"
    (cd /src/proto && cargo test --quiet --features ui-verify 2>&1) || status=1
    echo "=== goofy-ui: cargo build"
    (cd /src/tools/ui-bundle && cargo build --quiet 2>&1) || status=1
    echo "=== shell: cargo test (Linux)"
    # A copy: generate_context! needs app/dist and the icons, which the sources lack.
    rm -rf /work/shell && mkdir -p /work/shell
    cp -r /src/app /src/proto /src/crypto /work/shell/
    (cd /work/shell/app && mkdir -p dist && echo "<!doctype html>" > dist/index.html \
        && cargo tauri icon icon.svg > /dev/null 2>&1 && cd src-tauri && cargo test --quiet --lib 2>&1) || status=1
fi
[ $status = 0 ] && echo "=== CHECK OK" || echo "=== CHECK FAILED"
exit $status
'
