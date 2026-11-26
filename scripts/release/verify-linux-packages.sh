#!/usr/bin/env bash
#
# Verifies Linux release packages (.deb and .AppImage) for Zyplus branding,
# desktop entries, icons, metainfo, copyright, and executable layout.
#
#   scripts/release/verify-linux-packages.sh <path/to/zyplus.deb> <path/to/zyplus.AppImage>
#
# Runs every check and prints PASS/FAIL lines; exits non-zero if any check fails.
set -euo pipefail

DEB="${1:?usage: verify-linux-packages.sh <deb> <appimage>}"
APPIMAGE="${2:?usage: verify-linux-packages.sh <deb> <appimage>}"

ICON_SIZES=(16 24 32 48 64 128 256 512)

PASS_COUNT=0
FAIL_COUNT=0

check() {
  local label="$1"
  shift
  if "$@"; then
    printf 'PASS: %s\n' "$label"
    PASS_COUNT=$((PASS_COUNT + 1))
  else
    printf 'FAIL: %s\n' "$label"
    FAIL_COUNT=$((FAIL_COUNT + 1))
  fi
}

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

resolve_path() {
  local p="$1"
  if [ -e "$p" ]; then
    printf '%s/%s\n' "$(cd "$(dirname "$p")" && pwd)" "$(basename "$p")"
  else
    printf '%s\n' "$p"
  fi
}

DEB_ABS="$(resolve_path "$DEB")"
APPIMAGE_ABS="$(resolve_path "$APPIMAGE")"

check "deb file exists ($DEB)" test -f "$DEB_ABS"
check "AppImage file exists ($APPIMAGE)" test -f "$APPIMAGE_ABS"

# --- Helper assertions shared by .deb and AppImage --------------------------

verify_desktop_file() {
  local prefix="$1" file="$2"
  check "$prefix desktop file exists ($file)" test -f "$file"
  check "$prefix desktop-file-validate passes" desktop-file-validate "$file"
  check "$prefix desktop Name=Zyplus" grep -Fxq 'Name=Zyplus' "$file"
  check "$prefix desktop Exec=zyplus" grep -Eq '^Exec=zyplus([[:space:]]|$)' "$file"
  check "$prefix desktop Icon=zyplus" grep -Fxq 'Icon=zyplus' "$file"
  check "$prefix desktop StartupWMClass=zyplus" grep -Fxq 'StartupWMClass=zyplus' "$file"
  check "$prefix desktop MimeType includes inode/directory" grep -Eq '^MimeType=.*(^|;)inode/directory(;|$)' "$file"
}

check_icon_size() {
  local icon="$1" size="$2" info
  [ -f "$icon" ] || {
    echo "  missing icon: $icon" >&2
    return 1
  }
  info="$(file -b "$icon")"
  if ! printf '%s\n' "$info" | grep -Fq "PNG image data, ${size} x ${size},"; then
    echo "  $icon: expected ${size} x ${size} PNG, got: $info" >&2
    return 1
  fi
}

verify_hicolor_icons() {
  local prefix="$1" root="$2" size icon
  for size in "${ICON_SIZES[@]}"; do
    icon="$root/usr/share/icons/hicolor/${size}x${size}/apps/zyplus.png"
    check "$prefix icon ${size}x${size} is valid ${size}x${size} PNG" check_icon_size "$icon" "$size"
  done
}

check_no_legacy_name() {
  local root="$1" hits
  hits="$(find "$root" -name '*zyplus-gpui*' 2>/dev/null || true)"
  if [ -n "$hits" ]; then
    echo "  found unexpected zyplus-gpui files:" >&2
    printf '  %s\n' "$hits" >&2
    return 1
  fi
}

validate_metainfo() {
  local meta="$1" out rc=0
  out="$(appstreamcli validate --no-net "$meta" 2>&1)" || rc=$?
  if [ "$rc" -eq 0 ]; then
    return 0
  fi
  # Treat warnings/infos/pedantic as non-fatal; fail on errors or hard failures.
  if printf '%s\n' "$out" | grep -Eq '^[[:space:]]*E:|[[:space:]]errors:[[:space:]]*[1-9]'; then
    printf '%s\n' "$out" >&2
    return 1
  fi
  if printf '%s\n' "$out" | grep -Eq '^[[:space:]]*[WIP]:'; then
    printf '%s\n' "$out" >&2
    return 0
  fi
  printf '%s\n' "$out" >&2
  return 1
}

# --- .deb verification ------------------------------------------------------

DEB_LIST="$WORK/deb-list.txt"
DEB_INFO="$WORK/deb-info.txt"
DEB_ROOT="$WORK/deb"
mkdir -p "$DEB_ROOT"

