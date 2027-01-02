#!/usr/bin/env bash
# Builds the binaries that tests launch, once per run, and hands their paths to
# every test. A test that builds its own overwrites the one shared
# `target/<profile>/defra` while other tests are running it.
#
# Usage: build-test-binaries.sh integration|vera|conformance|convert
# A binary whose variable is already set (CI sets them) is not built.
set -euo pipefail

target="${CARGO_TARGET_DIR:-target}"
out="$target/test-binaries"
mkdir -p "$out"

build() {
    local var=$1 name=$2
    shift 2
    [[ -n "${!var:-}" ]] && return
    cargo build -q -p cli --profile super-dev "$@"
    cp "$target/super-dev/defradb" "$out/$name"
    echo "$var=$(cd "$out" && pwd)/$name" >> "$NEXTEST_ENV"
}

# The Go converter and the command that ages a store's data keys, for the tests
# that convert a Go store. A failed build, on a machine without Go included,
# leaves the variable unset: those tests then fail naming what to set, and every
# other test still runs.
build_go() {
    local var=$1 name=$2 package=$3 dir
    [[ -n "${!var:-}" ]] && return
    dir="$(cd "$out" && pwd)"
    if ! (cd tools/go-convert && CGO_ENABLED=0 go build -trimpath -o "$dir/$name" "$package"); then
        echo "warning: $name did not build: set $var to a built one" >&2
        return
    fi
    echo "$var=$dir/$name" >> "$NEXTEST_ENV"
}

# A test that spawns the Rust CLI without `--rootdir` would read the
# developer's ~/.defradb. Point the fallback at a config that does not parse,
# so such a spawn fails on every machine (#2193). Spawn the CLI through
# `integration_test::cli_command` instead. Go's defradb ignores this variable.
poison_rootdir() {
    local dir="$target/poisoned-rootdir"
    mkdir -p "$dir"
    printf 'spawned without --rootdir: use integration_test::cli_command: [\n' > "$dir/config.yaml"
    echo "DEFRA_ROOTDIR=$(cd "$dir" && pwd)" >> "$NEXTEST_ENV"
}

case "${1:-}" in
    integration)
        poison_rootdir
        build DEFRA_RUST_BINARY defra
        ;;
    vera)
        build DEFRA_VERA_BINARY defra-vera --features vera
        ;;
    # Conformance would otherwise launch `target/debug/defradb`, which nextest never rebuilds.
    conformance)
        build DEFRA_CONFORMANCE_BINARY defra
        ;;
    convert)
        build_go DEFRA_CONVERT_BINARY defradb-convert ./cmd/defradb-convert
        build_go DEFRA_CONVERT_AGE_BINARY age-data-keys ./cmd/age-data-keys
        ;;
    *)
        echo "usage: $0 integration|vera|conformance|convert" >&2
        exit 2
        ;;
esac
