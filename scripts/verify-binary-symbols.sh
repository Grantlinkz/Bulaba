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

FORBIDDEN_REGEX='(SendInput|keybd_event|mouse_event|SetWindowsHookEx[AW]?|CGEventPost|uinput)'

INSPECT_TOOL=""
SYMBOL_OUTPUT=""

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
  SYMBOL_OUTPUT="${NM_OUT}"$'\n'"${IMP_OUT}"
elif command -v nm >/dev/null 2>&1; then
  INSPECT_TOOL="nm"
  SYMBOL_OUTPUT="$(run_inspector nm "$BINARY_PATH")"
  if IMPORT_TOOL="$(find_llvm_import_tool)"; then
    if [[ "$IMPORT_TOOL" == llvm-readobj* ]]; then
      IMP_OUT="$(run_inspector "$IMPORT_TOOL" --coff-imports "$BINARY_PATH")"
    else
      IMP_OUT="$(run_inspector "$IMPORT_TOOL" -p "$BINARY_PATH")"
    fi
    SYMBOL_OUTPUT="${SYMBOL_OUTPUT}"$'\n'"${IMP_OUT}"
  elif command -v objdump >/dev/null 2>&1; then
    IMP_OUT="$(run_inspector objdump -p "$BINARY_PATH")"
    SYMBOL_OUTPUT="${SYMBOL_OUTPUT}"$'\n'"${IMP_OUT}"
  fi
elif command -v dumpbin >/dev/null 2>&1; then
  INSPECT_TOOL="dumpbin"
  SYMBOL_OUTPUT="$(run_inspector dumpbin /IMPORTS /SYMBOLS "$BINARY_PATH")"
elif command -v dumpbin.exe >/dev/null 2>&1; then
  INSPECT_TOOL="dumpbin.exe"
  SYMBOL_OUTPUT="$(run_inspector dumpbin.exe /IMPORTS /SYMBOLS "$BINARY_PATH")"
else
  echo "ERROR: No symbol inspection tool found (probed llvm-nm, llvm-nm.exe, nm, dumpbin). Failing closed." >&2
  exit 1
fi

echo "Auditing '$BINARY_PATH' using '$INSPECT_TOOL' (TLS/HTTP symbols permitted; OS input symbols forbidden)..."

set +e
MATCHES="$(printf '%s\n' "$SYMBOL_OUTPUT" | grep -E "$FORBIDDEN_REGEX")"
GREP_STATUS=$?
set -e

if [ "$GREP_STATUS" -eq 0 ]; then
  echo "ERROR: Forbidden OS input-injection symbol(s) detected in '$BINARY_PATH':" >&2
  printf '%s\n' "$MATCHES" >&2
  exit 1
elif [ "$GREP_STATUS" -gt 1 ]; then
  echo "ERROR: Symbol filter (grep) failed with exit status $GREP_STATUS (fail-closed)." >&2
  exit 1
fi

echo "PASS: Zero forbidden OS input-injection symbols found in '$BINARY_PATH'."
