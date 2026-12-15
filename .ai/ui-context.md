# UI Context

## Theme

Dark only — no light mode. The design language is a low-distraction technical workspace tailored to two compile-time isolated Tauri v2 + WebView2 UI targets:

- **Build Target A (`ui/target-a-overlay`)**: Transparent, non-activating Windows 10/11 overlay (`WS_EX_NOACTIVATE` + `HWND_TOPMOST` + dynamic `WS_EX_TRANSPARENT` click-through via `WM_NCHITTEST` / `GetCursorPos`). Non-interactive regions stay transparent and click-through so underlying Chrome, IDE, or video-meeting windows never lose focus (`visibilitychange` / `window.onblur`), while interactive panels use translucent dark slate surfaces.
- **Build Target B (`ui/target-b-companion`)**: Standalone fullscreen read-only companion dashboard on a secondary laptop or tablet ingesting unencrypted desktop HDMI via an EDID-managing splitter and USB 3.0 UVC/UAC capture card. All `Presenting.Auto` and auto-execution UI controls are omitted.

## Colors

Define color tokens as CSS custom properties in shared/target stylesheets rather than scattering hardcoded values across components. Current baseline tokens match `ui/target-a-overlay/index.html`:

| Role              | CSS Variable       | Value                                                          |
| ----------------- | ------------------ | -------------------------------------------------------------- |
| Page background   | `--bg-base`        | `transparent` (Target A overlay) / `#0f172a` (Target B solid)  |
| Surface           | `--bg-surface`     | `rgba(15, 23, 42, 0.88)` (Target A panels) / `#1e293b` (controls) |
| Primary text      | `--text-primary`   | `#f4f6fb` (`#f8fafc` on buttons)                               |
| Muted text        | `--text-muted`     | `#94a3b8`                                                      |
| Primary accent    | `--accent-primary` | `#38bdf8`                                                      |
| Border            | `--border-default` | `rgba(148, 163, 184, 0.35)` (`rgba(148, 163, 184, 0.4)` buttons) |
| Error / Panic     | `--state-error`    | `#991b1b` (fill) / `#ef4444` (border & error text)             |
| Success / Ready   | `--state-success`  | `#22c55e`                                                      |

## Typography

| Role      | Font                                                      | Variable      |
| --------- | --------------------------------------------------------- | ------------- |
| UI text   | `system-ui, -apple-system, Segoe UI, Roboto, sans-serif`  | `--font-sans` |
| Code/mono | `ui-monospace, SFMono-Regular, Menlo, Consolas, monospace` | `--font-mono` |

## Border Radius

| Context                     | Size / Value |
| --------------------------- | ------------ |
| Inline / buttons / badges   | `6px`        |
| Cards / `.interactive-panel` | `10px`      |
| Code blocks / consent gates | `10px`       |

## Component Library & UI Architecture

- **Zero external UI framework**: Lightweight vanilla TypeScript + semantic HTML/CSS (`ui/package.json` has zero runtime dependencies), built and verified via `npm run lint`, `npm run typecheck`, `npm run test`, and `npm run build` in `ui/`.
- **Shared Components (`ui/shared/src/components.ts`)**:
  - `renderCaptureConsentGate` — explicit all-party audio/screen capture consent gate before capture or VAD begins.
  - `renderAiModeSwitcher` — Local (`127.0.0.1` Ollama/LM Studio + local STT) vs. Cloud (explicit opt-in required) mode switcher.
  - `renderTalkingPointCards` & `renderCodeBlock` — structured suggestion cards and `.bulaba-code-block` snippets with mandatory `escapeHtml` sanitization against prompt-injection payloads.
- **Target A (`ui/target-a-overlay`)**:
  - Every interactive element/panel MUST set `data-interactive="true"` so `OverlayAppController.syncInteractiveRects` reports its screen-space bounding boxes to the Win32 `WM_NCHITTEST` / `GetCursorPos` hit-test loop.
  - Defaults to `Presenting.Manual`; `Presenting.Auto` toggle is strictly gated behind UI toggle + OS input permission + valid signed capability token, and always paired with an implemented `Panic Abort` button (global `Ctrl+Shift+Escape` shortcut pending).
- **Target B (`ui/target-b-companion`)**:
  - Reuses `ui/shared/` talking-point cards, code blocks, consent gate, and Local/Cloud switcher in a fullscreen companion layout; **never** renders `Presenting.Auto` toggles, target `HWND` pickers, or OS input controls.

## Layout Patterns

- **Target A Overlay**: Transparent `.overlay-root` flex column (`padding: 12px`, `gap: 10px`) hosting compact `.interactive-panel` cards; all regions outside `[data-interactive="true"]` remain click-through (`WS_EX_TRANSPARENT`).
- **Target B Companion**: Fullscreen multi-panel dashboard for secondary displays (HDMI UVC feed/status + live transcript/talking-point cards + Local/Cloud switcher, zero auto-execution controls).
- **First-Run Consent Gates**: Blocking consent card (`data-role="consent-gate"`) required before audio/screen capture; separate explicit opt-in required before enabling Cloud Mode data egress.
- **Fail-Closed Containment Controls**: High-contrast `button.panic` (`#991b1b` / `#ef4444`) for `< 50 ms` abort to `Presenting.Manual`, plus clear read-only status indicators on `HWND` mismatch or malformed AI JSON fallback.

## Icons

Minimal inline Unicode glyphs (e.g., `&rarr;` for proposed action hints) or lightweight inline stroke-based SVGs (`16x16` inline, `20x20` buttons) with zero external icon package dependencies.
