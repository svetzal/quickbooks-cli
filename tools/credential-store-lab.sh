#!/usr/bin/env bash
set -euo pipefail

# Run the same contract against an unchanged legacy revision or a replacement tree.
repo=$(cd -- "$(dirname -- "$0")/.." && pwd)
revision=${1:-working-tree}
lab=$(mktemp -d)
trap 'find "$lab" -depth -delete' EXIT
mkdir -p "$lab/source" "$lab/home"
mkdir -m 700 "$lab/runtime"
case "$revision" in
    working-tree)
        git -C "$repo" rev-parse HEAD
        cp -r "$repo"/{Cargo.toml,Cargo.lock,src,contracts} "$lab/source/"
        ;;
    *)
        commit=$(git -C "$repo" rev-parse --verify --end-of-options "$revision^{commit}")
        echo "$commit"
        git -C "$repo" archive "$commit" Cargo.toml Cargo.lock src contracts |
            tar -x -C "$lab/source"
        ;;
esac
mkdir -p "$lab/source/contracts"
cp "$repo"/contracts/credential-store-{v2,fixture}.rs "$lab/source/contracts/"
cp "$repo/tools/credential-store-lab.rs" "$lab/source/src/credential_store_lab.rs"
cp "$repo/tools/credential-store-legacy-errors.rs" "$lab/source/src/credential_store_legacy_errors.rs"
cd "$lab/source"
rustc --version
sha256sum contracts/credential-store-{v2,fixture}.rs Cargo.toml Cargo.lock src/secrets.rs
if [[ -d src/secrets ]]; then
    find src/secrets -name '*.rs' -print0 | sort -z | xargs -0 sha256sum
fi
features=()
if rg -q '^keyring = ' Cargo.toml; then
    # Expose the already-locked transitive transport to the lab fixture driver.
    printf '\ndbus-secret-service = "=4.1.0"\n' >> Cargo.toml
    features=(--features legacy-keyring)
fi
cat >> Cargo.toml <<'TOML'

# Expose the already-locked D-Bus connection for GNOME fixture setup.
[dependencies.dbus]
version = "=0.9.11"

[features]
legacy-keyring = []

[[bin]]
name = "credential-store-lab"
path = "src/credential_store_lab.rs"
TOML
cargo update --offline -p qbo
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$lab/target}
# Gives current sources the function names that the contract calls. Older
# revisions have those functions and ignore this.
export RUSTFLAGS="${RUSTFLAGS:-} --cfg credential_lab"
cargo build --locked --bin credential-store-lab "${features[@]}"

gnome-keyring-daemon --version
env -u GNOME_KEYRING_CONTROL -u DBUS_SESSION_BUS_ADDRESS \
    HOME="$lab/home" XDG_CONFIG_HOME="$lab/home/config" XDG_DATA_HOME="$lab/home/data" \
    XDG_CACHE_HOME="$lab/home/cache" XDG_RUNTIME_DIR="$lab/runtime" \
    dbus-run-session -- bash -euo pipefail -c '
        # Capture only OpenSession calls. Other methods can carry secrets.
        coproc TRACE { exec stdbuf -oL dbus-monitor --monitor "type=method_call,interface=org.freedesktop.Secret.Service,member=OpenSession"; }
        trace_pid=$TRACE_PID
        exec {trace_fd}<&"${TRACE[0]}"
        trap "kill $trace_pid 2>/dev/null || true" EXIT
        # The monitor receives its own NameAcquired signal after becoming ready.
        until [[ ${line:-} == *member=NameAcquired* ]]; do
            IFS= read -r -u "$trace_fd" line
        done
        "$1"
        # Synchronize on a synthetic final OpenSession marker so all earlier calls
        # are consumed before checking their algorithms.
        gdbus call --session --dest org.freedesktop.secrets --object-path /org/freedesktop/secrets --method org.freedesktop.Secret.Service.OpenSession lab-end "<\"\">" >/dev/null 2>&1 || true
        count=0
        ended=0
        while IFS= read -r -u "$trace_fd" line; do
            [[ $line == *member=OpenSession* ]] || continue
            IFS= read -r -u "$trace_fd" line
            case "$line" in
                *"string \"lab-end\""*) ended=1; break ;;
                *"string \"plain\""*) ((++count)) ;;
                *"string "*) echo "Unexpected OpenSession algorithm: $line" >&2; exit 1 ;;
            esac
        done
        ((ended && count > 1))
        echo "Observed OpenSession algorithm for all $count fixture and CLI calls: plain"
    ' bash "$CARGO_TARGET_DIR/debug/credential-store-lab"
