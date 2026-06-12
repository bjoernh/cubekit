#!/usr/bin/env bash
# Sanity-check the metadata emission a cubekit app's packaging depends on.
# Builds the app for the host arch and verifies the three emitters produce
# sensible output (cubekit-spec §9.4). No cube, no qemu, no backend.
set -euo pipefail

APP="$(sed -n 's/^APP := //p' debian/rules | tr -d '[:space:]')"
: "${APP:?could not read APP from debian/rules}"

cargo build --release --bin "$APP"
BIN="target/release/$APP"

echo "== schema.toml =="
"$BIN" --cubekit-emit-schema | tee /tmp/_schema.toml | head -n 3
grep -q '^schema_version' /tmp/_schema.toml || { echo "FAIL: no schema_version"; exit 1; }

echo "== manifest.toml =="
"$BIN" --cubekit-emit-manifest | tee /tmp/_manifest.toml
grep -q "^name = \"$APP\"" /tmp/_manifest.toml || { echo "FAIL: manifest [app] name != $APP"; exit 1; }
grep -q '^cubekit = ' /tmp/_manifest.toml || { echo "FAIL: manifest lacks [requires] cubekit"; exit 1; }

echo "== 50-network.conf (empty unless [requires] network) =="
"$BIN" --cubekit-emit-systemd || true

echo "OK: emission is well-formed for '$APP'"