if [ -f "$DEB_ABS" ]; then
  dpkg-deb -c "$DEB_ABS" > "$DEB_LIST" 2>&1 || true
  dpkg-deb -I "$DEB_ABS" > "$DEB_INFO" 2>&1 || true

  check "deb dpkg-deb -c lists usr/bin/zyplus (mode 755)" grep -Eq '^-rwxr-xr-x .* (\./)?usr/bin/zyplus$' "$DEB_LIST"
  check "deb dpkg-deb -c lists usr/share/applications/zyplus.desktop" grep -Eq ' (\./)?usr/share/applications/zyplus\.desktop$' "$DEB_LIST"
  for size in "${ICON_SIZES[@]}"; do
    check "deb dpkg-deb -c lists ${size}x${size} hicolor icon" \
      grep -Eq " (\./)?usr/share/icons/hicolor/${size}x${size}/apps/zyplus\.png$" "$DEB_LIST"
  done
  check "deb dpkg-deb -c lists metainfo xml" grep -Eq ' (\./)?usr/share/metainfo/[^/]+\.metainfo\.xml$' "$DEB_LIST"
  check "deb dpkg-deb -c lists copyright file" grep -Eq ' (\./)?usr/share/doc/zyplus/copyright$' "$DEB_LIST"

  check "deb control Package is zyplus" grep -Eq '^[[:space:]]*Package:[[:space:]]*zyplus[[:space:]]*$' "$DEB_INFO"
  check "deb control Description is non-empty" grep -Eq '^[[:space:]]*Description:[[:space:]]*[^[:space:]]' "$DEB_INFO"

  check "deb extracts cleanly" dpkg-deb -x "$DEB_ABS" "$DEB_ROOT"
  check "deb usr/bin/zyplus is executable" test -x "$DEB_ROOT/usr/bin/zyplus"
  verify_desktop_file "deb" "$DEB_ROOT/usr/share/applications/zyplus.desktop"
  verify_hicolor_icons "deb" "$DEB_ROOT"
  check "deb contains no zyplus-gpui files" check_no_legacy_name "$DEB_ROOT"

  META_FILE="$(find "$DEB_ROOT/usr/share/metainfo" -maxdepth 1 -name '*.metainfo.xml' -print -quit 2>/dev/null || true)"
  check "deb extracted metainfo file exists" test -n "$META_FILE"
  if [ -n "$META_FILE" ] && command -v appstreamcli >/dev/null 2>&1; then
    check "deb appstreamcli validate --no-net (errors fatal, warnings non-fatal)" validate_metainfo "$META_FILE"
  fi
fi

# --- AppImage verification --------------------------------------------------

AI_WORK="$WORK/appimage"
mkdir -p "$AI_WORK"
SQUASH="$AI_WORK/squashfs-root"

extract_appimage() {
  (
    cd "$AI_WORK"
    APPIMAGE_EXTRACT_AND_RUN=1 "$APPIMAGE_ABS" --appimage-extract >/dev/null
  )
}

check_diricon_resolves() {
  local diricon="$SQUASH/.DirIcon" info
  [ -f "$diricon" ] || {
    echo "  .DirIcon missing or broken symlink: $diricon" >&2
    return 1
  }
  info="$(file -Lb "$diricon")"
  if ! printf '%s\n' "$info" | grep -Fq 'PNG image data'; then
    echo "  .DirIcon does not resolve to a PNG: $info" >&2
    return 1
  fi
}

if [ -f "$APPIMAGE_ABS" ]; then
  chmod +x "$APPIMAGE_ABS" 2>/dev/null || true
  check "AppImage extracts via --appimage-extract" extract_appimage
  check "AppImage squashfs-root exists" test -d "$SQUASH"
  check "AppImage usr/bin/zyplus is executable" test -x "$SQUASH/usr/bin/zyplus"
  check "AppImage AppRun is executable" test -x "$SQUASH/AppRun"
  check "AppImage .DirIcon resolves to a PNG" check_diricon_resolves
  verify_desktop_file "AppImage root" "$SQUASH/zyplus.desktop"
  verify_desktop_file "AppImage usr/share" "$SQUASH/usr/share/applications/zyplus.desktop"
  verify_hicolor_icons "AppImage" "$SQUASH"
  check "AppImage contains no zyplus-gpui files" check_no_legacy_name "$SQUASH"

  AI_META="$(find "$SQUASH/usr/share/metainfo" -maxdepth 1 -name '*.metainfo.xml' -print -quit 2>/dev/null || true)"
  if [ -n "$AI_META" ] && command -v appstreamcli >/dev/null 2>&1; then
    check "AppImage appstreamcli validate --no-net (errors fatal, warnings non-fatal)" validate_metainfo "$AI_META"
  fi
fi

printf 'Summary: %d passed, %d failed\n' "$PASS_COUNT" "$FAIL_COUNT"
[ "$FAIL_COUNT" -eq 0 ]
