// target-a-overlay/src/overlayController.test.ts
import assert from "node:assert/strict";
import { describe, it } from "node:test";

// target-a-overlay/src/ipc.ts
function createTauriTransport() {
  return {
    async invoke(cmd, args) {
      const win = globalThis;
      const fn = win.__TAURI_INTERNALS__?.invoke;
      if (!fn) {
        throw new Error(`Tauri IPC unavailable for command: ${cmd}`);
      }
      return fn(cmd, args);
    }
  };
}
var TargetAIpcClient = class {
  transport;
  constructor(transport = createTauriTransport()) {
    this.transport = transport;
  }
  getSessionState() {
    return this.transport.invoke("get_session_state");
  }
  grantCaptureConsent(accepted) {
    return this.transport.invoke("grant_capture_consent", { accepted });
  }
  setAiMode(mode, consentConfirmed) {
    return this.transport.invoke("set_ai_mode", {
      mode,
      consentConfirmed
    });
  }
  triggerCapture() {
    return this.transport.invoke("trigger_capture");
  }
  panicAbort() {
    return this.transport.invoke("panic_abort");
  }
  issueCapabilityToken(targetHwndAllowlist) {
    return this.transport.invoke("issue_capability_token", {
      targetHwndAllowlist
    });
  }
  enableAutoMode(capabilityToken, targetHwndAllowlist) {
    return this.transport.invoke("enable_auto_mode", {
      capabilityToken,
      targetHwndAllowlist
    });
  }
  updateOverlayInteractiveRects(rects) {
    return this.transport.invoke("update_overlay_interactive_rects", { rects });
  }
  listTargetWindows() {
    return this.transport.invoke("list_target_windows");
  }
  getForegroundHwnd() {
    return this.transport.invoke("get_foreground_hwnd");
  }
  executeAutoAction(action) {
    return this.transport.invoke("execute_auto_action", { action });
  }
};

// shared/src/components.ts
function escapeHtml(raw) {
  return raw.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;").replaceAll('"', "&quot;").replaceAll("'", "&#39;");
}
function renderCaptureConsentGate(consentGranted) {
  if (consentGranted) {
    return `<section class="interactive-panel" data-interactive="true" data-role="consent-status">
      <span>Capture Consent: Granted</span>
      <button type="button" data-action="revoke-consent">Revoke Consent</button>
    </section>`;
  }
  return `<section class="interactive-panel" data-interactive="true" data-role="consent-gate">
    <h3>Recording &amp; Screen Capture Consent</h3>
    <p>Explicit all-party consent is required before audio/screen capture or VAD begins.</p>
    <button type="button" data-action="grant-consent">Grant Capture Consent</button>
  </section>`;
}
function renderAiModeSwitcher(activeMode, cloudConsentGranted) {
  const localActive = activeMode === "local" ? 'aria-pressed="true"' : "";
  const cloudActive = activeMode === "cloud" ? 'aria-pressed="true"' : "";
  const cloudLabel = cloudConsentGranted ? "Cloud (Consented)" : "Cloud (Opt-In Required)";
  return `<section class="interactive-panel" data-interactive="true" data-role="ai-mode-switcher">
    <span>AI Mode: <strong>${escapeHtml(activeMode.toUpperCase())}</strong></span>
    <button type="button" data-action="mode-local" ${localActive}>Local (127.0.0.1)</button>
    <button type="button" data-action="mode-cloud" ${cloudActive}>${escapeHtml(cloudLabel)}</button>
  </section>`;
}
function renderCodeBlock(code, language = "text") {
  return `<pre class="bulaba-code-block" data-lang="${escapeHtml(language)}"><code>${escapeHtml(code)}</code></pre>`;
}
function renderTalkingPointCards(suggestion) {
  const items = suggestion.talking_points.map((point) => {
    if (point.startsWith("```") && point.endsWith("```") && point.length >= 6) {
      const body = point.slice(3, -3).trim();
      return `<li>${renderCodeBlock(body)}</li>`;
    }
    return `<li>${escapeHtml(point)}</li>`;
  }).join("");
  const actionNote = suggestion.proposed_action ? `<div class="proposed-action">Proposed: ${escapeHtml(suggestion.proposed_action.action_type)} &rarr; ${escapeHtml(suggestion.proposed_action.target_hint)}</div>` : "";
  return `<article class="interactive-panel" data-interactive="true" data-suggestion-id="${escapeHtml(suggestion.suggestion_id)}">
    <header>
      <strong>Suggestion (${escapeHtml(suggestion.mode)})</strong>
      <span>Confidence: ${(suggestion.confidence * 100).toFixed(0)}%</span>
    </header>
    <ul>${items}</ul>
    ${actionNote}
  </article>`;
}

