#!/usr/bin/env bash
#
# Verifies macOS Zyplus.app bundle branding, Info.plist metadata, icon,
# document types, executable, and code signature.
#
#   scripts/release/verify-macos-bundle.sh <path/to/Zyplus.app>
#
# Runs every check and prints PASS/FAIL lines; exits non-zero if any check fails.
set -euo pipefail

APP="${1:?usage: verify-macos-bundle.sh <path/to/Zyplus.app>}"
APP="${APP%/}"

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

PLIST="$APP/Contents/Info.plist"

plist_raw() {
  local key="$1"
  plutil -extract "$key" raw -o - "$PLIST" 2>/dev/null
}

check_plist_eq() {
  local key="$1" expected="$2" actual
  actual="$(plist_raw "$key")" || {
    echo "  missing Info.plist key: $key" >&2
    return 1
  }
  if [ "$actual" != "$expected" ]; then
    echo "  $key: expected '$expected', got '$actual'" >&2
    return 1
  fi
}

check_plist_nonempty() {
  local key="$1" actual
  actual="$(plist_raw "$key")" || {
    echo "  missing Info.plist key: $key" >&2
    return 1
  }
  if [ -z "$actual" ]; then
    echo "  $key is empty" >&2
    return 1
  fi
}

check_executable() {
  local exe_name exe_path
  exe_name="$(plist_raw CFBundleExecutable)" || return 1
  exe_path="$APP/Contents/MacOS/$exe_name"
  if [ ! -x "$exe_path" ]; then
    echo "  executable missing or not executable: $exe_path" >&2
    return 1
  fi
}

check_icns_valid() {
  local icns="$APP/Contents/Resources/icon.icns"
  if [ ! -f "$icns" ]; then
    echo "  icon missing: $icns" >&2
    return 1
  fi
  local sips_out file_out
  sips_out="$(sips -g format "$icns" 2>&1)" || {
    echo "  sips failed on $icns: $sips_out" >&2
    return 1
  }
  if ! printf '%s\n' "$sips_out" | grep -Eq '^[[:space:]]*format:[[:space:]]*icns[[:space:]]*$'; then
    echo "  sips did not report icns format: $sips_out" >&2
    return 1
  fi
  file_out="$(file -b "$icns" 2>&1)" || return 1
  if ! printf '%s\n' "$file_out" | grep -qi 'icon'; then
    echo "  file did not recognize $icns as an icon: $file_out" >&2
    return 1
  fi
}

check_document_type_icons() {
  local count i type_name icon_file ok=0
  count="$(plist_raw CFBundleDocumentTypes)" || {
    echo "  CFBundleDocumentTypes missing" >&2
    return 1
  }
  if ! [[ "$count" =~ ^[0-9]+$ ]] || [ "$count" -lt 1 ]; then
    echo "  CFBundleDocumentTypes is empty or not an array (got: $count)" >&2
    return 1
  fi
  for ((i = 0; i < count; i++)); do
    type_name="$(plist_raw "CFBundleDocumentTypes.${i}.CFBundleTypeName" || printf '#%d' "$i")"
    icon_file="$(plist_raw "CFBundleDocumentTypes.${i}.CFBundleTypeIconFile" || true)"
    if [ "$icon_file" != "icon.icns" ]; then
      echo "  CFBundleDocumentTypes[$i] ($type_name): CFBundleTypeIconFile expected 'icon.icns', got '${icon_file:-<missing>}'" >&2
      ok=1
    elif [ ! -f "$APP/Contents/Resources/$icon_file" ]; then
      echo "  CFBundleDocumentTypes[$i] ($type_name): icon file missing in Resources: $icon_file" >&2
      ok=1
    fi
  done
  return "$ok"
}

check_codesign() {
  local out
  if ! out="$(codesign --verify --strict --verbose=2 "$APP" 2>&1)"; then
    printf '  %s\n' "$out" >&2
    return 1
  fi
}

check "bundle directory exists ($APP)" test -d "$APP"
check "Info.plist exists" test -f "$PLIST"
check "Info.plist passes plutil -lint" plutil -lint "$PLIST"
check "CFBundleName is Zyplus" check_plist_eq CFBundleName "Zyplus"
check "CFBundleDisplayName is Zyplus" check_plist_eq CFBundleDisplayName "Zyplus"
check "CFBundleExecutable is zyplus-gpui" check_plist_eq CFBundleExecutable "zyplus-gpui"
check "Contents/MacOS/zyplus-gpui exists and is executable" check_executable
check "CFBundleIconFile is icon.icns" check_plist_eq CFBundleIconFile "icon.icns"
check "Contents/Resources/icon.icns exists and is valid icns" check_icns_valid
check "CFBundleDocumentTypes entries all carry CFBundleTypeIconFile=icon.icns" check_document_type_icons
check "NSHumanReadableCopyright is non-empty" check_plist_nonempty NSHumanReadableCopyright
check "codesign --verify --strict passes" check_codesign

printf 'Summary: %d passed, %d failed\n' "$PASS_COUNT" "$FAIL_COUNT"
[ "$FAIL_COUNT" -eq 0 ]
