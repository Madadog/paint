#!/usr/bin/env bash
# Builds Specks for the system this runs on and packs it up in dist/.
# The argument is what the package is called after: linux-x86_64, macos…
set -euo pipefail
cd "$(dirname "$0")/.."
name="specks-${1:?say what to call the package after, such as linux-x86_64}"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
mkdir -p dist
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

case "$(uname -s)" in
Linux)
    cargo build --release --locked
    mkdir "$work/specks"
    cp target/release/specks README.md packaging/specks.desktop "$work/specks/"
    strip "$work/specks/specks"
    # It has to start at least as far as drawing without a screen.
    "$work/specks/specks" --brush-sheet "$work/brushes.png"
    tar -C "$work" -czf "dist/$name.tar.gz" specks
    ;;
Darwin)
    # One program for both kinds of Mac.
    rustup target add x86_64-apple-darwin aarch64-apple-darwin
    cargo build --release --locked --target x86_64-apple-darwin
    cargo build --release --locked --target aarch64-apple-darwin
    app="$work/Specks.app/Contents"
    mkdir -p "$app/MacOS"
    lipo -create -output "$app/MacOS/specks" target/{x86_64,aarch64}-apple-darwin/release/specks
    strip "$app/MacOS/specks"
    sed "s/@VERSION@/$version/" packaging/Info.plist > "$app/Info.plist"
    # Signed by nobody in particular: Macs with Apple's own chips refuse
    # programs that are not signed at all.
    codesign --force --sign - "$work/Specks.app"
    "$app/MacOS/specks" --brush-sheet "$work/brushes.png"
    ditto -c -k --keepParent "$work/Specks.app" "dist/$name.zip"
    ;;
*)
    # Without the C library as a separate thing to install.
    RUSTFLAGS="-C target-feature=+crt-static" cargo build --release --locked
    mkdir "$work/specks"
    cp target/release/specks.exe README.md "$work/specks/"
    "$work/specks/specks.exe" --brush-sheet "$work/brushes.png"
    (cd "$work" && 7z a -tzip specks.zip specks > /dev/null)
    cp "$work/specks.zip" "dist/$name.zip"
    ;;
esac
ls -l dist