// shared/src/logger.ts
var REDACTED_KEYS = /* @__PURE__ */ new Set([
  "authorization",
  "api_key",
  "capability_token",
  "secret_key",
  "password",
  "raw_transcript"
]);
var StructuredLogger = class {
  entries = [];
  maxEntries;
  constructor(maxEntries = 100) {
    this.maxEntries = Math.max(1, maxEntries);
  }
  log(level, event, fields = {}) {
    const sanitized = {};
    for (const [key, value] of Object.entries(fields)) {
      if (REDACTED_KEYS.has(key.toLowerCase())) {
        sanitized[key] = "<redacted>";
      } else {
        sanitized[key] = value;
      }
    }
    const entry = {
      timestamp_ms: Date.now(),
      level,
      event,
      fields: sanitized
    };
    if (this.entries.length >= this.maxEntries) {
      this.entries.shift();
    }
    this.entries.push(entry);
    return entry;
  }
  recent() {
    return this.entries;
  }
};

// target-a-overlay/src/overlayController.ts
function collectInteractiveRects(elements, offsetX = 0, offsetY = 0) {
  const rects = [];
  for (const el of elements) {
    const r = el.getBoundingClientRect();
    const width = Math.round(r.width);
    const height = Math.round(r.height);
    if (width > 0 && height > 0) {
      rects.push({
        x: Math.round(r.left + offsetX),
        y: Math.round(r.top + offsetY),
        width,
        height
      });
    }
  }
  return rects;
}
function formatAbortReason(reason) {
  switch (reason) {
    case "panic_hotkey":
      return "Panic Hotkey (Ctrl+Shift+Esc) \u2014 reverted to Presenting.Manual";
    case "hwnd_mismatch":
      return "Foreground HWND Mismatch \u2014 input aborted with zero chars leaked";
    case "invalid_token":
      return "Capability Token Invalid/Expired \u2014 reverted to Presenting.Manual";
    case "schema_fail":
      return "AI Output Schema Violation \u2014 fail-closed to Presenting.Manual";
    default:
      return reason;
  }
}
function renderOverlayHtml(snapshot, suggestion, avSync, targetWindows = [], selectedHwnd = null) {
  const autoReady = snapshot.os_input_permission_ready && selectedHwnd !== null;
  const autoDisabled = !autoReady ? "disabled" : "";
  const autoTitle = !snapshot.os_input_permission_ready ? "Presenting.Auto requires Windows OS input preflight" : selectedHwnd === null ? "Select an allowlisted target HWND first" : "Enable gated Presenting.Auto";
  const syncLine = avSync ? `A/V Sync: ${escapeHtml(avSync.status)} (${avSync.drift_ms} ms)` : "A/V Sync: waiting";
  const abortBanner = snapshot.abort_reason ? `<section class="interactive-panel" data-interactive="true" data-role="containment-banner" data-abort-reason="${escapeHtml(snapshot.abort_reason)}">
        <strong>Containment:</strong> ${escapeHtml(formatAbortReason(snapshot.abort_reason))}
      </section>` : "";
  const windowOptions = targetWindows.map((win) => {
    const selected = win.hwnd === selectedHwnd ? "selected" : "";
    return `<option value="${win.hwnd}" ${selected}>${escapeHtml(win.title)} (HWND ${win.hwnd})</option>`;
  }).join("");
  const allowlistPicker = snapshot.os_input_permission_ready ? `<section class="interactive-panel" data-interactive="true" data-role="hwnd-allowlist">
        <label>Target HWND:
          <select data-action="select-target-hwnd">
            <option value="">-- Select Target Window --</option>
            ${windowOptions}
          </select>
        </label>
        <button type="button" data-action="refresh-windows">Refresh</button>
      </section>` : "";
  const suggestionHtml = suggestion ? renderTalkingPointCards(suggestion) : `<section class="interactive-panel" data-interactive="true" data-role="empty-card">
        <span>No active suggestion yet.</span>
      </section>`;
  return `
    <section class="interactive-panel" data-interactive="true" data-role="overlay-header">
      <div><strong>Bulaba Target A</strong> &middot; State: <span>${escapeHtml(snapshot.state)}</span></div>
      <div>${syncLine}</div>
      <div style="display:flex;gap:6px;margin-top:8px;">
        <button type="button" data-action="trigger-capture" ${snapshot.capture_consent_granted ? "" : "disabled"}>Capture</button>
        <button type="button" data-action="toggle-auto" ${autoDisabled} title="${escapeHtml(autoTitle)}">Auto (Gated)</button>
        <button type="button" class="panic" data-action="panic-abort">Panic Abort</button>
      </div>
    </section>
    ${abortBanner}
    ${allowlistPicker}
    ${renderCaptureConsentGate(snapshot.capture_consent_granted)}
    ${renderAiModeSwitcher(snapshot.ai_mode, snapshot.cloud_consent_granted)}
    ${suggestionHtml}
  `;
}
var OverlayAppController = class {
  snapshot = {
    session_id: "boot",
    state: "Idle",
    ai_mode: "local",
    capture_consent_granted: false,
    cloud_consent_granted: false,
    os_input_permission_ready: false,
    abort_reason: null
  };
  suggestion = null;
  avSync = null;
  targetWindows = [];
  selectedHwnd = null;
  ipc;
  logger = new StructuredLogger();
  constructor(ipc) {
    this.ipc = ipc;
  }
  getState() {
    return this.snapshot;
  }
  getTargetWindows() {
    return this.targetWindows;
  }
  getSelectedHwnd() {
    return this.selectedHwnd;
  }
  selectTargetHwnd(hwnd) {
    this.selectedHwnd = hwnd;
  }
  async refreshState() {
    this.snapshot = await this.ipc.getSessionState();
    return this.snapshot;
  }
  async refreshTargetWindows() {
    this.targetWindows = await this.ipc.listTargetWindows();
    if (this.selectedHwnd !== null && !this.targetWindows.some((w) => w.hwnd === this.selectedHwnd)) {
      this.selectedHwnd = null;
    }
    return this.targetWindows;
  }
  async enableAutoMode() {
    if (!this.snapshot.os_input_permission_ready) {
      throw new Error("OS input permission preflight is not ready");
    }
    if (this.selectedHwnd === null) {
      throw new Error("Target HWND must be selected before enabling Presenting.Auto");
    }
    const allowlist = [this.selectedHwnd];
    const issued = await this.ipc.issueCapabilityToken(allowlist);
    this.snapshot = await this.ipc.enableAutoMode(issued.capability_token, allowlist);
    this.logger.log("info", "auto_mode_enabled", {
      allowlist_len: allowlist.length,
      expires_at_ms: issued.expires_at_ms
    });
    return this.snapshot;
  }
  async executeAutoAction(action) {
    this.snapshot = await this.ipc.executeAutoAction(action);
    return this.snapshot;
  }
  async setConsent(accepted) {
    this.snapshot = await this.ipc.grantCaptureConsent(accepted);
    this.logger.log("info", "capture_consent_updated", { accepted });
    return this.snapshot;
  }
  async switchAiMode(mode, consentConfirmed) {
    this.snapshot = await this.ipc.setAiMode(mode, consentConfirmed);
    this.logger.log("info", "ai_mode_updated", { mode });
    return this.snapshot;
  }
  async triggerCapture() {
    this.snapshot = await this.ipc.triggerCapture();
    return this.snapshot;
  }
  async panicAbort() {
    const res = await this.ipc.panicAbort();
    this.snapshot = res.snapshot;
    this.logger.log("warn", "panic_abort_invoked", {
      latency_ms: res.panic_abort_latency_ms,
      buffers_purged: res.buffers_purged
    });
    return this.snapshot;
  }
  onSuggestionReady(suggestion) {
    this.suggestion = suggestion;
  }
  onAvSyncStatus(event) {
    this.avSync = event;
  }
  async syncInteractiveRects(elements, offsetX = 0, offsetY = 0) {
    const rects = collectInteractiveRects(elements, offsetX, offsetY);
    await this.ipc.updateOverlayInteractiveRects(rects);
    return rects;
  }
  render() {
    return renderOverlayHtml(
      this.snapshot,
      this.suggestion,
      this.avSync,
      this.targetWindows,
      this.selectedHwnd
    );
  }
};

