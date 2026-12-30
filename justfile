# DefraDB.rs task runner.
#
#   just              list every target, grouped
#   just setup        one-command onboarding, no sudo, no package manager
#   just gate         what you must make green before asking for a review
#   just ci           reproduce the CI pipeline locally
#
# Every tool `setup` installs lands in .tooling/ inside the repo and is put on
# PATH by the export below. Nothing is written outside this directory and
# nothing needs root, so the same commands work on Arch, Debian, Fedora, Alpine
# and macOS without a package-manager matrix to keep in sync.

set shell := ["bash", "-euo", "pipefail", "-c"]
set dotenv-load := false

root        := justfile_directory()
tooling     := root / ".tooling"
tooling_bin := tooling / "bin"
go_root     := tooling / "go"
jdk_root    := tooling / "jdk"

# Pinned to what CI uses. GO_COMPAT_COMMIT declares go 1.26.10; Cargo.toml sets
# rust-version 1.100; proofs/lean/lean-toolchain pins Lean v4.18.0; #1310 pins
# TLC 1.7.4 by checksum. The upstream 1.8.0 pre-release asset is rolling and
# cannot provide a reproducible clean-checkout gate.
protoc_version := "35.1"
go_version     := "1.26.10"
jdk_release    := "jdk-21.0.12+8"
jq_version     := "1.8.1"
tla_version    := "1.7.4"
tla_sha256     := "936a262061c914694dfd669a543be24573c45d5aa0ff20a8b96b23d01e050e88"

# Pinned to ci.yml's wasm-check job.
firefox_version     := "153.0.3"
geckodriver_version := "0.37.1"

# SIFT-small: 10k base vectors, 100 queries, published ground truth. The only
# real (non-synthetic) corpus the vector benchmarks measure recall against.
sift_sha256 := "b8f1e59b20319ac44279d5251706909dd3a5b8ca5ce2a11ddb1e73902252770e"

# protoc publishes no per-asset checksum file, so its hashes are embedded.
# Go and Temurin publish theirs, and are verified against upstream at install
# time rather than duplicated here.
protoc_sha256_linux_x86_64  := "6930ebf62bd4ea607b98fff052596c6ee564b9835b4ce172c75a3f53ae9d91b7"
protoc_sha256_linux_aarch64 := "01bf9d08808c7f96678b63f4bd8efa559bb4f83d5a7a270d5edaf507f9d5d9cf"
protoc_sha256_osx_x86_64    := "537d73604a344ded6fc94e98e07e529d4fe3e4a0b09e59905353950fafc2a1f7"
protoc_sha256_osx_aarch64   := "193289af0470c6a1aada357d4fba0bbf8d78bfaac8b5e42ca30af2ef75583de2"

# .tooling/bin wins over the system copies, so a repo-local protoc/java/go is
# used even when the distro ships an older one. elan installs lake into its own
# home rather than .tooling, so that bin directory has to be on PATH too or
# `just lean` cannot find lake after `just setup`.
# rustup is installed with --no-modify-path, so cargo's bin directory is only
# on PATH if the user already had it. Without this, every recipe after
# setup-rust fails to find cargo on a fresh machine.
# The Go defradb the go_* and go-http suites run, under its pin in the
# harness cache: GO_COMPAT_TAG when set, else GO_COMPAT_COMMIT, as CI lays it out.
go_defradb_pin := `f=crates/foundation/defra-version/src/lib.rs; tag=$(sed -n 's/^pub const GO_COMPAT_TAG: &str = "\(.*\)";$/\1/p' "$f"); commit=$(sed -n 's/^pub const GO_COMPAT_COMMIT: &str = "\(.*\)";$/\1/p' "$f"); echo "${tag:-$commit}"`
go_defradb_dir := home_directory() / ".cache/defra-harness" / go_defradb_pin
cargo_bin := env('CARGO_HOME', home_directory() / ".cargo") / "bin"
elan_bin  := env('ELAN_HOME', home_directory() / ".elan") / "bin"
export PATH := tooling_bin + ":" + go_root + "/bin" + ":" + go_defradb_dir + ":" + cargo_bin + ":" + elan_bin + ":" + env('PATH')

# Integration areas: the top-level modules of the testo and legacy test binaries
# in tools/integration-test. An area in both runs in both.
integration_suites := "acp backup collection collection_version downsample_windows encryption explain export index issues matchers mutation net node pg_compat query searchable_encryption signature subscription truncate_deferred_indexes txn view basic cursor fts identity nac vector vera"

# Cargo profile for the build and test recipes. `dev` is the stock debug
# profile and the default; `just profile=super-dev test` opts into the lean
# profile, which builds into target/super-dev/ and keeps ~7.5x less debug
# object volume — see Cargo.toml. Release recipes ignore this.
profile := "dev"

_default:
    @just --list --unsorted

# sha256 of a file, portable across Linux (sha256sum) and macOS (shasum).
[private]
_sha256 file:
    #!/usr/bin/env bash
    set -euo pipefail
    if command -v sha256sum >/dev/null 2>&1; then sha256sum "{{ file }}" | awk '{print $1}'
    elif command -v shasum >/dev/null 2>&1; then shasum -a 256 "{{ file }}" | awk '{print $1}'
    else echo "error: no sha256 tool found" >&2; exit 1; fi

# ---------------------------------------------------------------------------
# Setup
# ---------------------------------------------------------------------------

# Install core development tools. Browser tools install best-effort: the
# browser suites name what they need when it is missing.
[group('setup')]
setup: setup-rust setup-jq setup-cargo-tools setup-protoc setup-go setup-go-action-gate setup-go-defradb setup-jdk setup-lean setup-tla setup-browser
    @echo
    @just doctor

# Rust toolchain, the components CI needs, and the wasm target.
#
# Trust boundary: this and setup-lean pipe an upstream install script into sh
# (rustup.rs, elan-init.sh), which is how both ecosystems distribute. Every
# other tool here is fetched as an archive and checksum-verified.
[doc("Rust toolchain, CI's components, and the wasm32 target.")]
[group('setup')]
setup-rust:
    #!/usr/bin/env bash
    set -euo pipefail
    if ! command -v rustup >/dev/null 2>&1; then
        echo "installing rustup (user-space, no sudo)"
        curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --no-modify-path
        # shellcheck disable=SC1090
        source "${CARGO_HOME:-$HOME/.cargo}/env"
    fi
    # rust-toolchain.toml names the toolchain, its components and the wasm32 target. rustup 1.28+
    # installs it with a bare `toolchain install`; 1.27 needs a toolchain argument there, but its
    # cargo proxy installs the pinned toolchain on first use.
    rustup toolchain install --no-self-update 2>/dev/null || cargo --version
    echo "rust: $(rustc --version)"

# jq is required by setup-cargo-tools (lockfile-matched wasm-bindgen) and by
# setup-jdk (Temurin checksum lookup). Installed rather than assumed, so a host
# without it does not silently skip those steps.
[doc("jq, used by the wasm-bindgen and JDK checksum lookups.")]
[group('setup')]
setup-jq:
    #!/usr/bin/env bash
    set -euo pipefail
    if command -v jq >/dev/null 2>&1; then echo "jq: $(jq --version)"; exit 0; fi
    case "$(uname -s)" in
        Linux)  os=linux ;;
        Darwin) os=macos ;;
        *) echo "unsupported OS: $(uname -s)" >&2; exit 1 ;;
    esac
    case "$(uname -m)" in
        x86_64|amd64)  arch=amd64 ;;
        aarch64|arm64) arch=arm64 ;;
        *) echo "unsupported arch: $(uname -m)" >&2; exit 1 ;;
    esac
    mkdir -p "{{ tooling_bin }}"
    curl -fsSL -o "{{ tooling_bin }}/jq" \
        "https://github.com/jqlang/jq/releases/download/jq-{{ jq_version }}/jq-${os}-${arch}"
    chmod 0755 "{{ tooling_bin }}/jq"
    echo "jq: $({{ tooling_bin }}/jq --version)"

