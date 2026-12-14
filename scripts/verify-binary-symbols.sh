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

if command -v llvm-nm >/dev/null 2>&1; then
  INSPECT_TOOL="llvm-nm"
  SYMBOL_OUTPUT="$(llvm-nm "$BINARY_PATH" 2>&1 || true)"
elif command -v llvm-nm.exe >/dev/null 2>&1; then
  INSPECT_TOOL="llvm-nm.exe"
  SYMBOL_OUTPUT="$(llvm-nm.exe "$BINARY_PATH" 2>&1 || true)"
elif command -v nm >/dev/null 2>&1; then
  INSPECT_TOOL="nm"
  SYMBOL_OUTPUT="$(nm "$BINARY_PATH" 2>&1 || true)"
elif command -v dumpbin >/dev/null 2>&1; then
  INSPECT_TOOL="dumpbin"
  SYMBOL_OUTPUT="$(dumpbin /IMPORTS /SYMBOLS "$BINARY_PATH" 2>&1 || true)"
elif command -v dumpbin.exe >/dev/null 2>&1; then
  INSPECT_TOOL="dumpbin.exe"
  SYMBOL_OUTPUT="$(dumpbin.exe /IMPORTS /SYMBOLS "$BINARY_PATH" 2>&1 || true)"
else
  echo "ERROR: No symbol inspection tool found (probed llvm-nm, llvm-nm.exe, nm, dumpbin). Failing closed." >&2
  exit 1
fi

echo "Auditing '$BINARY_PATH' using '$INSPECT_TOOL' (TLS/HTTP symbols permitted; OS input symbols forbidden)..."

MATCHES="$(printf '%s\n' "$SYMBOL_OUTPUT" | grep -E "$FORBIDDEN_REGEX" || true)"
if [ -n "$MATCHES" ]; then
  echo "ERROR: Forbidden OS input-injection symbol(s) detected in '$BINARY_PATH':" >&2
  printf '%s\n' "$MATCHES" >&2
  exit 1
fi

echo "PASS: Zero forbidden OS input-injection symbols found in '$BINARY_PATH'."
