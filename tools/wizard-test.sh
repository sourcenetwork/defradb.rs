#!/usr/bin/env bash
# Drives `defradb wizard` through a terminal as a new user would, three times
# on one install:
#   1. from first screen to last: file keyring, a keyring secret written to
#      .env, every key generated, and the health check, which starts the node;
#   2. again, keeping the keys the first run stored, which must not change;
#   3. declined at the first screen, which must exit with a failure.
# Then checks what the wizard left on disk.
#
# Usage: tools/wizard-test.sh [path/to/defradb]   (needs expect and script)
set -euo pipefail

binary="$(realpath "${1:-target/debug/defradb}")"
for tool in expect script; do
    command -v "$tool" >/dev/null || { echo "wizard-test: $tool is not installed" >&2; exit 1; }
done

# A home of its own, which is also the working directory, so the rootdir and
# the .env the wizard writes land in it and nothing outside is touched.
home="$(mktemp -d)"
lib="$(mktemp)"
trap 'rm -rf "$home" "$lib"' EXIT
cd "$home"

# Settings from the caller's environment would skip screens or move files.
for variable in $(env | grep -o '^DEFRA_[A-Z_]*' || true); do
    unset "$variable"
done
if script --version 2>/dev/null | grep -q util-linux; then
    WIZARD_SCRIPT=util-linux
else
    WIZARD_SCRIPT=bsd
fi
export HOME="$home" WIZARD_BINARY="$binary" WIZARD_SCRIPT
if [ -z "${TERM:-}" ] || [ "$TERM" = dumb ]; then
    export TERM=xterm-256color
fi

cat >"$lib" <<'EOF'
# Long enough for the health check, which gives the node 10 seconds.
set timeout 30

# Waits for `text` on screen, then presses `keys`.
proc step {text keys} {
    expect {
        -ex $text {}
        timeout { puts "\nwizard-test: timed out waiting for \"$text\""; exit 1 }
        eof { puts "\nwizard-test: the wizard ended before \"$text\""; exit 1 }
    }
    send -- $keys
}

# Waits for the wizard to exit, and fails unless it exited as `expected`
# (`success` or `failure`). A wizard that stays open past its last screen
# fails the test, and is killed first: `wait` on it would never return.
proc finish {expected} {
    expect {
        eof {}
        timeout {
            puts "\nwizard-test: the wizard did not exit after its last screen"
            catch {exec kill -KILL [exp_pid]}
            catch {close}
            catch {wait}
            exit 1
        }
    }
    set status [lindex [wait] 3]
    if {($expected eq "success") != ($status == 0)} {
        puts "\nwizard-test: the wizard exited with $status, expected $expected"
        exit 1
    }
}

# script gives the wizard a terminal of its own, as wide as Go's screen.
# util-linux's script takes the command as a string and passes on its exit
# status only with -e; the BSD script of macOS takes it as arguments and
# always passes it on.
set stty_init "columns 80 rows 24"
if {$env(WIZARD_SCRIPT) eq "util-linux"} {
    spawn script -q -e -c {exec "$WIZARD_BINARY" wizard} /dev/null
} else {
    spawn script -q /dev/null $env(WIZARD_BINARY) wizard
}
EOF

wizard() {
    cat "$lib" - | expect
}

fail() { echo "wizard-test: $*" >&2; exit 1; }

# sha256 of each file named, on Linux (sha256sum) and macOS (shasum).
hashes() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$@"
    else
        shasum -a 256 "$@"
    fi
}
root="$home/.defradb"
keys="node-identity-key peer-key encryption-key searchable-encryption-key"

echo "wizard-test: first run"
wizard <<'EOF'
step "Do you wish to continue?" "\r"
step "A config.yaml file will be generated at" "\r"
step "The config.yaml file was generated successfully." "\r"
step "Where do you want to store your keypair?" "\r"
step "Do you wish to write it to" "\r"
step "Please enter the DEFRA_KEYRING_SECRET value:" "\r"
step "the secret must not be empty" "secret-password\r"
step "DEFRA_KEYRING_SECRET was set in" "\r"
step "Do you want to add any existing keys into the keyring?" "j\r"
step "generate the following additional key types:" " j j \r"
step "Keyring file(s) generated successfully." "\r"
step "configured correctly by performing a health" "\r"
step "A health check will be performed." "\r"
step "DefraDB is configured and ready for use." "\r"
step "Setup is complete." "\r"
finish success
EOF

grep -q '^DEFRA_KEYRING_SECRET=secret-password$' .env || fail ".env does not hold the secret"
grep -Eq '^  backend: file$' "$root/config.yaml" || fail "config.yaml does not choose the file keyring"
for key in $keys; do
    [ -s "$root/keys/$key" ] || fail "the keyring holds no $key"
done
before="$(cd "$root/keys" && hashes $keys)"
# A comment of the user's must survive the wizard setting keyring.backend again.
echo '# kept by the wizard' >>"$root/config.yaml"

echo "wizard-test: second run, keeping the stored keys"
wizard <<'EOF'
step "Do you wish to continue?" "\r"
step "The config.yaml file at" "\r"
step "Where do you want to store your keypair?" "\r"
step "This keyring already holds the identity key" "\r"
step "The keyring already holds every key, and they were kept." "\r"
step "configured correctly by performing a health" "j\r"
step "Setup is complete." "\r"
finish success
EOF

after="$(cd "$root/keys" && hashes $keys)"
[ "$before" = "$after" ] || fail "the second run changed the stored keys"
grep -q '^# kept by the wizard$' "$root/config.yaml" || fail "the second run dropped a comment from config.yaml"

echo "wizard-test: third run, declined"
wizard <<'EOF'
step "Do you wish to continue?" "j\r"
finish failure
EOF

echo "wizard-test: passed"
