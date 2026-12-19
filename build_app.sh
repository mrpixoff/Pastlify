#!/usr/bin/env bash
# Build, package and ad-hoc sign Pastlify.app.
#
# Usage:
#   ./build_app.sh                 -> ./build/Pastlify.app + /Applications/Pastlify.app
#   PASTLIFY_INSTALL_DIR=/Applications ./build_app.sh
#
# NOTE(AI): ad-hoc signing (`codesign -s -`) intentionally gives this local
# utility a code identity, but the cdhash changes on every rebuild.  macOS TCC
# keys Accessibility permission by bundle identifier + code identity, so we
# keep a STABLE CFBundleIdentifier (com.mrpixoff.pastlify) and clear stale TCC
# entries after rebuilding; otherwise System Settings accumulates dead duplicate
# "Pastlify" rows that can never receive the permission.  A stable install path
# (/Applications/Pastlify.app) gives users one recognizable entry.

set -euo pipefail
cd "$(dirname "$0")"

PROJECT_DIR="$(pwd)"
INSTALL_DIR="${PASTLIFY_INSTALL_DIR:-$PROJECT_DIR/build}"
BUNDLE_ID="com.mrpixoff.pastlify"
LEGACY_BUNDLE_ID="com.local.pastlify"

STAGED_APP="$PROJECT_DIR/build/Pastlify.app"
APP="$INSTALL_DIR/Pastlify.app"
SYSTEM_APP="/Applications/Pastlify.app"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$PROJECT_DIR/Cargo.toml" | head -n 1)"
# NOTE(AI): the DMG is explicitly named AppleSilicon, so pin the Rust target
# and verify the produced binary architecture instead of trusting the host.
TARGET="${PASTLIFY_TARGET:-aarch64-apple-darwin}"
BINARY="$PROJECT_DIR/target/$TARGET/release/pastlify"
DMG_PATH="$PROJECT_DIR/Pastlify-v${VERSION}-macOS-AppleSilicon.dmg"
DMG_STAGING="$PROJECT_DIR/build/dmg"

ICON_SOURCE="$PROJECT_DIR/Resources/AppIcon_1024.png"
ICONSET="$PROJECT_DIR/build/AppIcon.iconset"

echo "==> stopping a running daemon (old code identity must not stay alive)"
pkill -x pastlify || true

echo "==> generating app icon"
python3 "$PROJECT_DIR/scripts/make_icon.py" "$ICON_SOURCE"

echo "==> cargo build --release --target $TARGET"
cargo build --release --target "$TARGET"

built_archs="$(lipo -archs "$BINARY" 2>/dev/null || true)"
case " $built_archs " in
    *" arm64 "*) ;;
    *)
        echo "error: $BINARY is not arm64 (lipo -archs: ${built_archs:-unknown})" >&2
        exit 1
        ;;
esac

echo "==> staging $STAGED_APP"
rm -rf "$STAGED_APP"
mkdir -p "$STAGED_APP/Contents/MacOS" "$STAGED_APP/Contents/Resources"
cp "$BINARY" "$STAGED_APP/Contents/MacOS/pastlify"
chmod 755 "$STAGED_APP/Contents/MacOS/pastlify"
cp "$PROJECT_DIR/Info.plist" "$STAGED_APP/Contents/Info.plist"

# NOTE(AI): iconutil requires an .iconset with both 1x and 2x PNG names.
# `sips` is Apple's built-in resizer, so no image library is needed here.
echo "==> building AppIcon.icns"
rm -rf "$ICONSET"
mkdir -p "$ICONSET"
iconset_entries=(
    "icon_16x16.png:16"
    "icon_16x16@2x.png:32"
    "icon_32x32.png:32"
    "icon_32x32@2x.png:64"
    "icon_128x128.png:128"
    "icon_128x128@2x.png:256"
    "icon_256x256.png:256"
    "icon_256x256@2x.png:512"
    "icon_512x512.png:512"
    "icon_512x512@2x.png:1024"
)
for entry in "${iconset_entries[@]}"; do
    name="${entry%%:*}"
    size="${entry##*:}"
    sips -z "$size" "$size" "$ICON_SOURCE" --out "$ICONSET/$name" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$STAGED_APP/Contents/Resources/AppIcon.icns"
cp "$ICON_SOURCE" "$STAGED_APP/Contents/Resources/AppIcon_1024.png"

echo "==> validating Info.plist"
plutil -lint "$STAGED_APP/Contents/Info.plist"

sign_bundle() {
    local bundle="$1"
    # Remove stale quarantine/extended attributes; otherwise Finder may complain.
    xattr -cr "$bundle" 2>/dev/null || true
    codesign --force --deep --sign - "$bundle"
    # Force Finder/Spotlight to refresh the icon cache for this bundle path.
    touch "$bundle"
    codesign --verify --deep --strict --verbose=2 "$bundle"
}

install_bundle() {
    local target="$1"
    if [ "$target" = "$STAGED_APP" ]; then
        return
    fi
    echo "==> installing $target"
    rm -rf "$target"
    mkdir -p "$(dirname "$target")"
    cp -R "$STAGED_APP" "$target"
    sign_bundle "$target"
}

echo "==> ad-hoc code signing"
sign_bundle "$STAGED_APP"
install_bundle "$APP"
if [ "$APP" != "$SYSTEM_APP" ]; then
    install_bundle "$SYSTEM_APP"
fi

# NOTE(AI): reset both identifiers.  Users who tested older builds still have
# a com.local.pastlify row; leaving it behind makes the Accessibility list
# ambiguous even though the new bundle uses the stable ID.
echo "==> clearing stale Accessibility (TCC) entries"
tccutil reset Accessibility "$BUNDLE_ID" 2>/dev/null || true
tccutil reset Accessibility "$LEGACY_BUNDLE_ID" 2>/dev/null || true

echo "==> creating release DMG"
rm -rf "$DMG_STAGING"
mkdir -p "$DMG_STAGING"
ditto "$STAGED_APP" "$DMG_STAGING/Pastlify.app"
ln -s /Applications "$DMG_STAGING/Applications"
rm -f "$DMG_PATH"
hdiutil create -volname "Pastlify" -srcfolder "$DMG_STAGING" -ov -format UDZO "$DMG_PATH" >/dev/null

echo "==> done"
echo "App:        $APP"
echo "Staged:     $STAGED_APP"
echo "System:     $SYSTEM_APP"
echo "Version:    $VERSION"
echo "DMG:        $DMG_PATH"
echo "Bundle id:  $BUNDLE_ID"
echo "Binary:     $STAGED_APP/Contents/MacOS/pastlify"
echo
echo "First launch:"
echo "  open \"$SYSTEM_APP\""
echo "Then grant Accessibility: System Settings -> Privacy & Security -> Accessibility."