# cbindgen generates the FFI C header; wasm-pack and wasm-bindgen-cli build and
# test the browser client. wasm-bindgen-cli must match the wasm-bindgen version
# in Cargo.lock exactly or the test runner refuses the module, so it is derived
# rather than pinned by hand.
[doc("cbindgen, wasm-pack, cargo-nextest, and a lockfile-matched wasm-bindgen-cli.")]
[group('setup')]
setup-cargo-tools:
    #!/usr/bin/env bash
    set -euo pipefail
    command -v cbindgen  >/dev/null 2>&1 || cargo install cbindgen --locked
    command -v wasm-pack >/dev/null 2>&1 || cargo install wasm-pack --locked
    command -v cargo-nextest >/dev/null 2>&1 || cargo install cargo-nextest --locked
    command -v jq >/dev/null 2>&1 || { echo "error: jq is required; run 'just setup-jq'" >&2; exit 1; }
    meta="$(cargo metadata --format-version 1 --filter-platform wasm32-unknown-unknown)"
    wb_version="$(echo "$meta" | jq -r '.packages[] | select(.name=="wasm-bindgen") | .version' | head -1)"
    if [ -z "$wb_version" ] || [ "$wb_version" = "null" ]; then
        echo "error: wasm-bindgen not found in the wasm32 dependency graph" >&2
        echo "       wasm tests cannot run without a matching wasm-bindgen-cli" >&2
        exit 1
    fi
    have="$(wasm-bindgen --version 2>/dev/null | awk '{print $2}' || true)"
    if [ "${have:-none}" != "$wb_version" ]; then
        cargo install wasm-bindgen-cli --version "$wb_version" --locked
    fi
    echo "wasm-bindgen-cli: $wb_version (matched to Cargo.lock)"

# The lint compiler is pinned independently of the application toolchain.
[group('setup')]
setup-code-shape: setup-rust setup-jq
    .github/scripts/code-shape.sh setup

# protoc, required by crates/building-blocks/orbis's build.rs (proto/orbis.proto via tonic-prost-build).
[doc("protoc, required by crates/building-blocks/orbis's build.rs.")]
[group('setup')]
setup-protoc:
    #!/usr/bin/env bash
    set -euo pipefail
    target="{{ tooling_bin }}/protoc"
    # Re-fetch when the installed copy does not match the pin, so bumping
    # protoc_version takes effect without a clean-tooling.
    if [ -x "$target" ] && "$target" --version 2>/dev/null | grep -q " {{ protoc_version }}$"; then
        echo "protoc: {{ protoc_version }} already installed"; exit 0
    fi
    case "$(uname -s)" in
        Linux)  os=linux ;;
        Darwin) os=osx ;;
        *) echo "unsupported OS: $(uname -s)" >&2; exit 1 ;;
    esac
    case "$(uname -m)" in
        x86_64|amd64)  arch=x86_64 ;;
        aarch64|arm64) arch=aarch_64 ;;
        *) echo "unsupported arch: $(uname -m)" >&2; exit 1 ;;
    esac
    case "${os}-${arch}" in
        linux-x86_64)  want="{{ protoc_sha256_linux_x86_64 }}" ;;
        linux-aarch_64) want="{{ protoc_sha256_linux_aarch64 }}" ;;
        osx-x86_64)    want="{{ protoc_sha256_osx_x86_64 }}" ;;
        osx-aarch_64)  want="{{ protoc_sha256_osx_aarch64 }}" ;;
    esac
    url="https://github.com/protocolbuffers/protobuf/releases/download/v{{ protoc_version }}/protoc-{{ protoc_version }}-${os}-${arch}.zip"
    tmp="$(mktemp -d)"; trap 'rm -rf "$tmp"' EXIT
    echo "fetching protoc {{ protoc_version }} for ${os}-${arch}"
    curl -fsSL -o "$tmp/protoc.zip" "$url"
    got="$(just _sha256 "$tmp/protoc.zip")"
    [ "$got" = "$want" ] || { echo "error: protoc checksum mismatch" >&2; echo "  expected $want" >&2; echo "  got      $got" >&2; exit 1; }
    unzip -q "$tmp/protoc.zip" -d "$tmp/out"
    # Upstream layout: prefix/bin/protoc next to prefix/include, so protoc
    # resolves the well-known google/protobuf/*.proto imports via ../include.
    rm -rf "{{ tooling }}/protoc"
    mkdir -p "{{ tooling }}/protoc" "{{ tooling_bin }}"
    cp -R "$tmp/out/bin" "$tmp/out/include" "{{ tooling }}/protoc/"
    chmod 0755 "{{ tooling }}/protoc/bin/protoc"
    ln -sf "{{ tooling }}/protoc/bin/protoc" "$target"
    echo "protoc: $("$target" --version)"

[doc("geckodriver (and Firefox if missing), for the browser wasm tests.")]
[group('setup')]
setup-browser:
    #!/usr/bin/env bash
    set -euo pipefail
    target="{{ tooling_bin }}/geckodriver"
    if [ -x "$target" ] && "$target" --version 2>/dev/null | grep -q " {{ geckodriver_version }} "; then
        echo "geckodriver: {{ geckodriver_version }} already installed"
    else
        case "$(uname -s)-$(uname -m)" in
            Linux-x86_64|Linux-amd64)   asset="linux64.tar.gz" ;;
            Linux-aarch64|Linux-arm64)  asset="linux-aarch64.tar.gz" ;;
            Darwin-x86_64)              asset="macos.tar.gz" ;;
            Darwin-arm64)               asset="macos-aarch64.tar.gz" ;;
            *) echo "unsupported platform: $(uname -s)-$(uname -m)" >&2; exit 1 ;;
        esac
        url="https://github.com/mozilla/geckodriver/releases/download/v{{ geckodriver_version }}/geckodriver-v{{ geckodriver_version }}-${asset}"
        tmp="$(mktemp -d)"; trap 'rm -rf "$tmp"' EXIT
        echo "fetching geckodriver {{ geckodriver_version }} for $(uname -s)-$(uname -m)"
        curl -fsSL -o "$tmp/gd.tar.gz" "$url"
        mkdir -p "{{ tooling_bin }}"
        tar -C "{{ tooling_bin }}" -xzf "$tmp/gd.tar.gz"
        chmod 0755 "$target"
        echo "geckodriver: $("$target" --version | head -1)"
    fi
    # A system Firefox is used when present; the pinned build is only fetched
    # when there is nothing to drive, so this stays cheap on a normal machine.
    if firefox="$(bash tools/find-firefox.sh "{{ tooling }}")"; then
        echo "firefox: $("$firefox" --version) ($firefox)"; exit 0
    fi
    case "$(uname -s)-$(uname -m)" in
        Linux-x86_64|Linux-amd64)  ff_platform="linux-x86_64" ;;
        Linux-aarch64|Linux-arm64) ff_platform="linux-aarch64" ;;
        *) echo "warning: Firefox not found and no pinned build for $(uname -s)-$(uname -m)" >&2
           echo "         browser tests need it: install Firefox, then re-run: just setup-browser" >&2; exit 0 ;;
    esac
    tmp="$(mktemp -d)"; trap 'rm -rf "$tmp"' EXIT
    url="https://download-installer.cdn.mozilla.net/pub/firefox/releases/{{ firefox_version }}/${ff_platform}/en-US/firefox-{{ firefox_version }}.tar.xz"
    echo "fetching firefox {{ firefox_version }} for ${ff_platform}"
    curl -fsSL -o "$tmp/firefox.tar.xz" "$url"
    # Mozilla publishes a digest per release; verify rather than trust.
    want="$(curl -fsSL "https://download-installer.cdn.mozilla.net/pub/firefox/releases/{{ firefox_version }}/SHA256SUMS" \
            | awk -v p="${ff_platform}/en-US/firefox-{{ firefox_version }}.tar.xz" '$2 == p {print $1}')"
    got="$(just _sha256 "$tmp/firefox.tar.xz")"
    [ -n "$want" ] || { echo "error: no published digest for ${ff_platform}" >&2; exit 1; }
    [ "$want" = "$got" ] || { echo "error: firefox checksum mismatch" >&2; echo "  expected $want" >&2; echo "  got      $got" >&2; exit 1; }
    rm -rf "{{ tooling }}/firefox"
    tar -C "{{ tooling }}" -xJf "$tmp/firefox.tar.xz"
    echo "firefox: $("{{ tooling }}/firefox/firefox" --version) (.tooling)"

