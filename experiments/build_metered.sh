#!/bin/sh
# Rebuild only the event printer. Keep the released nanocode for interactive login.
set -eu
cd "$(dirname "$0")"
base=$PWD
revision=ef8a70531bbda8f0295a5184c3d887bc9fd8e167
src="$base/out/reference/nanocode-src"
mkdir -p out/reference out/bin
if ! test -d "$src/.git"; then
    git clone --quiet --no-checkout https://github.com/nanocodexyz/nanocode.git "$src"
    git -C "$src" checkout --quiet --detach "$revision"
fi
cd "$src"
test "$(git rev-parse HEAD)" = "$revision" || { echo "Unexpected nanocode revision" >&2; exit 1; }
patch="$base/nanocode-events.patch"
if ! git apply --reverse --check "$patch" 2>/dev/null; then
    git apply "$patch"
fi
export SHIPPY_REMOTE_BUILD=0 RUSTC_WRAPPER='' CARGO_INCREMENTAL=0
cargo fetch --locked --target "$(rustc -vV | sed -n 's/^host: //p')"
cargo build --locked --offline -p nanocode-cli --bin nanocode -j 6
cp target/debug/nanocode "$base/out/bin/nanocode-metered"
