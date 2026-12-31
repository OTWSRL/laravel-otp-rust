#!/bin/sh
# Checks that the package builds with the oldest Rust that Cargo.toml promises: ./tests/oldest-rust.sh
#
# It is written and tested with the newest one, which takes things that the oldest doesn't know yet. So the library, with
# all of its features and as a site has it, and the example site are checked by the very compiler that `rust-version`
# names. Their tests aren't: nobody who uses the package builds them.
#
# `./tests/oldest-rust.sh --which` says which version that is and does nothing else. .github/workflows/ci.yml installs what
# it says, so the number stands in Cargo.toml alone.
set -eu
unset CDPATH
cd "$(dirname "$0")/.."
promised=$(sed -n 's/^rust-version = "\([0-9.]*\)"$/\1/p' Cargo.toml)
case "$promised" in
    *.*.*) oldest=$promised ;;
    # `1.99` promises its first version, and rustup takes it for its last.
    *.*) oldest=$promised.0 ;;
    *)
        echo "Cargo.toml doesn't say which Rust is the oldest that the package builds with (rust-version)." >&2
        exit 1
        ;;
esac
case "${1:-}" in
    '') ;;
    --which)
        echo "$oldest"
        exit
        ;;
    *)
        echo "usage: ./tests/oldest-rust.sh [--which]" >&2
        exit 2
        ;;
esac
# It is said and not installed: what is on this machine is for whoever works on it to decide.
if ! RUSTUP_AUTO_INSTALL=0 rustup run "$oldest" rustc --version; then
    echo "Cargo.toml promises that the package builds with Rust $oldest, and this machine doesn't have it. Install it with:  rustup toolchain install $oldest --profile minimal" >&2
    exit 1
fi
# In a folder of its own, that can be thrown away without the usual one.
CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/target}/oldest-rust
export CARGO_TARGET_DIR
rustup run "$oldest" cargo check --locked --all-features --features laravel/database-sqlite
rustup run "$oldest" cargo check --locked --workspace