// target-a-overlay/src/overlayController.test.ts
describe("OverlayAppController", () => {
  it("collects positive interactive bounding rects for click-through controller", async () => {
    const calls = [];
    const transport = {
      async invoke(cmd, args) {
        calls.push({ cmd, args });
        if (cmd === "get_session_state") {
          return {
            session_id: "s-1",
            state: "Idle",
            ai_mode: "local",
            capture_consent_granted: false,
            cloud_consent_granted: false,
            os_input_permission_ready: false,
            abort_reason: null
          };
        }
        return void 0;
      }
    };
    const controller = new OverlayAppController(new TargetAIpcClient(transport));
    await controller.refreshState();
    const rects = await controller.syncInteractiveRects(
      [
        { getBoundingClientRect: () => ({ left: 10.4, top: 20.2, width: 120, height: 40 }) },
        { getBoundingClientRect: () => ({ left: 0, top: 0, width: 0, height: 10 }) }
      ],
      100,
      50
    );
    assert.deepEqual(rects, [{ x: 110, y: 70, width: 120, height: 40 }]);
    assert.deepEqual(calls[1], {
      cmd: "update_overlay_interactive_rects",
      args: { rects: [{ x: 110, y: 70, width: 120, height: 40 }] }
    });
  });
  it("keeps Auto toggle disabled when os_input_permission_ready is false", () => {
    const controller = new OverlayAppController(
      new TargetAIpcClient({
        async invoke() {
          return void 0;
        }
      })
    );
    const html = controller.render();
    assert.ok(html.includes('data-action="toggle-auto" disabled'));
    assert.ok(html.includes('data-action="panic-abort"'));
  });
  it("enables gated Auto mode with allowlisted HWND and surfaces containment abort reasons", async () => {
    const calls = [];
    let currentAbortReason = null;
    let currentState = "Presenting.Manual";
    const transport = {
      async invoke(cmd, args) {
        calls.push({ cmd, args });
        if (cmd === "get_session_state") {
          return {
            session_id: "s-auto",
            state: currentState,
            ai_mode: "local",
            capture_consent_granted: true,
            cloud_consent_granted: false,
            os_input_permission_ready: true,
            abort_reason: currentAbortReason
          };
        }
        if (cmd === "list_target_windows") {
          return [
            {
              hwnd: 4040,
              title: "Browser",
              class_name: "Chrome_WidgetWin_1",
              rect: { left: 0, top: 0, right: 1280, bottom: 720 },
              is_visible: true,
              is_minimized: false
            }
          ];
        }
        if (cmd === "issue_capability_token") {
          return {
            capability_token: "signed-tok-1",
            expires_at_ms: 999999,
            hwnd_allowlist: [4040]
          };
        }
        if (cmd === "enable_auto_mode") {
          currentState = "Presenting.Auto";
          return {
            session_id: "s-auto",
            state: currentState,
            ai_mode: "local",
            capture_consent_granted: true,
            cloud_consent_granted: false,
            os_input_permission_ready: true,
            abort_reason: null
          };
        }
        return void 0;
      }
    };
    const controller = new OverlayAppController(new TargetAIpcClient(transport));
    await controller.refreshState();
    await controller.refreshTargetWindows();
    controller.selectTargetHwnd(4040);
    const htmlReady = controller.render();
    assert.ok(!htmlReady.includes('data-action="toggle-auto" disabled'));
    assert.ok(htmlReady.includes("Browser (HWND 4040)"));
    const autoSnap = await controller.enableAutoMode();
    assert.equal(autoSnap.state, "Presenting.Auto");
    currentState = "Presenting.Manual";
    currentAbortReason = "hwnd_mismatch";
    await controller.refreshState();
    const htmlAbort = controller.render();
    assert.ok(htmlAbort.includes('data-abort-reason="hwnd_mismatch"'));
    assert.ok(htmlAbort.includes("Foreground HWND Mismatch"));
  });
});
