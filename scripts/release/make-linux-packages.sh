#!/usr/bin/env bash
#
# Builds the Linux installers from a release binary: a .deb (double-click or
# `apt install ./x.deb`) and a single-file AppImage (chmod +x and run).
#
#   scripts/release/make-linux-packages.sh <version> <path/to/zyplus-gpui> <out-dir>
#
# Neither bundles system libraries (Vulkan, X11/Wayland, fontconfig, ...): the
# .deb declares them as dependencies and the AppImage uses the host's.
# The AppImage step downloads appimagetool, so it needs network access; set
# SKIP_APPIMAGE=1 to build only the .deb.
set -euo pipefail

VERSION="${1:?usage: make-linux-packages.sh <version> <binary> <out-dir>}"
BIN="${2:?missing binary}"
OUT="${3:?missing out dir}"

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
DESKTOP="$ROOT/packaging/linux/zyplus.desktop"
APPRUN="$ROOT/packaging/linux/AppRun"
METAINFO_IN="$ROOT/packaging/linux/zyplus.metainfo.xml.in"
LICENSE_FILE="$ROOT/LICENSE"
ICONS_DIR="$ROOT/packaging/linux/icons"
ICON_SIZES=(16 24 32 48 64 128 256 512)
[ -x "$BIN" ] || { echo "binary not found or not executable: $BIN" >&2; exit 1; }
[ -f "$DESKTOP" ] || { echo "desktop file not found: $DESKTOP" >&2; exit 1; }
[ -f "$APPRUN" ] || { echo "AppRun script not found: $APPRUN" >&2; exit 1; }
[ -f "$METAINFO_IN" ] || { echo "metainfo template not found: $METAINFO_IN" >&2; exit 1; }
[ -f "$LICENSE_FILE" ] || { echo "LICENSE not found: $LICENSE_FILE" >&2; exit 1; }
for size in "${ICON_SIZES[@]}"; do
  [ -f "$ICONS_DIR/${size}x${size}/zyplus.png" ] || {
    echo "icon not found: $ICONS_DIR/${size}x${size}/zyplus.png" >&2
    exit 1
  }
done

install_file() {
  local mode="$1" src="$2" dst="$3"
  mkdir -p "$(dirname "$dst")"
  install -m "$mode" "$src" "$dst"
}

mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

# Render AppStream metainfo with the package version and UTC build date.
RELEASE_DATE="${RELEASE_DATE:-$(date -u +%Y-%m-%d)}"
sed \
  -e "s|@VERSION@|${VERSION}|g" \
  -e "s|@DATE@|${RELEASE_DATE}|g" \
  "$METAINFO_IN" > "$WORK/zyplus.metainfo.xml"

# Build a Debian machine-readable copyright file from the repo LICENSE.
COPYRIGHT_LINE="$(awk '/^Copyright /{ sub(/^Copyright (\(c\) )?/, ""); print; exit }' "$LICENSE_FILE")"
{
  cat <<EOF
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: Zyplus
Upstream-Contact: Fankrits <noreply@users.noreply.github.com>
Source: https://github.com/Fankrits/zyplus-editor

Files: *
Copyright: ${COPYRIGHT_LINE:-2026 Fankrits}
License: MIT

License: MIT
EOF
  awk 'NR > 4 { if ($0 == "") print " ."; else print " " $0 }' "$LICENSE_FILE"
} > "$WORK/copyright"

# --- .deb -------------------------------------------------------------------
# Debian versions sort a pre-release before its release with `~`.
TILDE='~'  # kept in a variable: a literal ~ in the substitution would expand to $HOME
DEB_VERSION="${VERSION/-/$TILDE}"
PKG="$WORK/deb"
install_file 755 "$BIN" "$PKG/usr/bin/zyplus"
install_file 644 "$DESKTOP" "$PKG/usr/share/applications/zyplus.desktop"
install_file 644 "$WORK/zyplus.metainfo.xml" "$PKG/usr/share/metainfo/zyplus.metainfo.xml"
install_file 644 "$WORK/copyright" "$PKG/usr/share/doc/zyplus/copyright"
for size in "${ICON_SIZES[@]}"; do
  install_file 644 \
    "$ICONS_DIR/${size}x${size}/zyplus.png" \
    "$PKG/usr/share/icons/hicolor/${size}x${size}/apps/zyplus.png"
done
mkdir -p "$PKG/DEBIAN"
SIZE_KB="$(du -sk "$PKG/usr" | awk '{print $1}')"
cat > "$PKG/DEBIAN/control" <<EOF
Package: zyplus
Version: $DEB_VERSION
Section: editors
Priority: optional
Architecture: amd64
Installed-Size: $SIZE_KB
Maintainer: Fankrits <noreply@users.noreply.github.com>
Homepage: https://github.com/Fankrits/zyplus-editor
Depends: libc6, libfontconfig1, libfreetype6, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libx11-6, libx11-xcb1, libxcb1, libvulkan1
Recommends: xdg-utils
Description: A markdown editor that gets out of the way
 Zyplus is a local-first markdown editor: a project tree, tabs, a rendered
 preview, and your files stay on your machine.
EOF
chmod 644 "$PKG/DEBIAN/control"
# Refresh the desktop database and icon cache so launchers, "Open With", and
# default-app choices see Zyplus and its logo immediately.
for script in postinst postrm; do
  cat > "$PKG/DEBIAN/$script" <<'SH'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
exit 0
SH
  chmod 755 "$PKG/DEBIAN/$script"
done
DEB="$OUT/Zyplus_${VERSION}_linux-amd64.deb"
dpkg-deb --root-owner-group --build "$PKG" "$DEB" >/dev/null
echo "built $DEB"

# --- AppImage ---------------------------------------------------------------
if [ "${SKIP_APPIMAGE:-0}" != "1" ]; then
  APPDIR="$WORK/Zyplus.AppDir"
  install_file 755 "$BIN" "$APPDIR/usr/bin/zyplus"
  install_file 755 "$APPRUN" "$APPDIR/AppRun"
  install_file 644 "$DESKTOP" "$APPDIR/zyplus.desktop"
  install_file 644 "$DESKTOP" "$APPDIR/usr/share/applications/zyplus.desktop"
  install_file 644 "$WORK/zyplus.metainfo.xml" "$APPDIR/usr/share/metainfo/zyplus.metainfo.xml"
  install_file 644 "$WORK/copyright" "$APPDIR/usr/share/doc/zyplus/copyright"
  install_file 644 "$ICONS_DIR/256x256/zyplus.png" "$APPDIR/zyplus.png"
  for size in "${ICON_SIZES[@]}"; do
    install_file 644 \
      "$ICONS_DIR/${size}x${size}/zyplus.png" \
      "$APPDIR/usr/share/icons/hicolor/${size}x${size}/apps/zyplus.png"
  done
  ln -s zyplus.png "$APPDIR/.DirIcon"

  TOOL="$WORK/appimagetool"
  curl -fsSL -o "$TOOL" \
    "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage"
  chmod +x "$TOOL"
  APPIMAGE="$OUT/Zyplus_${VERSION}_linux-x86_64.AppImage"
  # No FUSE on CI runners: run the tool by extracting itself first.
  ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$TOOL" --no-appstream "$APPDIR" "$APPIMAGE" >/dev/null
  chmod +x "$APPIMAGE"
  echo "built $APPIMAGE"
fi
