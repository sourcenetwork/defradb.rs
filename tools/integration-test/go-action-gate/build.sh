#!/usr/bin/env bash
set -euo pipefail

fixture="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$fixture/../../.." && pwd)"
out="${1:?pass the path for the Go action-gate executable}"
mkdir -p "$(dirname "$out")"
out="$(cd "$(dirname "$out")" && pwd)/$(basename "$out")"
lib="$repo/crates/foundation/defra-version/src/lib.rs"
pin_of() { sed -n "s/^pub const $1: &str = \"\(.*\)\";$/\1/p" "$lib"; }
tag="$(pin_of GO_COMPAT_TAG)"
commit="$(pin_of GO_COMPAT_COMMIT)"
pin="${tag:-$commit}"
: "${pin:?missing Go compatibility baseline}"
key="$( { printf '%s\n' "$pin"; cat "$fixture/build.sh" "$fixture/gate.go"; } | git hash-object --stdin)"
if [[ -x "$out" && -f "$out.stamp" && "$(cat "$out.stamp")" == "$key" ]]; then
    exit 0
fi
src="$(mktemp -d "$(dirname "$out")/go-source.XXXXXX")"
trap 'rm -rf "$src"' EXIT
curl -fsSL "https://codeload.github.com/sourcenetwork/defradb/tar.gz/$pin" |
    tar -xz --strip-components 1 -C "$src"

action="$src/internal/db/action/action.go"
start='return Set(ctx, multistore, events, collectionID, action, client.InProgressActionStatus)'
if [[ "$(grep -Fxc "$(printf '\t%s' "$start")" "$action")" != 1 ]]; then
    echo "Go action registration changed at $pin. Update the action gate insertion point." >&2
    exit 1
fi
awk -v start="$start" '
    $0 == "\t" start {
        print "\tif err := Set(ctx, multistore, events, collectionID, action, client.InProgressActionStatus); err != nil {"
        print "\t\treturn err"
        print "\t}"
        print "\treturn testoHoldAction(collectionID, action)"
        next
    }
    { print }
' "$action" > "$src/action.go"
mv "$src/action.go" "$action"
cp "$fixture/gate.go" "$src/internal/db/action/testo_gate.go"
cd "$src"
version=github.com/sourcenetwork/defradb/version
ldflags="-s -w -X $version.GitRelease=${tag:-action-gate}"
if [[ -z "$tag" ]]; then
    ldflags+=" -X $version.GitCommit=$commit"
fi
GOTOOLCHAIN=go1.26.10 go build -trimpath \
    -ldflags "$ldflags" \
    -o "$src/defradb" ./cmd/defradb
printf '%s\n' "$key" > "$src/stamp"
mv "$src/defradb" "$out"
mv "$src/stamp" "$out.stamp"
