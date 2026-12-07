#!/usr/bin/env bash
set -euo pipefail

tool_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root_dir="$(cd "$tool_dir/../.." && pwd)"
xcframework="${1:-$root_dir/target/apple-ffi/xcframework/DefraFFI.xcframework}"
deployment_target="${APPLE_DEPLOYMENT_TARGET:-15.0}"

if [[ $# -gt 1 || "${1:-}" == --help ]]; then
    echo "Usage: $0 [path/to/DefraFFI.xcframework]"
    if [[ $# -gt 1 ]]; then exit 2; fi
    exit 0
fi

if [[ ! -f "$xcframework/Info.plist" ]]; then
    echo "Missing $xcframework/Info.plist. Build it with tools/apple/build-ffi.sh or pass an existing package." >&2
    exit 1
fi
xcframework="$(cd "$xcframework" && pwd)"

# Resolve the device library from the package manifest so paths need not match the local build layout.
plist_get() {
    /usr/libexec/PlistBuddy -c "Print :AvailableLibraries:$1" "$xcframework/Info.plist"
}

slice=""
index=0
while identifier="$(plist_get "$index:LibraryIdentifier" 2>/dev/null)"; do
    if [[ "$(plist_get "$index:SupportedPlatform")" == ios &&
          -z "$(plist_get "$index:SupportedPlatformVariant" 2>/dev/null || true)" ]] &&
       plist_get "$index:SupportedArchitectures" | grep -qx '[[:space:]]*arm64'; then
        slice="$xcframework/$identifier"
        library="$slice/$(plist_get "$index:LibraryPath")"
        headers="$slice/$(plist_get "$index:HeadersPath")"
        break
    fi
    index=$((index + 1))
done
if [[ -z "$slice" || ! -f "$library" || ! -f "$headers/module.modulemap" ]]; then
    echo "Expected an arm64 iOS device static library and Headers module map in $xcframework." >&2
    exit 1
fi

sdk="$(xcrun --sdk iphoneos --show-sdk-path)"
swiftc="$(xcrun --sdk iphoneos --find swiftc)"
work_dir="$(mktemp -d "${TMPDIR:-/tmp}/defra-app-size.XXXXXXXX")"
trap 'rm -rf "$work_dir"' EXIT
common=(-target "arm64-apple-ios$deployment_target" -sdk "$sdk")

cat >"$work_dir/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>SizeProbe</string>
<key>CFBundleIdentifier</key><string>org.sourcenetwork.defra.sizeprobe</string>
<key>CFBundleName</key><string>SizeProbe</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>1.0</string>
<key>CFBundleVersion</key><string>1</string>
<key>MinimumOSVersion</key><string>$deployment_target</string>
</dict></plist>
PLIST

"$swiftc" "${common[@]}" -O -parse-as-library -module-name SizeProbe \
    -emit-object "$tool_dir/app-size.swift" -o "$work_dir/baseline.o"
"$swiftc" "${common[@]}" -O -parse-as-library -module-name SizeProbe \
    -D WITH_DEFRA -I "$headers" -module-cache-path "$work_dir/modules" \
    -emit-object "$tool_dir/app-size.swift" -o "$work_dir/defra.o"

link_app() {
    local variant="$1"
    local mode="$2"
    shift 2
    local app="$work_dir/$mode/$variant/SizeProbe.app"
    mkdir -p "$app"
    cp "$work_dir/Info.plist" "$app/Info.plist"
    "$swiftc" "${common[@]}" -O "$work_dir/$variant.o" "$@" -o "$app/SizeProbe"
}

app_bytes() {
    local app="$work_dir/$1/$2/SizeProbe.app"
    stat -f %z "$app/SizeProbe" "$app/Info.plist" | awk '{ sum += $1 } END { printf "%.0f\n", sum }'
}

print_comparison() {
    local label="$1"
    local baseline="$2"
    local defra="$3"
    printf '%-20s %16d %16d %+20d\n' "$label" "$baseline" "$defra" "$((defra - baseline))"
}

archive_sha256="$(shasum -a 256 "$library" | cut -d ' ' -f 1)"
echo "XCFramework: $xcframework"
echo "Archive bytes: $(stat -f %z "$library")"
echo "Archive SHA-256: $archive_sha256"
echo "App target: arm64-apple-ios$deployment_target"
echo "iOS SDK: $(xcrun --sdk iphoneos --show-sdk-version)"
xcodebuild -version
"$swiftc" --version 2>&1

defra_link=("$library" -liconv -framework CoreFoundation)
link_app baseline no-dead-strip
link_app defra no-dead-strip "${defra_link[@]}"
link_app baseline dead-strip -Xlinker -dead_strip
link_app defra dead-strip "${defra_link[@]}" -Xlinker -dead_strip

defra_no_dead_strip="$(app_bytes no-dead-strip defra)"
defra_dead_strip="$(app_bytes dead-strip defra)"
baseline_no_dead_strip="$(app_bytes no-dead-strip baseline)"
baseline_dead_strip="$(app_bytes dead-strip baseline)"

strip_app() {
    local mode="$1"
    local variant="$2"
    xcrun strip -S -x "$work_dir/$mode/$variant/SizeProbe.app/SizeProbe"
}

strip_app no-dead-strip baseline
strip_app no-dead-strip defra
strip_app dead-strip baseline
strip_app dead-strip defra
defra_no_dead_strip_stripped="$(app_bytes no-dead-strip defra)"
defra_dead_strip_stripped="$(app_bytes dead-strip defra)"
baseline_no_dead_strip_stripped="$(app_bytes no-dead-strip baseline)"
baseline_dead_strip_stripped="$(app_bytes dead-strip baseline)"

printf '\n%-20s %16s %16s %20s\n' "Link mode" "Baseline bytes" "Defra bytes" "Defra delta (bytes)"
print_comparison no-dead-strip "$baseline_no_dead_strip" "$defra_no_dead_strip"
print_comparison dead-strip "$baseline_dead_strip" "$defra_dead_strip"
print_comparison no-dead-strip+strip "$baseline_no_dead_strip_stripped" "$defra_no_dead_strip_stripped"
print_comparison dead-strip+strip "$baseline_dead_strip_stripped" "$defra_dead_strip_stripped"
echo "Defra app bytes saved by -dead_strip before stripping: $((defra_no_dead_strip - defra_dead_strip))"
echo "Defra app bytes saved by -dead_strip after stripping: $((defra_no_dead_strip_stripped - defra_dead_strip_stripped))"
