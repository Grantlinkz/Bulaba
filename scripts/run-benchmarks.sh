#!/usr/bin/env bash
set -euo pipefail

# Bulaba Phase 6 Automated Benchmark & Fault-Injection Runner
# Executes isolated crate suites (matching CI's --exclude / per-crate isolation;
# never unified `cargo test --workspace`).

# Load `.env` overrides if present without overriding already-exported variables.
if [ -f ".env" ]; then
  while IFS= read -r line || [ -n "$line" ]; do
    line="${line%$'\r'}"
    case "$line" in
      ""|\#*) continue ;;
    esac
    line="${line#export }"
    key="${line%%=*}"
    val="${line#*=}"
    key="$(printf '%s' "$key" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//')"
    if [ -n "$key" ] && [ -z "${!key+x}" ]; then
      val="${val#\"}"
      val="${val%\"}"
      val="${val#\'}"
      val="${val%\'}"
      export "$key=$val"
    fi
  done < ".env"
fi

RUN_LIVE="${BULABA_RUN_LIVE_BENCHMARKS:-0}"
if [ "${1:-}" = "--live" ]; then
  RUN_LIVE="1"
fi

if ! command -v cargo >/dev/null 2>&1; then
  echo "ERROR: 'cargo' not found in PATH. Install the Rust toolchain to run benchmarks." >&2
  exit 1
fi

PASS_COUNT=0
FAIL_COUNT=0
SUMMARY_LINES=()

run_suite() {
  local label="$1"
  shift
  echo "=== Running: $label ==="
  if "$@"; then
    PASS_COUNT=$((PASS_COUNT + 1))
    SUMMARY_LINES+=("PASS  | $label")
  else
    FAIL_COUNT=$((FAIL_COUNT + 1))
    SUMMARY_LINES+=("FAIL  | $label")
  fi
  echo ""
}

# 1. Core Domain: ±250 ms A/V sync drift & deterministic FSM invariants
run_suite "Core Domain A/V Sync Drift (±250 ms) & Buffer Property Tests" \
  cargo test -p core-domain --test property_buffers_clock -- --nocapture

run_suite "Core Domain FSM & Containment Invariants" \
  cargo test -p core-domain --test fsm_invariants -- --nocapture

# 2. Adapters Windows: Mixed-DPI (< 3 px), preflight HWND & per-chunk abort
run_suite "Adapters Windows DPI (< 3 px), HWND Preflight & Abort Tests" \
  cargo test -p adapters-windows -- --nocapture

# 3. AI Router: Streaming p50/p95 Latency & Adversarial Fault-Injection
run_suite "AI Router Phase 6 Streaming p50/p95 & Fault-Injection Suite" \
  cargo test -p ai-router --test phase6_benchmarks_and_faults -- --nocapture

run_suite "AI Router Mock Server Contract Suite" \
  cargo test -p ai-router --test contract_mock_server -- --nocapture

# 4. Build Target A (feature-isolated): End-to-End Multi-Threaded Panic Abort (< 50 ms)
run_suite "Build Target A Containment & Multi-Threaded Panic Abort (< 50 ms)" \
  cargo test -p build-target-a -- --nocapture

# 5. Adapters Hardware Tap & Build Target B (feature-isolated): Synthetic HDMI Tap Latency
run_suite "Adapters Hardware Tap (Synthetic UVC/UAC & HDCP) Suite" \
  cargo test -p adapters-hardware-tap -- --nocapture

run_suite "Build Target B Read-Only Companion Suite" \
  cargo test -p build-target-b -- --nocapture

# 6. Optional Live Hardware / Local Ollama / Chrome Focus Telemetry (`#[ignore]`)
if [ "$RUN_LIVE" = "1" ]; then
  run_suite "LIVE: AI Router Local Ollama / Whisper Benchmark" \
    cargo test -p ai-router --test phase6_benchmarks_and_faults live_local_ollama_and_whisper_latency_benchmark -- --ignored --nocapture

  run_suite "LIVE: Windows Chrome Focus & Click-Through Audit" \
    cargo test -p adapters-windows phase6_chrome_focus_and_click_through_audit -- --ignored --nocapture
fi

echo "============================================================"
echo "Bulaba Benchmark & Fault-Injection Summary"
echo "============================================================"
for line in "${SUMMARY_LINES[@]}"; do
  echo "  $line"
done
echo "------------------------------------------------------------"
echo "Passed: $PASS_COUNT | Failed: $FAIL_COUNT"
echo "============================================================"

if [ "$FAIL_COUNT" -gt 0 ]; then
  exit 1
fi
