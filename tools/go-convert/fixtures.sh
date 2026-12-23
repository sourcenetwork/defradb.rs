#!/usr/bin/env bash
# Builds the Go fixtures the converter's tests read: a Go DefraDB node at the
# pinned baseline, filled through its CLI, stopped cleanly, and archived with
# its keys.
#
#   tools/go-convert/fixtures.sh [<out-dir>] [name...]
#
# <out-dir> is tools/go-convert/fixtures when not given, where the committed
# fixtures live; regenerate them there and commit the result.
#
# Each fixture is a directory under <out-dir> holding:
#   node.tar.zst   the stopped node root: data/, keys/, local_*_acp/
#   expected.json  what the Go node reported about its collections, so the
#                  oracle compares the Rust node against the Go node, never
#                  against the converter
#   documents.json what the Go node answered about its documents and their
#                  commits: each query the oracle asks the restored node, with
#                  the Go node's answer to it
#   secret         the keyring password the node was written with
#   store.car      the converter's output for that node, which the Rust tests
#                  verify and import; the Go tests convert the archived node
#                  again and require these bytes, so a stale file fails there
#                  first
#   refusal.txt    for a fixture the converter must refuse, or refuses unless
#                  asked to lock, the refusal it gives
#   node-identity  for a fixture whose node identity a test starts the Rust
#                  node with, its DID as the Go node reported it
#
# The node binary is `DEFRA_GO_BINARY`, else the pinned release in the harness
# cache, else a build of GO_COMPAT_COMMIT, found the way `just setup-go-defradb`
# lays it out.
#
# Fixtures:
#   encrypted  the Go default: a store encrypted at rest through its keyring,
#              with several collections, an ordered and a unique index, a
#              branchable collection and an encrypted index, and documents:
#              one updated twice, one deleted, one whose fields are encrypted.
#   plain      the same collections with at-rest encryption off.
#   chunked    the same, from a node whose block store chunks values, so every
#              block is reassembled from a chunk sequence. `defradb start`
#              cannot set a chunk size, so this one runs cmd/go-fixture-node.
#   migrated   a collection with a lens migration, and a vector index: the two
#              things a store's blocks alone do not carry.
#   relations  a circular pair, each collection holding a primary relation to
#              the other, so they form one collection set, and a self-reference
#              inside a set member: the fields no definition block carries
#              (#4214, #4321).
#   policied   a collection under a document access policy: documents its
#              owner holds, one shared with a reader, one with every actor, one
#              shared with no one, and one added with no identity; a
#              `@branchable` collection under the same policy, which Go
#              registers by its collection ID; with the policy's text
#              (policy.yaml) and what each identity saw.
#   unique     three documents sharing the value of a unique index Go added over
#              them, which the restored node could not build, so the converter
#              must refuse it naming the first two once; archived with the
#              refusal, and no store.car.
#   broken     document access control the Rust node cannot carry, beside what
#              it can: a policy the Rust node refuses, with a collection and a
#              `@branchable` one under it; a grant to an actor whose DID it
#              refuses; and a document archived after the node stopped
#              (cmd/go-fixture-archive, as the Go CLI cannot archive one).
#              The node's identity is the Rust harness's node identity 9, put
#              in its keyring before it first starts. Archived with the
#              refusal the converter gives by default, and with store.car
#              converted with --lock-broken-access.

set -euo pipefail

