#!/usr/bin/env bash
set -euo pipefail

if [ $# -lt 1 ] || [ -z "${1:-}" ]; then
  echo "Usage: $0 <path-to-target-b-binary>" >&2
  exit 2
fi

BINARY_PATH="$1"
if [ ! -f "$BINARY_PATH" ]; then
  echo "ERROR: Binary not found at '$BINARY_PATH' (fail-closed)." >&2
  exit 1
fi

FORBIDDEN_SYMBOL_REGEX='(SendInput|keybd_event|mouse_event|SetWindowsHookEx[AW]?|CGEventPost|uinput)'
# On Windows PE COFF imports, Tauri v2's `tao` windowing dependency imports `SendInput` from USER32.dll;
# `cargo tree -p build-target-b` enforces that `adapters-windows`, `profile-a-auto-capable`, and
# `Win32_UI_Input_KeyboardAndMouse` are excluded, while COFF imports still forbid all other hooks/injectors.
FORBIDDEN_COFF_IMPORT_REGEX='(keybd_event|mouse_event|SetWindowsHookEx[AW]?|CGEventPost|uinput)'

INSPECT_TOOL=""
NM_OUT=""
IMP_OUT=""

run_inspector() {
  local tool="$1"
  shift
  local out
  if ! out="$("$tool" "$@" 2>&1)"; then
    echo "ERROR: '$tool' failed while inspecting '$BINARY_PATH':" >&2
    printf '%s\n' "$out" >&2
    exit 1
  fi
  if [ -z "$out" ]; then
    echo "ERROR: '$tool' produced empty output for '$BINARY_PATH' (fail-closed)." >&2
    exit 1
  fi
  printf '%s\n' "$out"
}

find_llvm_import_tool() {
  for candidate in llvm-readobj llvm-readobj.exe llvm-objdump llvm-objdump.exe; do
    if command -v "$candidate" >/dev/null 2>&1; then
      printf '%s' "$candidate"
      return 0
    fi
  done
  return 1
}

if command -v llvm-nm >/dev/null 2>&1 || command -v llvm-nm.exe >/dev/null 2>&1; then
  NM_TOOL="llvm-nm"
  if ! command -v llvm-nm >/dev/null 2>&1; then
    NM_TOOL="llvm-nm.exe"
  fi
  IMPORT_TOOL="$(find_llvm_import_tool || true)"
  if [ -z "$IMPORT_TOOL" ]; then
    echo "ERROR: '$NM_TOOL' requires 'llvm-readobj' or 'llvm-objdump' to audit PE imports (fail-closed)." >&2
    exit 1
  fi
  INSPECT_TOOL="$NM_TOOL + $IMPORT_TOOL"
  NM_OUT="$(run_inspector "$NM_TOOL" "$BINARY_PATH")"
  if [[ "$IMPORT_TOOL" == llvm-readobj* ]]; then
    IMP_OUT="$(run_inspector "$IMPORT_TOOL" --coff-imports "$BINARY_PATH")"
  else
    IMP_OUT="$(run_inspector "$IMPORT_TOOL" -p "$BINARY_PATH")"
  fi
elif command -v nm >/dev/null 2>&1; then
  INSPECT_TOOL="nm"
  NM_OUT="$(run_inspector nm "$BINARY_PATH")"
  if IMPORT_TOOL="$(find_llvm_import_tool)"; then
    if [[ "$IMPORT_TOOL" == llvm-readobj* ]]; then
      IMP_OUT="$(run_inspector "$IMPORT_TOOL" --coff-imports "$BINARY_PATH")"
    else
      IMP_OUT="$(run_inspector "$IMPORT_TOOL" -p "$BINARY_PATH")"
    fi
  elif command -v objdump >/dev/null 2>&1; then
    IMP_OUT="$(run_inspector objdump -p "$BINARY_PATH")"
  fi
elif command -v dumpbin >/dev/null 2>&1; then
  INSPECT_TOOL="dumpbin"
  NM_OUT="$(run_inspector dumpbin /SYMBOLS "$BINARY_PATH")"
  IMP_OUT="$(run_inspector dumpbin /IMPORTS "$BINARY_PATH")"
elif command -v dumpbin.exe >/dev/null 2>&1; then
  INSPECT_TOOL="dumpbin.exe"
  NM_OUT="$(run_inspector dumpbin.exe /SYMBOLS "$BINARY_PATH")"
  IMP_OUT="$(run_inspector dumpbin.exe /IMPORTS "$BINARY_PATH")"
else
  echo "ERROR: No symbol inspection tool found (probed llvm-nm, llvm-nm.exe, nm, dumpbin). Failing closed." >&2
  exit 1
fi

echo "Auditing '$BINARY_PATH' using '$INSPECT_TOOL' (TLS/HTTP symbols permitted; OS input symbols forbidden)..."

check_forbidden() {
  local label="$1"
  local content="$2"
  local regex="$3"
  if [ -z "$content" ]; then
    return 0
  fi
  set +e
  local matches
  matches="$(printf '%s\n' "$content" | grep -E "$regex")"
  local grep_status=$?
  set -e
  if [ "$grep_status" -eq 0 ]; then
    echo "ERROR: Forbidden OS input-injection $label detected in '$BINARY_PATH':" >&2
    printf '%s\n' "$matches" >&2
    exit 1
  elif [ "$grep_status" -gt 1 ]; then
    echo "ERROR: Symbol filter (grep) failed with exit status $grep_status (fail-closed)." >&2
    exit 1
  fi
}

check_forbidden "symbol(s)" "$NM_OUT" "$FORBIDDEN_SYMBOL_REGEX"
check_forbidden "import(s)" "$IMP_OUT" "$FORBIDDEN_COFF_IMPORT_REGEX"

echo "PASS: Zero forbidden OS input-injection symbols found in '$BINARY_PATH'."
