#!/usr/bin/env bash
set -euo pipefail

# The legacy CLI and lockfile are retained in the repository's history.
repo=$(cd -- "$(dirname -- "$0")/.." && pwd)
legacy=d94bd5dc1193ce9f2448007aaf464eb095fdfc50
replay=$(mktemp -d)
trap 'find "$replay" -depth -delete' EXIT
mkdir "$replay/source"
git -C "$repo" archive "$legacy" Cargo.toml Cargo.lock src | tar -x -C "$replay/source"
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$repo/target}
cd "$replay/source"

echo "Legacy CLI: $legacy"
rustc --version
mkdir contracts
cp "$repo"/contracts/credential-store-{v2,fixture}.rs contracts/
cp "$repo/tools/credential-store-legacy-replay.rs" src/credential_store_replay.rs
cp "$repo/tools/credential-store-legacy-errors.rs" src/credential_store_legacy_errors.rs
sha256sum contracts/credential-store-{v2,fixture}.rs src/secrets.rs Cargo.lock

# Locate the registry transport in Cargo's locked resolution. Keyring stays a
# registry dependency and its source, including all selection code, is untouched.
host=$(rustc -vV | sed -n 's/^host: //p')
cargo metadata --locked --filter-platform "$host" --format-version 1 > "$replay/metadata.json"
transport=$(python3 - "$replay/metadata.json" <<'PY'
import json
from pathlib import Path
import sys

packages = json.loads(Path(sys.argv[1]).read_text())["packages"]
for name, version in [("keyring", "3.6.3"), ("dbus-secret-service", "4.1.0")]:
    package, = [package for package in packages if package["name"] == name]
    assert package["version"] == version and package["source"].startswith("registry+"), package
    print(f"Locked registry package: {name} {version}", file=sys.stderr)
print(Path(package["manifest_path"]).parent)
PY
)
cp -r "$transport" "$replay/transport"
cp "$repo/tools/credential-store-legacy-transport.rs" "$replay/transport/src/lib.rs"
cp "$repo/contracts/credential-store-fixture.rs" "$replay/transport/src/credential_store_fixture.rs"
cp "$repo/src/secrets/secret_service/provider.rs" "$replay/transport/src/credential_store_provider.rs"

cat >> Cargo.toml <<'TOML'

dbus-secret-service = "=4.1.0"

[patch.crates-io]
dbus-secret-service = { path = "../transport" }

[[test]]
name = "credential-store-replay"
path = "src/credential_store_replay.rs"
TOML
cargo update --offline -p dbus-secret-service
cargo test --locked --test credential-store-replay