tool_dir="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$tool_dir/../.." && pwd)"
if [[ $# -gt 0 && "${1:0:1}" != "-" && ! "$1" =~ ^(encrypted|plain|chunked|migrated|relations|policied|unique|broken)$ ]]; then
    out="$1"
    shift
else
    out="$tool_dir/fixtures"
fi

lib="$repo/crates/foundation/defra-version/src/lib.rs"
pin_of() { sed -n "s/^pub const $1: &str = \"\(.*\)\";$/\1/p" "$lib"; }
tag="$(pin_of GO_COMPAT_TAG)"
commit="$(pin_of GO_COMPAT_COMMIT)"
pin="${tag:-$commit}"

go_bin="${DEFRA_GO_BINARY:-}"
if [[ -z "$go_bin" ]]; then
    cached="$HOME/.cache/defra-harness/$pin/defradb"
    if [[ -x "$cached" ]]; then go_bin="$cached"; fi
fi
if [[ -z "$go_bin" ]]; then
    echo "error: no Go defradb at the pin; run 'just setup-go-defradb' or set DEFRA_GO_BINARY" >&2
    exit 1
fi
echo "go defradb: $go_bin"

# The converter itself, and the node binary for the chunked fixture, which
# `defradb start` cannot set a chunk size on. Both are built once.
scratch="$(mktemp -d)"

# The node start_node launched and has not stopped: on any exit, a failing CLI
# command included, it is terminated and waited for before the directories it
# holds are removed, so a retry never deletes a live node's work directory.
active_pid=""

stop_active() {
    [[ -n "$active_pid" ]] || return 0
    kill -TERM "$active_pid" 2>/dev/null || true
    for _ in $(seq 1 600); do
        kill -0 "$active_pid" 2>/dev/null || break
        sleep 0.1
    done
    wait "$active_pid" 2>/dev/null || true
    active_pid=""
}

trap 'stop_active; rm -rf "$scratch"' EXIT
converter="$scratch/defradb-convert"
( cd "$tool_dir" && go build -o "$converter" ./cmd/defradb-convert )
chunk_node="$scratch/go-fixture-node"
if [[ $# -eq 0 || " $* " == *" chunked "* ]]; then
    ( cd "$tool_dir" && go build -o "$chunk_node" ./cmd/go-fixture-node )
fi
archive_tool="$scratch/go-fixture-archive"
if [[ $# -eq 0 || " $* " == *" broken "* ]]; then
    ( cd "$tool_dir" && go build -o "$archive_tool" ./cmd/go-fixture-archive )
fi

# The wasm the migrated fixture's lens runs: one of the repo's own lens
# modules, built for wasm32 by `just build-lenses`. The Go lens store reads it
# once, when the migration is set, so it need not exist on the Rust side.
# A dev module without debug info: the release build of the lens SDK's wasm
# returns records past the end of its memory, and the debug one with info is
# ten times this size, which the fixture would carry. Its own target directory:
# CI's testo job builds the modules with debug info into the default one, and a
# fixture made from that module would not match the committed one.
lens_target="${CONVERT_LENS_TARGET:-$repo/tools/lenses/target/convert}"
lens_wasm="$lens_target/wasm32-unknown-unknown/debug/rust_wasm32_set_default.wasm"
if [[ $# -eq 0 || " $* " == *" migrated "* ]]; then
    if [[ ! -f "$lens_wasm" ]]; then
        CARGO_PROFILE_DEV_DEBUG=0 cargo build \
            --manifest-path "$repo/tools/lenses/Cargo.toml" \
            --target wasm32-unknown-unknown --target-dir "$lens_target" >&2
    fi
    [[ -f "$lens_wasm" ]] || {
        echo "error: the migrated fixture's lens module did not build" >&2
        exit 1
    }
fi

secret="converter-fixture-secret"
export DEFRA_KEYRING_SECRET="$secret"
export DEFRA_LOG_LEVEL=error

port="${CONVERT_FIXTURE_PORT:-19181}"
p2p_port="${CONVERT_FIXTURE_P2P_PORT:-19171}"
# Seeds 1, 2 and 3 of the Rust harness's client identities
# (tools/integration-test/src/scenario/identity.rs): 24 bytes of 0x11, then the
# seed as a big-endian u64. The Rust tests ask as the same seeds, so a restored
# node is asked as the identities the Go node answered.
seed_key() { printf '111111111111111111111111111111111111111111111111%016x' "$1"; }
owner_key="$(seed_key 1)"
# Seed 2's DID, which `acp document relationship add` names it by. A wrong one
# grants a stranger, and the Rust test asking as seed 2 sees nothing.
reader_did="did:key:z7r8otaVCDgbS1VsaZyH4NP5sEDQ62zBFmAEsUrCqPktPQrEytwQu8ytVjAXd1LbHxi5xDXewYavXLf9K9wXSm8UR4gXd"
# Seed 1's DID, which archives the broken fixture's document as its owner.
owner_did="did:key:z7r8oqurYxzMnd2LPYpCXbxyznXdEdV6tC8ckJVERnWjd9MiPLUF7G9kz8ka4NNjaW2e6eEPB3qQF3dLTk2PPpMfdFMHT"
# The Rust harness's node identity 9 (`node_private_key` in
# tools/integration-test/src/scenario/identity.rs, past the keys Go's harness
# makes for its first nodes): 24 bytes of 0x22, then 9 as a big-endian u64. The
# broken fixture's node has it as its own identity, so a Rust test starts its
# node as node identity 9 and the locked documents are that node's.
node_key="$(printf '222222222222222222222222222222222222222222222222%016x' 9)"

policy='description: A Policy
name: test
resources:
- name: article
  permissions:
  - expr: reader
    name: read
  - expr: writer
    name: update
  - name: delete
  relations:
  - name: reader
    types:
    - actor
  - name: writer
    types:
    - actor'

# A policy Go accepts and the Rust node refuses to add: Go reads the null
# description as none, the Rust node refuses a null where it reads a string.
# It declares the permissions Go requires of a collection's resource.
refused_policy='name: refused
description: null
resources:
- name: note
  permissions:
  - name: read
  - name: update
  - name: delete'

# node_owns_port <pid>: whether the process listening on the fixture port is
# that pid. A node another process already runs there would answer the readiness
# probe, and the fixture's writes would land in its store.
node_owns_port() {
    local pid="$1" listener _
    if ! command -v lsof >/dev/null 2>&1; then
        echo "error: lsof is required to confirm which process listens on 127.0.0.1:$port" >&2
        return 1
    fi
    for _ in $(seq 1 20); do
        listener="$(lsof -nP -iTCP:"$port" -sTCP:LISTEN -t 2>/dev/null | head -1)"
        [[ "$listener" == "$pid" ]] && return 0
        [[ -n "$listener" ]] && return 1
        sleep 0.1
    done
    return 1
}

start_node() {
    local root="$1"; shift
    # The port must be free before the launch: anything already listening
    # answers the readiness probe, and the fixture's writes land in its store.
    if ! command -v lsof >/dev/null 2>&1; then
        echo "error: lsof is required to confirm that 127.0.0.1:$port is free before launch" >&2
        return 1
    fi
    if lsof -nP -iTCP:"$port" -sTCP:LISTEN -t >/dev/null 2>&1; then
        echo "error: 127.0.0.1:$port is already in use: stop what listens there, or set" \
            "CONVERT_FIXTURE_PORT and CONVERT_FIXTURE_P2P_PORT" >&2
        return 1
    fi
    if [[ "${1:-}" == "--chunked" ]]; then
        "$chunk_node" --rootdir "$root" --address "127.0.0.1:$port" \
            --p2paddr "/ip4/127.0.0.1/tcp/$p2p_port" --chunk-size 64 \
            > "$root/start.log" 2>&1 &
    else
        "$go_bin" start --rootdir "$root" --url "127.0.0.1:$port" \
            --p2paddr "/ip4/127.0.0.1/tcp/$p2p_port" --no-telemetry --log-level error \
            "$@" > "$root/start.log" 2>&1 &
    fi
    # Track the child before any file I/O: if writing start.pid fails under
    # set -e, the EXIT trap must still stop the node just launched.
    active_pid=$!
    echo "$active_pid" > "$root/start.pid"
    for _ in $(seq 1 600); do
        if curl -fsS --max-time 1 "http://127.0.0.1:$port/api/v0/collections" >/dev/null 2>&1; then
            # The answer must come from the child this script launched: one
            # that failed to bind leaves another node's answer on the port.
            if ! node_owns_port "$active_pid"; then
                echo "error: the node at $root did not take 127.0.0.1:$port:" \
                    "another process answers there" >&2
                cat "$root/start.log" >&2
                return 1
            fi
            return 0
        fi
        if ! kill -0 "$active_pid" 2>/dev/null; then
            cat "$root/start.log" >&2
            return 1
        fi
        sleep 0.1
    done
    echo "error: the node at $root did not come up" >&2
    cat "$root/start.log" >&2
    return 1
}

stop_node() {
    local root="$1" pid
    pid="$(cat "$root/start.pid")"
    kill -TERM "$pid"
    for _ in $(seq 1 600); do
        if ! kill -0 "$pid" 2>/dev/null; then
            wait "$pid" 2>/dev/null || true
            active_pid=""
            return 0
        fi
        sleep 0.1
    done
    echo "error: the node at $root did not stop" >&2
    return 1
}

cli() { "$go_bin" client "$@" --url "127.0.0.1:$port"; }

# graphql <request> <jq path>: the value at the path in the node's answer to the
# request. An answer with errors, or none at the path, stops the script: a fill
# that asked for a field the node does not know would otherwise carry on with
# a fixture that lacks what it was made to hold.
graphql() {
    local answer value
    answer="$(cli query "$1")"
    if ! jq -e '.errors == null and .data != null' <<<"$answer" >/dev/null; then
        echo "error: the node refused a fixture request: $1: $answer" >&2
        return 1
    fi
    value="$(jq -r "$2" <<<"$answer")"
    if [[ -z "$value" || "$value" == "null" ]]; then
        echo "error: the node's answer to a fixture request has nothing at $2: $answer" >&2
        return 1
    fi
    printf '%s\n' "$value"
}

fill() {
    local root="$1"
    cli collection add 'type User { name: String age: Int }' >/dev/null
    cli collection add 'type Book @branchable { title: String }' >/dev/null
    cli collection add 'type Item { sku: String @index(unique: true) qty: Int @index }' >/dev/null
    cli collection add 'type Secret { value: String @encryptedIndex }' >/dev/null

    cli document add --collection-name User '{"name":"Ada","age":36}' >/dev/null
    cli document add --collection-name User '{"name":"Grace","age":45}' >/dev/null
    # A history several commits deep: two updates over a create.
    cli query 'mutation { update_User(filter: {name: {_eq: "Ada"}}, input: {age: 37}) { _docID } }' >/dev/null
    cli query 'mutation { update_User(filter: {name: {_eq: "Ada"}}, input: {age: 38}) { _docID } }' >/dev/null
    # A deleted document, carried with its delete commit.
    local gone
    gone="$(cli query 'mutation { add_User(input: {name: "Gone", age: 1}) { _docID } }' |
        jq -r '.data.add_User[0]._docID')"
    cli query "mutation { delete_User(docID: \"$gone\") { _docID } }" >/dev/null
    # A document whose fields Go encrypted, with an update that reuses its key.
    cli document add --collection-name User --encrypt '{"name":"Hopper","age":85}' >/dev/null
    cli query 'mutation { update_User(filter: {name: {_eq: "Hopper"}}, input: {age: 86}) { _docID } }' >/dev/null
    cli query 'mutation { add_Book(input: {title: "Dune"}) { _docID } }' >/dev/null
    cli query 'mutation { add_Item(input: {sku: "A-1", qty: 3}) { _docID } }' >/dev/null
    cli query 'mutation { add_Item(input: {sku: "B-2", qty: 5}) { _docID } }' >/dev/null
    cli document add --collection-name Secret '{"value":"hidden"}' >/dev/null
    # A branchable collection's own history: an update over its create, so its
    # `coll` head names a commit over a commit.
    cli query 'mutation { update_Book(filter: {title: {_eq: "Dune"}}, input: {title: "Dune Messiah"}) { _docID } }' >/dev/null

    cli collection describe > "$root/collections.json"
}

# The Go node's own answer, projected to the shape a Rust node reports: the
# name, versions, set, flags, policy, indexes, encrypted indexes and every
# field, including the relation fields no definition block carries and the
# order the version keeps them in, so a restore that loses a relation's
# metadata fails here. Go spells a field's kind and CRDT as names and Rust as
# their numeric codes, so both are folded to Rust's spelling; an index's local
# `ID`, which each node numbers itself, is left out. An ordered index's
# `KindDescription` keeps Go's `Fields` in the store and Rust's does not, so it
# is narrowed to the `Unique` both agree on.
expected() {
    local root="$1" out="$2"
    jq -S '
        def rust_kind:
            if type == "string" then
                ({"ID": 1, "Boolean": 2, "Boolean!": 15, "Int": 4, "Int!": 23,
                  "Float": 6, "Float64": 6, "Float64!": 24,
                  "Float32": 8, "Float32!": 25,
                  "String": 11, "String!": 26,
                  "DateTime": 10, "DateTime!": 27,
                  "Blob": 13, "Blob!": 28,
                  "JSON": 14, "JSON!": 29,
                  "[Boolean]": 18, "[Boolean!]": 3,
                  "[Int]": 19, "[Int!]": 5,
                  "[Float]": 20, "[Float64]": 20, "[Float64!]": 7,
                  "[Float32]": 22, "[Float32!]": 9,
                  "[String]": 21, "[String!]": 12,
                  "[DateTime]": 31, "[DateTime!]": 30}[.] //
                    error("unknown scalar field kind \(.)"))
            elif (.CollectionID // "") != "" then
                {Array, CollectionID}
            else
                {RelativeID: (.RelativeID // ""), Array}
            end;
        def rust_typ:
            {"none": 0, "lww": 1, "object": 2, "composite": 3,
             "pncounter": 4, "pcounter": 5, "text": 6, "json": 7}[.] //
                error("unknown CRDT type \(.)");
        def rust_field:
            {FieldID: (.FieldID // ""),
             Name,
             Kind: (.Kind | rust_kind),
             Typ: (.Typ | rust_typ),
             RelationName, IsPrimary, DefaultValue, Size};
        [.[] | {
            Name,
            VersionID,
            CollectionID,
            IsActive,
            IsBranchable,
            IsMaterialized,
            Policy,
            PreviousVersion,
            EncryptedIndexes,
            CollectionSet,
            Fields: [.Fields[] | rust_field],
            Indexes: ((.Indexes // []) | map(
                {
                    Name,
                    Kind,
                    Unique,
                    Fields: [.Fields[] | {Name, Descending}],
                    # A vector config has no Fields here: the index Fields above
                    # is where both nodes name the fields it searches.
                    KindDescription: (if .Kind == 0 then {Unique}
                        else (.KindDescription | del(.Fields)) end)
                }))
        } | with_entries(select(.value != null and .value != []))] | sort_by(.Name)' \
        "$root/collections.json" > "$out"
}

# A collection under a document access policy, beside one under none: the
# owner (seed 1) adds the policy and four documents, shares one with the reader
# (seed 2) and one with every actor, and keeps one to itself; the fourth is
# added with no identity, so no one registered it. The owner then adds a
# `@branchable` collection under the same policy and a document in it. The
# stranger (seed 3) is granted nothing. The snapshot asks as each of them and
# as no one.
fill_policied() {
    local root="$1"
    cli collection add 'type User { name: String }' >/dev/null
    cli document add --collection-name User '{"name":"Ada"}' >/dev/null
    local policy_id
    policy_id="$(cli acp document policy add -i "$owner_key" "$policy" | jq -r '.PolicyID')"
    printf '%s\n' "$policy" > "$root/policy.yaml"
    cli collection add "type Article @policy(id: \"$policy_id\", resource: \"article\") { title: String }" >/dev/null
    local governed shared
    governed="$(cli query -i "$owner_key" 'mutation { add_Article(input: {title: "Governed"}) { _docID } }' |
        jq -r '.data.add_Article[0]._docID')"
    shared="$(cli query -i "$owner_key" 'mutation { add_Article(input: {title: "Shared"}) { _docID } }' |
        jq -r '.data.add_Article[0]._docID')"
    cli document add -i "$owner_key" --collection-name Article '{"title":"Private"}' >/dev/null
    cli document add --collection-name Article '{"title":"Public"}' >/dev/null
    # A history over the create, written by the owner.
    cli query -i "$owner_key" \
        'mutation { update_Article(filter: {title: {_eq: "Private"}}, input: {title: "Private, edited"}) { _docID } }' \
        >/dev/null
    cli acp document relationship add -i "$owner_key" -c Article --docID "$governed" \
        -r reader -a "$reader_did" >/dev/null
    cli acp document relationship add -i "$owner_key" -c Article --docID "$shared" \
        -r reader -a '*' >/dev/null
    # A branchable collection under the same policy, added by the owner: Go
    # registers the collection itself, by its collection ID, as the owner's.
    cli collection add -i "$owner_key" \
        "type Journal @branchable @policy(id: \"$policy_id\", resource: \"article\") { entry: String }" \
        >/dev/null
    cli document add -i "$owner_key" --collection-name Journal '{"entry":"Kept"}' >/dev/null
    asked_as=(1 2 3)
    cli collection describe > "$root/collections.json"
}

# Document access control the Rust node cannot carry, beside what it can. The
# owner (seed 1) adds the fixture policy with `Article` under it, and a policy
# the Rust node refuses with `Note` under it. Of the Articles the owner adds,
# `Kept` is shared with the reader (seed 2) and `Shared` with every actor, both
# carried as they are; `Strange` is shared with an actor whose DID the Rust node
# refuses (Go takes any `did:<method>:<id>`), `Mixed` with every actor and that
# actor, and `Archived` with the reader before after_fill_broken archives it
# once the node has stopped. `Public` is added with no identity. Both Notes, the
# owner's and one added with no identity, are under the refused policy, and so
# is `Diary`, a `@branchable` collection the owner adds, with one document of
# the owner's. The snapshot asks as the owner, the reader, a stranger (seed 3)
# and no one, before the archive.
fill_broken() {
    local root="$1"
    local policy_id refused_id kept shared strange mixed archived
    policy_id="$(cli acp document policy add -i "$owner_key" "$policy" | jq -r '.PolicyID')"
    printf '%s\n' "$policy" > "$root/policy.yaml"
    refused_id="$(cli acp document policy add -i "$owner_key" "$refused_policy" | jq -r '.PolicyID')"
    cli collection add "type Article @policy(id: \"$policy_id\", resource: \"article\") { title: String }" >/dev/null
    cli collection add "type Note @policy(id: \"$refused_id\", resource: \"note\") { text: String }" >/dev/null
    owned() {
        cli query -i "$owner_key" "mutation { add_Article(input: {title: \"$1\"}) { _docID } }" |
            jq -er '.data.add_Article[0]._docID'
    }
    grant() {
        cli acp document relationship add -i "$owner_key" -c Article --docID "$1" -r reader -a "$2" >/dev/null
    }
    kept="$(owned Kept)"
    shared="$(owned Shared)"
    strange="$(owned Strange)"
    mixed="$(owned Mixed)"
    archived="$(owned Archived)"
    graphql 'mutation { add_Article(input: {title: "Public"}) { _docID } }' '.data.add_Article[0]._docID' >/dev/null
    grant "$kept" "$reader_did"
    grant "$shared" '*'
    grant "$strange" did:example:stranger
    grant "$mixed" '*'
    grant "$mixed" did:example:stranger
    grant "$archived" "$reader_did"
    cli query -i "$owner_key" 'mutation { add_Note(input: {text: "Owned"}) { _docID } }' |
        jq -er '.data.add_Note[0]._docID' >/dev/null
    cli document add --collection-name Note '{"text":"Unowned"}' >/dev/null
    cli collection add "type Diary @branchable @policy(id: \"$refused_id\", resource: \"note\") { entry: String }" >/dev/null
    cli query -i "$owner_key" 'mutation { add_Diary(input: {entry: "Mine"}) { _docID } }' |
        jq -er '.data.add_Diary[0]._docID' >/dev/null
    printf '%s %s\n' "$policy_id" "$archived" > "$root/archive"
    cli node-identity | jq -er '.DID' > "$root/node-identity"
    asked_as=(1 2 3)
    convert_flags=(--lock-broken-access)
    cli collection describe > "$root/collections.json"
}

# The broken node's identity, put in its keyring before it first starts, as
# Go's `keyring add` writes a key: bare, which Go's start reads as secp256k1
# and keeps typed from then on.
before_fill_broken() {
    local root="$1"
    "$go_bin" keyring add --rootdir "$root" node-identity-key "$node_key" >/dev/null
}

# The stopped broken node's `Archived` document, archived by its owner.
after_fill_broken() {
    local root="$1" policy_id doc
    read -r policy_id doc < "$root/archive"
    rm "$root/archive"
    "$archive_tool" --rootdir "$root" --policy "$policy_id" --resource article \
        --object "$doc" --owner "$owner_did"
}

# A collection patched to a second version with a lens migration set from the
# first, and a vector index: the two things a store's blocks alone do not
# carry.
# A circular pair and a self-reference inside it: `User.dogs` and `Dog.hosts`
# are secondary sides, `Dog.parent` names no relative, and each collection is a
# member of the set the cycle makes. Every one of those is in no definition
# block, so the record is the only thing that carries them.
fill_relations() {
    local root="$1"
    # Both types in one schema: each names the other, so neither is added
    # before the one it refers to.
    cli collection add '
        type User {
            name: String
            dogs: [Dog]
        }

        type Dog {
            name: String
            owner: User @primary
            parent: Dog
        }
    ' >/dev/null


    cli document add --collection-name User '{"name":"Ada"}' >/dev/null
    local dog user
    dog="$(graphql 'mutation { add_Dog(input: {name: "Rex"}) { _docID } }' '.data.add_Dog[0]._docID')"
    graphql 'mutation { update_Dog(filter: {}, input: {_parentID: "'"$dog"'"}) { _docID } }' \
        '.data.update_Dog[0]._docID' >/dev/null
    user="$(graphql 'query { User { _docID } }' '.data.User[0]._docID')"
    graphql 'mutation { update_Dog(filter: {}, input: {_ownerID: "'"$user"'"}) { _docID } }' \
        '.data.update_Dog[0]._docID' >/dev/null

    # What the Go node reported, which the Rust oracle compares against.
    cli collection describe > "$root/collections.json"
}

fill_migrated() {
    local root="$1"
    cli collection add 'type Note { title: String }' >/dev/null
    cli collection patch '[{"op":"add","path":"/Note/Fields/-","value":{"Name":"body","Kind":"String"}}]' >/dev/null

    # A describe reports the active version; the one it supersedes is the
    # migration's source.
    local v1 v2
    read -r v2 v1 <<<"$(cli collection describe |
        jq -r '.[] | select(.Name == "Note") | "\(.VersionID) \(.PreviousVersion.SourceCollectionID)"')"
    cli lens set "$v1" "$v2" \
        "$(printf '{"lenses":[{"path":"file://%s","arguments":{"dst":"body","value":"migrated"}}]}' "$lens_wasm")" \
        >/dev/null

    # `Before` is written while the source version is active, so its commits
    # name that version and a restored node migrates its values; `After` is
    # written at the active one.
    cli collection set-active "$v1" >/dev/null
    cli document add --collection-name Note '{"title":"Before"}' >/dev/null
    cli collection set-active "$v2" >/dev/null
    cli document add --collection-name Note '{"title":"After"}' >/dev/null

    # A vector index: an import builds it from the record's fields.
    cli collection add 'type Embedding { label: String vec: [Float32!] }' >/dev/null
    cli index new --collection Embedding --fields vec \
        --vector '{"Metric":"COSINE","Dimensions":3,"HNSW":{}}' >/dev/null

    cli collection describe > "$root/collections.json"
}

# snapshot <root>: what the Go node answers about its documents, as the
# queries the oracle asks the restored node and the Go node's answers: each
# collection's documents with every field that holds a value and the documents
# each relation names, deleted ones included, its live documents alone, every
# document's commits, and every `@branchable` collection's own commits. A
# relation's ID field is left out, as the two nodes name it differently; the
# relation itself names the same document on both.
#
# Each query is asked as every identity a fill named in `asked_as`, its seed
# beside the answer, and then as no identity. The first identity asks for the
# deleted documents too, and the commits are asked for every document it saw,
# so an identity a document is hidden from is asked for its commits as well.
# Only the first asks with `showDeleted`: the Go node at the pin never answers
# it to an identity a document is hidden from, recursing until its stack
# overflows.
snapshot() {
    local root="$1"
    local entries="[]" name fields request answer doc seed
    add_entry() {
        local reply
        if [[ -n "$seed" ]]; then
            reply="$(cli query -i "$(seed_key "$seed")" "$request" 2>/dev/null)"
        else
            reply="$(cli query "$request" 2>/dev/null)"
        fi
        if ! jq -e '.errors == null and .data != null' <<<"$reply" >/dev/null; then
            echo "error: the Go node refused the fixture's query $request: $reply" >&2
            return 1
        fi
        answer="$(jq -c '.data' <<<"$reply")"
        entries="$(jq -c --arg request "$request" --arg seed "$seed" --argjson data "$answer" \
            '. + [{request: $request, data: $data}
                + (if $seed == "" then {} else {identity: ($seed | tonumber)} end)]' <<<"$entries")"
    }
    rm -f "$scratch"/docs-*
    local first=1
    for seed in ${asked_as[@]+"${asked_as[@]}"} ""; do
        while IFS=$'\t' read -r name fields; do
            if [[ -n "$first" ]]; then
                request="query { $name(showDeleted: true) { _docID _deleted $fields } }"
                add_entry || return 1
                jq -r --arg name "$name" '.[$name][]._docID' <<<"$answer" > "$scratch/docs-$name"
            fi
            request="query { $name { _docID } }"
            add_entry || return 1
            for doc in $(cat "$scratch/docs-$name"); do
                request="query { _commits(docID: \"$doc\") { cid docID height fieldName links { cid fieldName } } }"
                add_entry || return 1
            done
        done < <(jq -r '.[] | [.Name, ([.Fields[]
                | select(.Name != "_docID")
                | if (.Kind | type) == "object" then "\(.Name) { _docID }"
                  elif .RelationName == null then .Name
                  else empty end] | join(" "))] | @tsv' "$root/collections.json")
        if jq -e 'any(.[]; .IsBranchable)' "$root/collections.json" >/dev/null; then
            request='query { _commits(filter: {fieldName: {_eq: null}}) { cid height links { cid fieldName } } }'
            add_entry || return 1
        fi
        first=""
    done
    rm -f "$scratch"/docs-*
    jq . <<<"$entries" > "$root/documents.json"
}

# Three documents sharing a value, and a unique index Go adds over them: Go
# records the index and its build over the existing documents ends without
# refusing the shared value, so the store holds a unique index the documents
# collide on, which the restored node could not build. A third shares it so the
# refusal's one clause per value is told from a clause per pair.
fill_unique() {
    local root="$1"
    cli collection add 'type Dup { code: String n: Int }' >/dev/null
    cli document add --collection-name Dup '{"code":"X","n":1}' >/dev/null
    cli document add --collection-name Dup '{"code":"X","n":2}' >/dev/null
    cli document add --collection-name Dup '{"code":"X","n":3}' >/dev/null
    cli index new --collection Dup --fields code --unique --name dup_code >/dev/null
    # The build runs after the command returns: wait until it has ended
    # (Go's action status 2 is errored, 3 completed), so the node is stopped
    # with the index recorded and no build under way.
    local status=""
    for _ in $(seq 1 600); do
        status="$(cli index list --collection Dup |
            jq -r '.[] | select(.Description.Name == "dup_code") | .Execution.Status')"
        [[ "$status" == 2 || "$status" == 3 ]] && break
        sleep 0.1
    done
    if [[ "$status" != 2 && "$status" != 3 ]]; then
        echo "error: Go's unique index over the shared value did not finish building" >&2
        cli index list --collection Dup >&2
        return 1
    fi
    cli collection describe > "$root/collections.json"
}

# fixture <name> [<fill>] [<start flags>...]: a node at the pin, filled by the
# function named (the common collections when none), stopped and archived.
# A fill may name a function `before_<fill>` that prepares the node root before
# its first start, and one `after_<fill>` that changes the stopped node, and
# set `convert_flags`: the converter must refuse the node without them, and the
# fixture keeps that refusal beside the backup converted with them.
fixture() {
    local name="$1"; shift
    local fill_fn=fill
    if [[ $# -gt 0 && "${1:0:1}" != "-" ]]; then
        fill_fn="$1"
        shift
    fi
    local work="$out/.work-$name"
    rm -rf "$work" "$out/$name"
    mkdir -p "$work"
    asked_as=()
    convert_flags=()

    if declare -F "before_$fill_fn" >/dev/null; then "before_$fill_fn" "$work"; fi
    start_node "$work" "$@"
    "$fill_fn" "$work"
    snapshot "$work"
    stop_node "$work"
    rm -f "$work/start.log" "$work/start.pid"
    if declare -F "after_$fill_fn" >/dev/null; then "after_$fill_fn" "$work"; fi

    mkdir -p "$out/$name"
    expected "$work" "$out/$name/expected.json"
    mv "$work/documents.json" "$out/$name/documents.json"
    if [[ -f "$work/policy.yaml" ]]; then mv "$work/policy.yaml" "$out/$name/policy.yaml"; fi
    if [[ -f "$work/node-identity" ]]; then mv "$work/node-identity" "$out/$name/node-identity"; fi
    printf '%s\n' "$secret" > "$out/$name/secret"
    if [[ ${#convert_flags[@]} -gt 0 ]]; then
        local status=0
        "$converter" "$work" -o "$out/$name/store.car" --created 1700000000000 --include-keys \
            2> "$out/$name/refusal.txt.raw" || status=$?
        if [[ "$status" -ne 1 ]]; then
            cat "$out/$name/refusal.txt.raw" >&2
            echo "error: the converter exited $status on the $name fixture without ${convert_flags[*]}" >&2
            exit 1
        fi
        sed 's/^error: //' "$out/$name/refusal.txt.raw" > "$out/$name/refusal.txt"
        rm -f "$out/$name/refusal.txt.raw"
    fi
    "$converter" "$work" -o "$out/$name/store.car" --created 1700000000000 --include-keys \
        ${convert_flags[@]+"${convert_flags[@]}"} >/dev/null
    tar -C "$work" --exclude=./collections.json -cf - . |
        zstd -q -19 -o "$out/$name/node.tar.zst"
    rm -rf "$work"
    echo "fixture $name: $(jq length "$out/$name/expected.json") collections," \
        "$(du -h "$out/$name/store.car" | cut -f1) backup"
}

# fixture_refused <name> <fill> <want>...: a node the converter must refuse,
# archived with the refusal it must give, which must name each <want>. No
# store.car is written.
fixture_refused() {
    local name="$1" fill_fn="$2"; shift 2
    local wants=("$@")
    local work="$out/.work-$name"
    rm -rf "$work" "$out/$name"
    mkdir -p "$work"

    start_node "$work"
    "$fill_fn" "$work"
    stop_node "$work"
    rm -f "$work/start.log" "$work/start.pid"

    mkdir -p "$out/$name"
    printf '%s\n' "$secret" > "$out/$name/secret"
    rm -f "$work/collections.json"
    tar -C "$work" --exclude=./collections.json -cf - . |
        zstd -q -19 -o "$out/$name/node.tar.zst"
    # The converter must exit 1 for its own refusal: a kill, a panic or a
    # missing binary is not the refusal this fixture is.
    local status=0
    "$converter" "$work" -o "$out/$name/store.car" --created 1700000000000 --include-keys \
        2> "$out/$name/refusal.txt.raw" || status=$?
    if [[ "$status" -ne 1 ]]; then
        cat "$out/$name/refusal.txt.raw" >&2
        echo "error: the converter exited $status on the $name fixture, not refusing it" >&2
        exit 1
    fi
    # The CLI prefixes its own `error: `; the refusal is what follows it.
    sed 's/^error: //' "$out/$name/refusal.txt.raw" > "$out/$name/refusal.txt"
    rm -f "$out/$name/refusal.txt.raw" "$out/$name/store.car"
    # A refusal naming something else reads as a successful generation and
    # fails only in the Rust test: the generator says so itself.
    local refused want
    refused="$(cat "$out/$name/refusal.txt")"
    for want in "${wants[@]}"; do
        if [[ "$refused" != *"$want"* ]]; then
            printf 'error: the %s fixture was refused without naming %s: %s\n' \
                "$name" "$want" "$refused" >&2
            exit 1
        fi
    done
    rm -rf "$work"
    echo "fixture $name: refused with $(cat "$out/$name/refusal.txt")"
}

mkdir -p "$out"
names=("$@")
if [[ ${#names[@]} -eq 0 ]]; then names=(encrypted plain chunked migrated relations policied unique broken); fi

for name in "${names[@]}"; do
    case "$name" in
        encrypted) fixture "$name" ;;
        plain) fixture "$name" --no-encryption --no-searchable-encryption ;;
        chunked) fixture "$name" --chunked ;;
        migrated) fixture "$name" fill_migrated ;;
        relations) fixture "$name" fill_relations ;;
        policied) fixture "$name" fill_policied ;;
        unique) fixture_refused "$name" fill_unique Dup dup_code "unique index" ;;
        broken) fixture "$name" fill_broken ;;
        *) echo "error: unknown fixture $name" >&2; exit 1 ;;
    esac
done
