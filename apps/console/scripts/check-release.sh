#!/bin/bash
# Exercise the real build script without rebuilding the server or touching dist.
set -eu
fixture=$(mktemp -d)
trap 'rm -rf "$fixture"' EXIT
app=$fixture/apps/console
crate=$fixture/crates/api
mkdir -p "$app" "$crate/src"
cp -r apps/console/{src,index.html,package*.json,tsconfig.json,vite.config.ts,dist} "$app/"
cp -r apps/page-layout "$fixture/apps/"
cp crates/signxline-api/build.rs "$crate/"
cp Cargo.lock "$crate/"
touch "$crate/src/lib.rs"
cat > "$crate/Cargo.toml" <<'TOML'
[package]
name = "console-fixture"
version = "0.0.0"
edition = "2024"
[build-dependencies]
sha2 = "0.11"
TOML
cd "$crate"
check() {
    cargo check --release --offline
}
reject() {
    if check > "$fixture/log" 2>&1; then
        echo "Release accepted $1"
        exit 1
    fi
    grep 'Missing or stale console' "$fixture/log"
}
check
cp "$app/vite.config.ts" "$fixture/config"
echo '// changed' >> "$app/vite.config.ts"
reject 'stale output'
mv "$fixture/config" "$app/vite.config.ts"
check
touch "$app/dist/assets/no-hash.js" "$app/dist/assets/no-hash.js.gz"
reject "unhashed asset"
grep "unexpected console asset" "$fixture/log"
rm "$app/dist/assets/no-hash.js"*
check
mv "$app/dist" "$fixture/saved"
reject 'missing output'
cargo check --offline
# cargo-fuzz's build, which has no page.
RUSTFLAGS='--cfg fuzzing' cargo check --release --offline
