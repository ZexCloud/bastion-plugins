#!/usr/bin/env bash
# Build plugins, upload them to the release "files" and renew bucket.json.
# usage: scripts/publish.sh pumpkin services
# A plugin with a file named `sandboxed` in its folder is built as WebAssembly, the others for both
# processors. Needs `bastion` (or BASTION=path) and gh. Commit and push bucket.json afterwards.
set -euo pipefail
cd "$(dirname "$0")/.."
[ $# -gt 0 ] || { echo "which plugins?" >&2; exit 1; }
bastion=${BASTION:-bastion}
repo=ZexCloud/bastion-plugins
out=dist; rm -rf $out; mkdir -p $out
for p in "$@"; do
  v=$(grep -oP '"version": "\K[^"]+' "plugins/$p/src/main.rs" | head -1)
  if [ -e "plugins/$p/sandboxed" ]; then
    cargo build --release --target wasm32-unknown-unknown -p "plugin-$p"
    cp "target/wasm32-unknown-unknown/release/plugin-$p.wasm" "$out/$p-$v.wasm"
  else
    for a in x86_64 aarch64; do
      cargo build --release --target $a-unknown-linux-musl -p "plugin-$p"
      cp "target/$a-unknown-linux-musl/release/plugin-$p" "$out/$p-$v-linux-$a"
    done
  fi
done
gh release view files -R $repo >/dev/null 2>&1 ||
  gh release create files -R $repo --prerelease --title "Plugin files" \
    --notes "The files bucket.json points to. Get them in Bastion: F7, then n."
# without --clobber: a published file stays what it is
gh release upload files -R $repo $out/*
"$bastion" plugin bucket make --url "https://github.com/$repo/releases/download/files/" $out/*