# SIFT-small, for the vector benchmarks' recall measurement. Not part of
# `just setup`: the benches skip cleanly without it, and it is a network fetch
# most work does not need.
[doc("SIFT-small corpus (5 MB), for real-data vector recall.")]
[group('setup')]
setup-sift:
    #!/usr/bin/env bash
    set -euo pipefail
    root="{{ tooling }}/sift"
    if [ -f "$root/siftsmall/siftsmall_base.fvecs" ]; then
        echo "sift: already present at $root"; exit 0
    fi
    tmp="$(mktemp -d)"; trap 'rm -rf "$tmp"' EXIT
    echo "fetching siftsmall from the TEXMEX corpus"
    curl -fsSL -o "$tmp/siftsmall.tar.gz" \
        "ftp://ftp.irisa.fr/local/texmex/corpus/siftsmall.tar.gz"
    got="$(just _sha256 "$tmp/siftsmall.tar.gz")"
    [ "$got" = "{{ sift_sha256 }}" ] || {
        echo "error: siftsmall checksum mismatch" >&2
        echo "  expected {{ sift_sha256 }}" >&2
        echo "  got      $got" >&2
        exit 1
    }
    mkdir -p "$root"
    tar -C "$root" -xzf "$tmp/siftsmall.tar.gz"
    echo "sift: $root/siftsmall"

# Vector index benchmarks, including the SIFT-small recall measurement when
# `just setup-sift` has been run.
[doc("Vector index benchmarks (insert/update/delete/search/kernels).")]
[group('test')]
bench-vector *args:
    cargo bench -p benches --bench sift --bench vector_search \
        --bench vector_mutations {{ args }}

