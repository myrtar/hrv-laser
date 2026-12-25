#!/bin/sh
# Packs the web-only simulator (sim.toml) into one archive that runs on any Linux box with
# this machine's CPU type: a static program without the hardware drivers, and a start script.
#   scripts/pack-sim.sh        -> target/hrv-laser-sim-<version>-<cpu>-linux.tar.gz
# Your own show/ is never packed; the simulator makes a demo show on its first run.
set -eu
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
triple=$(rustc -vV | sed -n 's/^host: //p')
name="hrv-laser-sim-$version-$(uname -m)-linux"

# Static, so it doesn't depend on the other machine's libraries. The remaps keep this
# machine's folder and user names out of the program. A target folder of its own, so the
# normal build isn't redone each time.
RUSTFLAGS="-C target-feature=+crt-static -C strip=symbols --remap-path-prefix=$PWD=hrv-laser --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo --remap-path-prefix=$HOME=home" \
    HRV_BUILD="v$version sim" \
    cargo build --release --locked --no-default-features --target "$triple" --target-dir target/sim

out="target/$name"
rm -rf "$out"
mkdir -p "$out"
cp "target/sim/$triple/release/hrv-laser" sim.toml LICENSE "$out/"
cp assets/hershey/NOTICE "$out/NOTICE-hershey-fonts"
cat > "$out/run.sh" <<'RUN'
#!/bin/sh
# Starts the simulated laser. Ctrl-C stops it.
cd "$(dirname "$0")"
echo "Open http://localhost:8080/ (http, not https)"
exec ./hrv-laser --config sim.toml run "$@"
RUN
chmod +x "$out/run.sh"
tar -C target --owner=0 --group=0 --numeric-owner -czf "target/$name.tar.gz" "$name"
echo "packed target/$name.tar.gz ($(du -h "target/$name.tar.gz" | cut -f1))"
