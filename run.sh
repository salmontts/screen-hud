#!/bin/zsh
# Builds if needed, then runs screen-hud. Logs -> .hud-test/run.log
cd "$(dirname "$0")"
[ -f config.toml ] || { cp config.example.toml config.toml; echo "created config.toml from config.example.toml"; }
[ -x target/release/screen-hud ] || { source "$HOME/.cargo/env" 2>/dev/null; cargo build --release || exit 1; }
mkdir -p .hud-test
./target/release/screen-hud 2>&1 | tee .hud-test/run.log
