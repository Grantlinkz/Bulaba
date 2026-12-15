# Bulaba (`profile-gated-assistant`) — Architecture Blueprint

## 1. Hexagonal 4-Layer Architecture

Bulaba is a Rust Modular Monolith structured around **Hexagonal Architecture (Ports & Adapters)**, keeping `crates/core-domain` 100% OS- and hardware-agnostic:

```mermaid
flowchart LR
    subgraph L1["Layer 1: Hosts & IPC (Tauri v2)"]
        A["build-target-a<br/>(profile-a-auto-capable)"]
        B["build-target-b<br/>(Read-Only Companion)"]
    end

    subgraph L2["Layer 2: Pure Core Domain (crates/core-domain)"]
        FSM["SessionFsm<br/>Idle -> Capturing -> Inferring<br/>-> Presenting.Manual | Auto<br/>-> Containment.Aborting"]
        BUF["Bounded Media Buffers<br/>4-Frame Video Ring + 10s Audio FIFO<br/>(AudioGapMarker, ±250ms Aligner)"]
        POL["ExecutionPolicyGate<br/>15-25 char chunking, TokenVerifier"]
    end

    subgraph L3["Layer 3: Ports"]
        SP["ScreenPort / AudioPort"]
        IP["InferencePort"]
        INP["InputPort<br/>(cfg profile-a-auto-capable ONLY)"]
    end

    subgraph L4["Layer 4: Adapters & AI Router"]
        WIN["adapters-windows<br/>DXGI, WASAPI, Overlay, UIA/SendInput"]
        TAP["adapters-hardware-tap<br/>USB 3.0 UVC/UAC + EDID Status"]
        AIR["ai-router<br/>Local (127.0.0.1) & Opt-In Cloud<br/>deny_unknown_fields + Delimiters"]
    end

    A --> FSM
    B --> FSM
    FSM --> BUF
    FSM --> POL
    FSM --> SP
    FSM --> IP
    POL -. "Target A Only" .-> INP
    SP --> WIN
    SP --> TAP
    IP --> AIR
    INP -. "Target A Only" .-> WIN
```

---

## 2. Compile-Time `InputPort` Exclusion in Target B

- `crates/core-domain/src/ports/mod.rs` gates `InputPort` behind `#[cfg(feature = "profile-a-auto-capable")]`.
- `crates/build-target-a/Cargo.toml` enables `profile-a-auto-capable` and links `adapters-windows`.
- `crates/build-target-b/Cargo.toml` omits `profile-a-auto-capable`, never depends on `adapters-windows`, and links only `adapters-hardware-tap`.
- CI enforces this boundary with `scripts/verify-binary-symbols.sh`, which inspects `target/release/build-target-b.exe` (`llvm-nm` + `llvm-readobj` / `nm` / `dumpbin`) and fails closed if any OS input symbol (`SendInput`, `keybd_event`, `mouse_event`, `SetWindowsHookEx`, `CGEventPost`, `uinput`) is present, while permitting standard TLS/HTTP symbols for Cloud Mode.

---

## 3. Win32 `WM_NCHITTEST` / `GetCursorPos` Hit-Testing Flow (Target A)

To ensure interactive overlay controls remain clickable while transparent regions pass clicks through to Chrome/Zoom/Teams with **zero focus loss** (`document.hidden`, `visibilitychange`, `window.onblur` = 0):

1. **Non-Activating Topmost Window**: Host window created with `WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_LAYERED` and `WM_MOUSEACTIVATE` returning `MA_NOACTIVATE` (`3`).
2. **Interactive Rect Synchronization**: `ui/target-a-overlay` reports `[data-interactive="true"]` bounding rects via `update_overlay_interactive_rects(rects)`.
3. **Hit-Test & Cross-Process WebView2 Sync**:
   - `OverlayClickThroughController::evaluate_cursor_with_scale(client_x, client_y, css_to_device_scale)` checks whether the physical cursor lies inside any scaled `InteractiveRect`.
   - Over an interactive control: returns `HTCLIENT` (`1`) and clears `WS_EX_TRANSPARENT` on the host and WebView2 child HWNDs (`Chrome_WidgetWin_*`, `Intermediate D3D Window`).
   - Outside interactive controls: returns `HTTRANSPARENT` (`-1`) and sets `WS_EX_TRANSPARENT` (idempotently via `compute_updated_ex_style`) so clicks pass directly to the underlying application without activating the overlay.

---

## 4. Post-v1 macOS Adapter Extension Spec (Deferred to v2)

Target A is locked to Windows 10/11 in v1. In v2, a new `crates/adapters-macos` crate can implement `core-domain` ports without modifying `core-domain`:
- **Overlay & Capture**: `NSWindow.sharingType` (`NSWindowSharingNone` advisory flag) + ScreenCaptureKit (`ScreenPort`).
- **Audio Loopback**: BlackHole / CoreAudio virtual audio tap (`AudioPort`).
- **Input (Gated Profile A)**: `CGEventPost` behind `AXIsProcessTrusted()` (`InputPort`), strictly excluded from `build-target-b`.