# criterion writes results to target/criterion/<group>/<function>, keyed by
# group and function name and never by binary. Its uniquifier is per-process, so
# two targets sharing a group *and* function name overwrite each other silently.
# Group names are distinct today; this keeps them that way.
[doc("Fail if two bench targets share a criterion group name.")]
[group('check')]
bench-groups:
    #!/usr/bin/env bash
    set -uo pipefail
    dupes=""
    for g in $(grep -ho 'benchmark_group("[^"]*")' benches/benches/*.rs | sort -u); do
        n=$(grep -l -- "$g" benches/benches/*.rs | wc -l | tr -d ' ')
        if [ "$n" -gt 1 ]; then dupes="$dupes  $g in $n targets"$'\n'; fi
    done
    if [ -n "$dupes" ]; then
        echo "criterion group names collide across targets:" >&2
        printf '%s' "$dupes" >&2
        exit 1
    fi
    echo "criterion group names: no collisions across $(ls benches/benches/*.rs | wc -l | tr -d ' ') targets"

# Profile one bench target with symbols. `[profile.bench]` inherits release's
# `strip = true`, so a bench binary carries no symbols and a profiler resolves
# nothing; `[profile.profile]` keeps them. criterion's own `--profile-time`
# runs the benchmark without its sampling/analysis phases.
[doc("Profile one bench target with symbols, under an external profiler.")]
[group('test')]
bench-profile target seconds="10" *args:
    cargo bench --profile profile -p benches --bench {{ target }} -- \
        --profile-time {{ seconds }} {{ args }}

# Go, for the FFI compatibility harness and the Go-parity integration suites.
[doc("Go, for the FFI harness and the Go-parity suites.")]
[group('setup')]
setup-go:
    #!/usr/bin/env bash
    set -euo pipefail
    if [ -x "{{ go_root }}/bin/go" ] && "{{ go_root }}/bin/go" version 2>/dev/null | grep -q "go{{ go_version }} "; then
        echo "go: {{ go_version }} already installed"; exit 0
    fi
    case "$(uname -s)" in
        Linux)  os=linux ;;
        Darwin) os=darwin ;;
        *) echo "unsupported OS: $(uname -s)" >&2; exit 1 ;;
    esac
    case "$(uname -m)" in
        x86_64|amd64)  arch=amd64 ;;
        aarch64|arm64) arch=arm64 ;;
        *) echo "unsupported arch: $(uname -m)" >&2; exit 1 ;;
    esac
    url="https://go.dev/dl/go{{ go_version }}.${os}-${arch}.tar.gz"
    tmp="$(mktemp -d)"; trap 'rm -rf "$tmp"' EXIT
    echo "fetching go {{ go_version }} for ${os}-${arch}"
    curl -fsSL -o "$tmp/go.tar.gz" "$url"
    # go.dev's download index carries a sha256 per file; verify rather than
    # trust. (The .sha256 sibling URL redirects to an HTML page, not a digest.)
    command -v jq >/dev/null 2>&1 || { echo "error: jq is required; run 'just setup-jq'" >&2; exit 1; }
    want="$(curl -fsS "https://go.dev/dl/?mode=json&include=all" \
        | jq -r --arg f "go{{ go_version }}.${os}-${arch}.tar.gz" \
            '.[].files[] | select(.filename==$f) | .sha256' | head -1)"
    [ -n "$want" ] && [ "$want" != "null" ] || { echo "error: no published checksum for go{{ go_version }} ${os}-${arch}" >&2; exit 1; }
    got="$(just _sha256 "$tmp/go.tar.gz")"
    [ "$got" = "$want" ] || { echo "error: go checksum mismatch" >&2; echo "  expected $want" >&2; echo "  got      $got" >&2; exit 1; }
    mkdir -p "{{ tooling }}"
    rm -rf "{{ go_root }}"
    tar -C "{{ tooling }}" -xzf "$tmp/go.tar.gz"
    echo "go: $({{ go_root }}/bin/go version)"

# The Go defradb at the pinned baseline, the way ci.yml's go-defradb job gets
# it: the release binary when GO_COMPAT_TAG is set, else a build of
# GO_COMPAT_COMMIT on GO_COMPAT_BRANCH. A host with no release asset builds the
# tag instead. DEFRADB_GO_REPO, when set, is the source checkout to build from.
[doc("The Go defradb at the pinned baseline, for the go_* and go-http suites.")]
[group('setup')]
setup-go-defradb:
    #!/usr/bin/env bash
    set -euo pipefail
    lib=crates/foundation/defra-version/src/lib.rs
    pin_of() { sed -n "s/^pub const $1: &str = \"\(.*\)\";$/\1/p" "$lib"; }
    commit="$(pin_of GO_COMPAT_COMMIT)"
    branch="$(pin_of GO_COMPAT_BRANCH)"
    tag="$(pin_of GO_COMPAT_TAG)"
    dir="{{ go_defradb_dir }}"
    bin="$dir/defradb"
    if [ -x "$bin" ]; then
        echo "go defradb: ${tag:-$commit} already at $bin"; exit 0
    fi
    mkdir -p "$dir"
    tmp="$(mktemp -d)"; trap 'rm -rf "$tmp"' EXIT
    asset=""
    if [ -n "$tag" ]; then
        case "$(uname -s)-$(uname -m)" in
            Linux-x86_64|Linux-amd64)  asset="defradb_${tag#v}_linux_x86_64" ;;
            Darwin-arm64|Darwin-aarch64) asset="defradb_${tag#v}_darwin_arm64" ;;
        esac
    fi
    if [ -n "$asset" ]; then
        base="https://github.com/sourcenetwork/defradb/releases/download/${tag}"
        echo "fetching go defradb ${tag} (${asset})"
        curl -fsSL -o "$tmp/defradb" "$base/$asset"
        curl -fsSL -o "$tmp/checksums.txt" "$base/defradb_${tag#v}_checksums.txt"
        want="$(awk -v f="$asset" '$2==f {print $1}' "$tmp/checksums.txt")"
        [ -n "$want" ] || { echo "error: no published checksum for $asset" >&2; exit 1; }
        got="$(just _sha256 "$tmp/defradb")"
        [ "$got" = "$want" ] || { echo "error: go defradb checksum mismatch" >&2; echo "  expected $want" >&2; echo "  got      $got" >&2; exit 1; }
    else
        ref="${tag:-$commit}"
        [ -n "$ref" ] && [ -n "$branch" ] || { echo "error: no Go pin in $lib" >&2; exit 1; }
        command -v go >/dev/null 2>&1 || { echo "error: go is required to build $ref; run 'just setup-go'" >&2; exit 1; }
        src="$tmp/defradb-src"
        if [ -n "${DEFRADB_GO_REPO:-}" ]; then
            git -C "$DEFRADB_GO_REPO" rev-parse --verify --quiet "${ref}^{commit}" >/dev/null \
                || { echo "error: $ref is not in $DEFRADB_GO_REPO; fetch origin there first" >&2; exit 1; }
            git -C "$DEFRADB_GO_REPO" worktree add --detach "$src" "$ref"
            trap 'git -C "$DEFRADB_GO_REPO" worktree remove --force "$src"; rm -rf "$tmp"' EXIT
        else
            git clone --filter=blob:none --branch "$branch" https://github.com/sourcenetwork/defradb "$src"
            git -C "$src" checkout "$ref"
        fi
        echo "building go defradb $ref with $(go version)"
        make -C "$src" build path="$tmp/defradb"
    fi
    chmod +x "$tmp/defradb"
    mv "$tmp/defradb" "$bin"
    "$bin" version --format json
    echo "go defradb: $bin"

# The Go converter's test fixtures: a Go node at the pinned baseline is started,
# filled, stopped cleanly and archived with its keys, and the converter is run
# over each archive. Writes tools/go-convert/fixtures, which is committed; run it
# after changing the converter's output and commit the result.
[doc("Regenerate tools/go-convert/fixtures from the pinned Go node.")]
[group('setup')]
convert-fixtures:
    #!/usr/bin/env bash
    set -euo pipefail
    export PATH="{{ go_root }}/bin:$PATH"
    DEFRA_GO_BINARY="${DEFRA_GO_BINARY:-{{ go_defradb_dir }}/defradb}"
    export DEFRA_GO_BINARY
    [ -x "$DEFRA_GO_BINARY" ] \
        || { echo "error: no Go defradb at $DEFRA_GO_BINARY; run 'just setup-go-defradb'" >&2; exit 1; }
    tools/go-convert/fixtures.sh "$@"

[doc("Build the Go fixture for action-listing scenarios at the pinned baseline.")]
[group('setup')]
setup-go-action-gate:
    bash tools/integration-test/go-action-gate/build.sh target/go/defradb-action-gate

# A JDK, required by TLC. proofs/README.md asks for Java 11+; Temurin 21 is LTS.
[doc("A Temurin JDK, required by TLC.")]
[group('setup')]
setup-jdk:
    #!/usr/bin/env bash
    set -euo pipefail
    # Version-stamped so bumping jdk_release re-fetches instead of short-circuiting.
    stamp="{{ jdk_root }}/.release"
    if [ -x "{{ jdk_root }}/bin/java" ] && [ "$(cat "$stamp" 2>/dev/null)" = "{{ jdk_release }}" ]; then
        echo "jdk: {{ jdk_release }} already installed"; exit 0
    fi
    command -v jq >/dev/null 2>&1 || { echo "error: jq is required; run 'just setup-jq'" >&2; exit 1; }
    case "$(uname -s)" in
        Linux)  os=linux ;;
        Darwin) os=mac ;;
        *) echo "unsupported OS: $(uname -s)" >&2; exit 1 ;;
    esac
    case "$(uname -m)" in
        x86_64|amd64)  arch=x64 ;;
        aarch64|arm64) arch=aarch64 ;;
        *) echo "unsupported arch: $(uname -m)" >&2; exit 1 ;;
    esac
    # A pinned release, not Adoptium's floating "latest" stream, and the
    # checksum Adoptium publishes for exactly that asset.
    rel_enc="$(printf '%s' "{{ jdk_release }}" | sed 's/+/%2B/')"
    url="https://api.adoptium.net/v3/binary/version/${rel_enc}/${os}/${arch}/jdk/hotspot/normal/eclipse"
    want="$(curl -fsSL "https://api.adoptium.net/v3/assets/release_name/eclipse/${rel_enc}?os=${os}&architecture=${arch}&image_type=jdk" \
        | jq -r '.binaries[0].package.checksum')"
    [ -n "$want" ] && [ "$want" != "null" ] || { echo "error: no published checksum for {{ jdk_release }} ${os}-${arch}" >&2; exit 1; }
    tmp="$(mktemp -d)"; trap 'rm -rf "$tmp"' EXIT
    echo "fetching Temurin {{ jdk_release }} for ${os}-${arch}"
    curl -fsSL -o "$tmp/jdk.tar.gz" "$url"
    got="$(just _sha256 "$tmp/jdk.tar.gz")"
    [ "$got" = "$want" ] || { echo "error: JDK checksum mismatch" >&2; echo "  expected $want" >&2; echo "  got      $got" >&2; exit 1; }
    mkdir -p "$tmp/x" "{{ tooling_bin }}"
    tar -C "$tmp/x" -xzf "$tmp/jdk.tar.gz"
    rm -rf "{{ jdk_root }}"
    # Temurin tarballs unpack to a single versioned directory; on macOS the JDK
    # lives under Contents/Home inside it.
    extracted="$(find "$tmp/x" -maxdepth 1 -mindepth 1 -type d | head -1)"
    if [ -d "$extracted/Contents/Home" ]; then extracted="$extracted/Contents/Home"; fi
    mv "$extracted" "{{ jdk_root }}"
    # Symlinked onto PATH ahead of the system copy so proofs/tla/tools/tlc picks
    # this one up rather than a stub or an older runtime.
    ln -sf "{{ jdk_root }}/bin/java" "{{ tooling_bin }}/java"
    printf '%s' "{{ jdk_release }}" > "{{ jdk_root }}/.release"
    echo "jdk: $({{ jdk_root }}/bin/java -version 2>&1 | head -1)"

# elan, which provides lake and installs the Lean version that
# proofs/lean/lean-toolchain pins.
[doc("elan, lake, and the Lean version proofs/lean pins.")]
[group('setup')]
setup-lean:
    #!/usr/bin/env bash
    set -euo pipefail
    if ! command -v lake >/dev/null 2>&1; then
        echo "installing elan (provides lake)"
        curl -fsSL https://raw.githubusercontent.com/leanprover/elan/master/elan-init.sh \
            | sh -s -- -y --no-modify-path
    fi
    export PATH="${ELAN_HOME:-$HOME/.elan}/bin:$PATH"
    # Running lake inside proofs/lean makes elan resolve and fetch the pinned
    # toolchain, so the version is never specified twice.
    ( cd "{{ root }}/proofs/lean" && lake --version )
    echo "lean: pinned to $(cat "{{ root }}/proofs/lean/lean-toolchain")"

# Download the TLC jar. Delegates to proofs/tla/tools/tlc, which is the one
# place that knows the pinned version and checksum.
[doc("Download and checksum-verify the TLC jar.")]
[group('setup')]
setup-tla:
    @TLA_VERSION={{ tla_version }} TLA_SHA256={{ tla_sha256 }} proofs/tla/tools/tlc --fetch-only

# Report what is installed and what is missing. Never fails the build; it is a
# diagnostic, so it tells you the truth rather than a pass/fail.
[doc("Report which tools are installed and which are missing.")]
[group('setup')]
doctor:
    #!/usr/bin/env bash
    set -uo pipefail
    printf '%-16s %s\n' "tool" "resolved"
    printf '%-16s %s\n' "----" "--------"
    for t in rustc cargo rustfmt clippy-driver protoc go java lake cbindgen wasm-pack wasm-bindgen jq; do
        printf '%-16s %s\n' "$t" "$(command -v "$t" 2>/dev/null || echo 'MISSING')"
    done
    jar="{{ root }}/proofs/tla/tools/tla2tools.jar"
    printf '%-16s %s\n' "tla2tools.jar" "$([ -f "$jar" ] && echo "$jar" || echo 'MISSING (just setup-tla)')"
    printf '%-16s %s\n' "wasm32 target" "$(rustup target list --installed 2>/dev/null | grep -c wasm32-unknown-unknown | sed 's/^0$/MISSING/;s/^1$/installed/')"
    echo
    echo "optional, not installed by setup:"
    for t in docker node npm python3; do
        printf '%-16s %s\n' "$t" "$(command -v "$t" 2>/dev/null || echo 'missing')"
    done
    echo
    echo "browser tools (setup runs best-effort; install Firefox separately on macOS):"
    printf '%-16s %s\n' "firefox" "$(bash tools/find-firefox.sh "{{ tooling }}" 2>/dev/null || echo 'missing (just setup-browser)')"
    printf '%-16s %s\n' "geckodriver" "$(command -v geckodriver 2>/dev/null || echo 'missing (just setup-browser)')"

# ---------------------------------------------------------------------------
# Build
# ---------------------------------------------------------------------------

# Debug build of the whole workspace.
[group('build')]
build:
    cargo build --workspace --profile {{ profile }}

# Optimized build. Fat LTO, single codegen unit: slow, and what ships.
[group('build')]
build-release:
    cargo build --release -p cli

# Thin-LTO build for iteration. CI measured 1m40s vs 6m44s cold; never ship
# an artifact from this profile.
[doc("Thin-LTO build for fast iteration (never ship this profile).")]
[group('build')]
build-fast:
    cargo build --profile release-fast -p cli

# Browser client, via wasm-pack, into pkg/wasm. Matches CI's `Build WASM` step.
#
# The base wasm32 rustflags (getrandom's browser backend and simd128) live in
# .cargo/config.toml for `cargo test`. Setting
# CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS here replaces that table, so it
# carries both base flags plus `-C opt-level=z` so every wasm32 unit builds at
# `z` despite the native `[profile.release.package.*]` overrides in Cargo.toml.
[group('build')]
build-wasm:
    CARGO_PROFILE_RELEASE_OPT_LEVEL=z \
    CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS='--cfg getrandom_backend="wasm_js" -C target-feature=+simd128 -C opt-level=z' \
        wasm-pack build crates/surfaces/wasm --release --target web --out-dir ../../../pkg/wasm

[doc("Build the browser client and serve the local playground.")]
[group('build')]
playground: build-wasm
    node tools/playground/serve.mjs

# Regenerate the C header for the FFI surface.
[group('build')]
build-ffi-header:
    cbindgen --config crates/entry-points/ffi/cbindgen.toml --crate ffi --output crates/entry-points/ffi/defradb.h
    just check-ffi-header crates/entry-points/ffi/defradb.h

# Compile a generated C header as C11 and C++17 with every warning an error,
# so its inline wrappers and options structs are valid for both. -Wpadded
# fails on any struct with implicit padding: an options struct only grows at
# its end, so a gap must be an explicit reserved field.
[group('build')]
check-ffi-header header:
    #!/usr/bin/env bash
    set -euo pipefail
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    echo "#include \"$(realpath {{header}})\"" > "$work/check.c"
    cp "$work/check.c" "$work/check.cpp"
    cc -std=c11 -Wall -Wextra -Wpadded -Werror -fsyntax-only "$work/check.c"
    c++ -std=c++17 -Wall -Wextra -Wpadded -Werror -fsyntax-only "$work/check.cpp"

# Check this tree's C API against base's, as CI's C API job does: no padding,
# no function, field, typedef, enum constant or macro removed or changed,
# options structs only grown at their end, and every exported function with C
# linkage in C++. Needs cbindgen and clang.
[group('build')]
check-c-api base="origin/main":
    bash .github/scripts/check-c-api.sh {{base}}

# Regenerate the HTTP OpenAPI document served at /openapi.json.
[group('build')]
build-openapi:
    cargo run --quiet -p defra-http --bin generate-openapi

# Fail when the checked-in HTTP OpenAPI document is stale.
[group('build')]
check-openapi:
    bash .github/scripts/check-openapi.sh

# Rewrite the snapshot of the GraphQL schema clients introspect, after an
# intended change.
[group('build')]
update-introspection-snapshot:
    UPDATE_INTROSPECTION_SNAPSHOT=1 cargo nextest run -p query --lib -E 'test(=runner::introspection::snapshot_tests::the_introspected_schema_matches_the_snapshot)'

# Check the Go OpenAPI snapshot the HTTP crate merges is Go's document at
# GO_COMPAT_COMMIT, as CI's OpenAPI snapshot job does. Reads it from
# DEFRADB_GO_REPO when that is set, from GitHub otherwise.
[group('build')]
check-openapi-snapshot:
    bash .github/scripts/check-openapi-snapshot.sh

# Apple .xcframework plus the Swift import smoke test.
[group('build')]
build-apple:
    tools/apple/build-ffi.sh

# ---------------------------------------------------------------------------
# Test
# ---------------------------------------------------------------------------

# Workspace unit tests. Mirrors CI's unit-tests jobs, which exclude the suites that
# need a built binary or an external runtime.
[doc("Workspace unit tests (mirrors CI's unit-tests jobs).")]
[group('test')]
test:
    cargo nextest run --workspace --cargo-profile {{ profile }} --exclude integration-test --exclude defra-harness --exclude conformance
    cargo test --doc --workspace --profile {{ profile }} --exclude integration-test --exclude defra-harness --exclude conformance

# The only place the wasm SIMD kernels execute; they are compiled out of every
# host build. Their target-feature flag lives in .cargo/config.toml.
[doc("Browser wasm tests in headless Firefox (needs `just setup-browser`).")]
[group('test')]
test-wasm:
    #!/usr/bin/env bash
    set -euo pipefail
    command -v geckodriver >/dev/null 2>&1 || { echo "error: no geckodriver; run: just setup-browser" >&2; exit 1; }
    firefox="$(bash tools/find-firefox.sh "{{ tooling }}")" || { echo "error: no firefox; run: just setup-browser" >&2; exit 1; }
    # Only a Firefox found outside PATH (the pinned build, a macOS app bundle)
    # needs its directory exported. Prepending the directory of one already on
    # PATH would put the system bin directory ahead of .tooling and rustup.
    if ! command -v firefox >/dev/null 2>&1; then
        export PATH="$(dirname "$firefox"):$PATH"
    fi
    export CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=wasm-bindgen-test-runner
    cargo test -p defra-wasm --target wasm32-unknown-unknown --lib --tests

# Unit tests for one crate: `just test-crate crdt`.
[group('test')]
test-crate crate *args:
    cargo nextest run -p {{ crate }} --cargo-profile {{ profile }} {{ args }}

# Feature-gated suites the default workspace run skips. defra-node's p2p tests
# are in-crate and off by default, so nothing else reaches them.
[doc("Feature-gated suites the default workspace run never reaches.")]
[group('test')]
test-features:
    cargo nextest run -p telemetry --cargo-profile {{ profile }} --features otlp
    cargo nextest run -p cli --cargo-profile {{ profile }} --features otel --test telemetry_dedup
    cargo nextest run -p defra-node --cargo-profile {{ profile }} --features p2p,pinc-hub

# The WASM lens modules in tools/lenses that integration tests load. The
# target dir is pinned because the tests read tools/lenses/target whatever
# CARGO_TARGET_DIR says.
[group('test')]
build-lenses:
    cargo build --manifest-path tools/lenses/Cargo.toml --target wasm32-unknown-unknown --target-dir tools/lenses/target

# Every integration area, serially. Each spawns real nodes.
[group('test')]
integration: build-lenses
    cargo nextest run -p integration-test --cargo-profile {{ profile }}

# One integration area: `just integration-suite acp`, `just integration-suite net`.
[group('test')]
integration-suite suite *args: build-lenses
    cargo nextest run -p integration-test -E 'test(/^{{ suite }}::/) | binary({{ suite }})' --cargo-profile {{ profile }} {{ args }}

# The basic and query areas with every node's data path on a one-worker pool
# (`DEFRA_WORKERS=1`): the same suites the default pool runs, on one worker.
[group('test')]
integration-one-worker *args:
    DEFRA_WORKERS=1 cargo nextest run -p integration-test --test legacy -E 'test(/^(basic|query)::/)' --cargo-profile {{ profile }} {{ args }}

# `defradb wizard` driven through a terminal from first screen to last, health
# check included, as CI's wizard job runs it. Needs expect.
[group('test')]
wizard-test:
    cargo build -p cli --bin defradb --profile {{ profile }}
    bash tools/wizard-test.sh target/{{ if profile == "dev" { "debug" } else { profile } }}/defradb

# The ffi-test tool's own unit tests. No Go checkout or generated header needed.
[group('test')]
test-ffi:
    cargo nextest run -p ffi-test --cargo-profile {{ profile }}

# Run every listed integration area one at a time, reporting each. Keeps going
# after a failure and exits non-zero if any failed, so one red area does not
# hide the state of the rest.
[doc("Run every integration area one at a time, reporting each.")]
[group('test')]
integration-all:
    #!/usr/bin/env bash
    set -uo pipefail
    failed=()
    for suite in {{ integration_suites }}; do
        echo "== $suite =="
        cargo nextest run -p integration-test -E "test(/^$suite::/) | binary($suite)" --cargo-profile {{ profile }} || failed+=("$suite")
    done
    total=$(echo {{ integration_suites }} | wc -w | tr -d ' ')
    if [ ${#failed[@]} -gt 0 ]; then
        echo "FAILED ${#failed[@]}/${total}: ${failed[*]}" >&2
        exit 1
    fi
    echo "all ${total} listed areas passed"

# ---------------------------------------------------------------------------
# Formal methods
# ---------------------------------------------------------------------------

# TLA+, Lean, and both conformance axes. This is proofs/verify-all.sh.
[group('proofs')]
proofs: check-anchors
    proofs/verify-all.sh

# Every registry anchor, and every source file the models and docs name, resolves.
[group('proofs')]
check-anchors:
    cargo nextest run -p conformance --lib anchor::

# TLC over every model, checked against the expected red/green oracle.
[group('proofs')]
tla:
    cd proofs/tla && ./run-all.sh

# One model: `just tla-model MC_Ssi_Red_WriteSkew.cfg MC_Ssi_Red_WriteSkew.tla`.
[group('proofs')]
tla-model cfg module:
    cd proofs/tla && ./tools/tlc -config {{ cfg }} {{ module }}

# Lean proofs. Must build clean with zero `sorry`.
# A new top-level `.lean` file is built with no lakefile edit; `-R` makes Lake
# list the directory again.
[group('proofs')]
lean:
    cd proofs/lean && lake build -R

# Model-to-code binding. The Lean axis needs no binary; the TLA axis drives the
# real release binary and is serial because each test spins up real nodes.
[doc("Model-to-code binding, Lean axis (fast, no binary needed).")]
[group('proofs')]
conformance: lean
    cargo nextest run -p conformance --lib --test lean_conformance
    cargo nextest run -p db --test block head_cache_conformance::

[doc("Model-to-code binding, TLA axis against the release binary.")]
[group('proofs')]
conformance-behavioral: build-fast
    DEFRA_CONFORMANCE_BINARY="{{ root }}/target/release-fast/defradb" \
        cargo nextest run -p conformance --test tla_conformance

# ---------------------------------------------------------------------------
# Quality gates
# ---------------------------------------------------------------------------

# Rewrite formatting in place.
[group('check')]
fmt:
    cargo fmt --all

# Fail on any formatting diff, as CI's Lint job does.
[group('check')]
fmt-check:
    cargo fmt --all -- --check

# Code-shape jobs use the same runner locally and in CI.
[doc("Code-shape checks; mode is native, wasm or tools, matching CI.")]
[group('check')]
lint-code-shape mode='native':
    .github/scripts/code-shape.sh {{ mode }}

# Clippy and feature checks.
[group('check')]
lint: lint-all-targets
    cargo clippy -p integration-test --features generator --bin gen_scenarios --tests -- -D warnings
    CLIPPY_CONF_DIR=.github/clippy/data-path cargo clippy --lib --no-deps --features db/p2p -p storage -p datastore -p blockstore -p crdt -p defra-core -p query -p db -p acp -p zanzibar -p lens -p kms -p events -- -A clippy::all -D clippy::disallowed_methods
    CLIPPY_CONF_DIR=.github/clippy/edge cargo clippy --lib --no-deps --workspace --exclude edge -- -A clippy::all -D clippy::disallowed_methods
    cargo clippy -p cli --no-default-features --features release-full --all-targets -- -D warnings
    cargo clippy -p cli --no-default-features --all-targets -- -D warnings
    cargo clippy -p telemetry --features otlp --all-targets -- -D warnings
    cargo clippy -p cli --features otel --all-targets -- -D warnings
    cargo clippy -p defra-node --features otel --all-targets -- -D warnings
    cargo clippy -p defra-node --features p2p --all-targets -- -D warnings
    cargo clippy -p vera-embedded --features node --all-targets -- -D warnings
    cargo clippy -p defra-node --features embedded-vera --all-targets -- -D warnings
    cargo clippy -p defra-node --features embedded-vera,p2p --all-targets -- -D warnings
    cargo clippy -p cli --features embedded-vera --all-targets -- -D warnings
    cargo clippy -p cli --features model-trace --all-targets -- -D warnings
    cargo clippy -p defra-node --no-default-features --features native --all-targets -- -D warnings
    cargo clippy -p defra-node --no-default-features --features native,p2p --all-targets -- -D warnings
    cargo clippy -p defra-pinc --lib -- -D warnings
    cargo clippy -p ffi --no-default-features --features native,p2p --all-targets -- -D warnings
    cargo clippy -p ffi --no-default-features --features native --all-targets -- -D warnings
    cargo test -p ffi --no-default-features --features native --lib
    cargo check -p p2p --no-default-features
    cargo check -p db --no-default-features --features native
    just check-node-graph

# Feature-graph contracts for defra-node (#1398–#1400). Not a size check.
[group('check')]
check-node-graph:
    bash .github/scripts/assert-defra-node-graph.sh

# Lean combo check. Examples: native or native,p2p.
[group('check')]
check-node-lean *features:
    cargo check -p defra-node --no-default-features --features {{ features }}

[doc("Workspace Clippy, including test and bench targets.")]
[group('check')]
lint-all-targets:
    cargo clippy --all --all-targets -- -D warnings

# Browser-client lint on the real wasm target, as CI's WASM job does.
[group('check')]
lint-wasm:
    cargo clippy -p defra-wasm --target wasm32-unknown-unknown --all-targets -- -D warnings
    cargo clippy -p defra-wasm --target wasm32-unknown-unknown --no-default-features --all-targets -- -D warnings

# Docs must build without warnings; a broken intra-doc link fails CI.
# rustdoc's own landing page is nightly-only, so the recipe writes
# target/doc/index.html with rustdoc's generated stylesheet and layout.
[doc("Build docs with warnings denied (broken links fail CI), plus an index.")]
[group('check')]
doc:
    #!/usr/bin/env bash
    set -euo pipefail
    RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --keep-going
    dir="${CARGO_TARGET_DIR:-{{ root }}/target}/doc"
    stylesheet() {
        sed -nE "s|.*href=\"\.\./static\.files/($1-[[:alnum:]_-]+\.css)\".*|\1|p" "$dir/defra_core/index.html"
    }
    normalize=$(stylesheet normalize)
    rustdoc=$(stylesheet rustdoc)
    noscript=$(stylesheet noscript)
    for stylesheet in "$normalize" "$rustdoc" "$noscript"; do
        if [ -z "$stylesheet" ] || [ ! -f "$dir/static.files/$stylesheet" ]; then
            echo "error: required rustdoc stylesheets not found under $dir/static.files" >&2
            exit 1
        fi
    done
    {
        echo '<!DOCTYPE html>'
        echo '<html lang="en"><head><meta charset="utf-8">'
        echo '<meta name="viewport" content="width=device-width, initial-scale=1.0">'
        echo '<meta name="generator" content="rustdoc">'
        echo '<title>DefraDB crates - Rust</title>'
        echo "<link rel=\"stylesheet\" href=\"static.files/$normalize\">"
        echo "<link rel=\"stylesheet\" href=\"static.files/$rustdoc\">"
        echo "<link rel=\"stylesheet\" href=\"static.files/$noscript\">"
        echo '</head><body class="rustdoc mod crate">'
        echo '<a class="skip-main-content" href="#main-content">Skip to main content</a>'
        echo '<rustdoc-topbar><h2><a href="#">DefraDB crates</a></h2></rustdoc-topbar>'
        echo '<nav class="sidebar"><div class="sidebar-crate"><h2><a href="#">DefraDB</a>'
        echo '<span class="version">workspace</span></h2></div>'
        echo '<div class="sidebar-elems"><ul class="block"><li><a href="index.html">Crates</a></li></ul></div></nav>'
        echo '<div class="sidebar-resizer" title="Drag to resize sidebar"></div>'
        echo '<main><div class="width-limiter"><section id="main-content" class="content" tabindex="-1">'
        echo '<div class="main-heading"><h1>DefraDB crates</h1></div>'
        echo '<p>API documentation for the DefraDB Rust workspace.</p>'
        echo '<h2 class="section-header">Workspace crates</h2><ul class="all-items">'
        cargo metadata --no-deps --format-version 1 \
            | jq -r '.packages[].targets[] | select(.kind | any(. != "test" and . != "bench" and . != "example" and . != "custom-build")) | .name | gsub("-"; "_")' \
            | sort -u \
            | while read -r name; do
                if [ -f "$dir/$name/index.html" ]; then
                    echo "<li><a href=\"$name/index.html\">$name</a></li>"
                fi
            done
        echo '</ul></section></div></main></body></html>'
    } > "$dir/index.html"
    echo "docs: $dir/index.html"

# What to make green before asking for a review.
[group('check')]
gate: fmt-check lint doc test
    @echo "gate: green"

# Reproduce the CI pipeline locally, in CI's order.
[group('check')]
ci: fmt-check lint lint-wasm test test-features build-wasm integration proofs conformance-behavioral
    @echo "ci: green"

# ---------------------------------------------------------------------------
# Run
# ---------------------------------------------------------------------------

# Start a node. `just start`, or `just start --store redb --port 9181`.
[group('run')]
start *args:
    cargo run -p cli -- start {{ args }}

# Start against a chosen backend: regolith (default), redb, fjall, rocksdb, memory.
[group('run')]
start-backend backend *args:
    cargo run -p cli -- start --store {{ backend }} {{ args }}

# Any CLI subcommand: `just cli client query '{ User { name } }'`.
[group('run')]
cli *args:
    cargo run -p cli -- {{ args }}

# Standalone WASM Lens transform runner, JSON on stdin to stdout.
[group('run')]
lens-host *args:
    cargo run -p lens-host -- {{ args }}

# OTLP exporter smoke test against a Compose-run collector. Needs docker.
[group('run')]
otel-smoke:
    tools/otel-smoke/run.sh

# Drizzle ORM harness for the Postgres wire protocol. Needs node and npm.
[group('run')]
pg-compat:
    cd tools/pg-compat-harness && npm install && npm test

# Local HuggingFace embedding server for the embedding benchmarks. Needs python3
# with torch, transformers, fastapi and uvicorn.
[doc("Local HuggingFace embedding server for the embedding benchmarks.")]
[group('run')]
embedding-server *args:
    python3 tools/hf_embedding_server.py {{ args }}

# ---------------------------------------------------------------------------
# Housekeeping
# ---------------------------------------------------------------------------

# Criterion benchmarks.
[group('misc')]
bench *args:
    cargo bench --workspace {{ args }}

# ---------------------------------------------------------------------------
# Performance site
# ---------------------------------------------------------------------------
#
# The published dashboard reads run documents, not a rendered page: one run
# answers "is this fast", the series answers "when did this change". These
# recipes produce the same documents CI does, so a number can be reproduced
# locally before it is argued about.

# Measure this machine and build the dashboard over it in ./perf-site.
# Point a browser at perf-site/index.html when it finishes.
[doc("Run the bench suite and build the performance dashboard locally.")]
[group('test')]
perf *families:
    #!/usr/bin/env bash
    set -euo pipefail
    families="{{ families }}"
    if [ -z "$families" ]; then
        families="$(ls benches/benches/*.rs | xargs -n1 basename | sed 's/\.rs$//' | grep -v '^common$')"
    fi
    out="$PWD/perf-out.jsonl"
    crit="$PWD/perf-criterion"
    rm -rf "$out" "$crit"
    python3 tools/perf-site/loadguard.py --out perf-loadguard.json >/dev/null
    for f in $families; do
        echo "==> $f"
        # Criterion records only the group name, so each target's output is
        # filed under the target before the next one overwrites it. That is
        # what gives every bench its own section on the page.
        rm -rf target/criterion
        DEFRA_BENCH_OUT="$out" cargo bench -p benches --bench "$f" || {
            echo "perf: $f failed; its family will be absent" >&2
        }
        if [ -d target/criterion ]; then
            mkdir -p "$crit/$f"
            cp -R target/criterion/. "$crit/$f/"
        fi
    done
    touch "$out"
    commit="$(git rev-parse HEAD)"
    rm -f "perf-platform.json"
    DEFRA_BENCH_OUT="$out" cargo run -p defra-perf --bin collect -- \
        --criterion-root "$crit" \
        --out perf-platform.json --commit "$commit" \
        --label "$(git rev-parse --abbrev-ref HEAD)" \
        --target "$(rustc -vV | awk '/^host:/{print $2}')" \
        --loadguard perf-loadguard.json
    mkdir -p perf-site
    cp tools/perf-site/index.html perf-site/index.html
    python3 tools/perf-site/publish.py --site perf-site perf-platform.json
    just perf-check
    echo
    echo "dashboard: file://$PWD/perf-site/index.html"

# A bench target nobody runs measures nothing. This is the only thing standing
# between adding a benchmark and it silently never appearing on the dashboard.
[doc("Fail if a registered bench target is missing from the performance workflow.")]
[group('check')]
perf-matrix:
    #!/usr/bin/env python3
    import pathlib, re, sys
    try:
        import yaml
    except ImportError:
        sys.exit("perf-matrix: pyyaml is needed to read the workflow")
    targets = set(re.findall(r'\[\[bench\]\]\nname = "([^"]+)"',
                             pathlib.Path("benches/Cargo.toml").read_text()))
    full = yaml.safe_load(open(".github/workflows/perf.yml"))
    linux = {row["family"] for row in full["jobs"]["bench"]["strategy"]["matrix"]["include"]
             if row["target"] == "x86_64-unknown-linux-gnu"}
    # The pull-request path is its own workflow: a skipped matrix job renders
    # its matrix unexpanded, so the forty-job sweep is kept off a PR entirely.
    pr = yaml.safe_load(open(".github/workflows/perf-pr.yml"))
    quick = set(pr["jobs"]["quick"]["env"]["QUICK_FAMILIES"].split())
    problems = []
    for name in sorted(targets - linux):
        problems.append(f"  {name} is a bench target but the workflow never runs it")
    for name in sorted(linux - targets):
        problems.append(f"  {name} is in the workflow matrix but is not a bench target")
    for name in sorted(quick - targets):
        problems.append(f"  {name} is in QUICK_FAMILIES but is not a bench target")
    if problems:
        print("performance matrix is out of step with the bench targets:", file=sys.stderr)
        print("\n".join(problems), file=sys.stderr)
        sys.exit(1)
    print(f"performance matrix: {len(targets)} bench target(s), all measured; "
          f"{len(quick)} of them on every pull request")

# Refuse a dashboard that would drop a family it collected. A blank section is
# not an error to a browser, so nothing else catches this.
[doc("Check the dashboard renders every family the run documents carry.")]
[group('check')]
perf-check dir="perf-site":
    node tools/perf-site/render_check.mjs {{ dir }}

# What changed against the newest run already on file.
[doc("Compare two run documents with the noise rules CI uses.")]
[group('test')]
perf-compare baseline current threshold="5":
    python3 tools/perf-site/compare.py --baseline {{ baseline }} \
        --current {{ current }} --threshold {{ threshold }}

# Serve the dashboard. It fetches its run documents, which a file:// page
# cannot do in every browser.
#
# Loopback only. The default binds every interface, which would put a page
# naming this machine's CPU, core count and memory on the local network while
# printing a 127.0.0.1 URL.
[doc("Serve the local performance dashboard on :8099.")]
[group('misc')]
perf-serve dir="perf-site" port="8099":
    @echo "http://127.0.0.1:{{ port }}/"
    python3 -m http.server {{ port }} --bind 127.0.0.1 --directory {{ dir }}

# Remove build output. Leaves .tooling/ alone.
[group('misc')]
clean:
    cargo clean

# Cargo never collects stale artifacts, so a long-lived worktree accumulates
# every generation of every rebuild — 44 coexisting copies of one rlib in one
# measured case. This drops the ones nothing has touched lately, keeping the
# working set warm. `just sweep 14` to keep two weeks. Installs the subcommand
# on first use, and only ever touches this worktree's target dir.
[doc("Delete target artifacts untouched for N days (default 7).")]
[group('misc')]
sweep days="7":
    #!/usr/bin/env bash
    set -euo pipefail
    command -v cargo-sweep >/dev/null 2>&1 || cargo install cargo-sweep --locked
    cargo sweep --time {{ days }}

# Remove everything setup installed. Rerun `just setup` afterwards.
[group('misc')]
clean-tooling:
    # The jar's staging files too: a killed fetch can leave one behind.
    rm -rf "{{ tooling }}" "{{ root }}/proofs/tla/tools/tla2tools.jar"*

# Dependency and licence audit. Installs the subcommands on first use.
[group('misc')]
audit:
    #!/usr/bin/env bash
    set -euo pipefail
    command -v cargo-deny >/dev/null 2>&1 || cargo install cargo-deny --locked
    cargo deny check

# Report unused dependencies (#1329).
[group('misc')]
machete:
    #!/usr/bin/env bash
    set -euo pipefail
    command -v cargo-machete >/dev/null 2>&1 || cargo install cargo-machete --locked
    cargo machete

# The Go compatibility baseline, read from its single source of truth.
[group('misc')]
go-baseline:
    @grep -E 'GO_COMPAT_(BRANCH|COMMIT|TAG)' crates/foundation/defra-version/src/lib.rs
