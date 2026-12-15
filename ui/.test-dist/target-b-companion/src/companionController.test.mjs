// target-b-companion/src/companionController.test.ts
import assert from "node:assert/strict";
import { describe, it } from "node:test";

// target-b-companion/src/ipc.ts
function createTauriTransport() {
  return {
    async invoke(cmd, args) {
      const win = globalThis;
      const fn = win.__TAURI_INTERNALS__?.invoke;
      if (!fn) {
        throw new Error(`Tauri IPC unavailable for command: ${cmd}`);
      }
      return fn(cmd, args);
    },
    async listen(event, handler) {
      const win = globalThis;
      const invoke = win.__TAURI_INTERNALS__?.invoke;
      const transformCallback = win.__TAURI_INTERNALS__?.transformCallback;
      if (!invoke || !transformCallback) {
        return () => {
        };
      }
      const callbackId = transformCallback((ev) => {
        handler(ev.payload);
      });
      const eventId = await invoke("plugin:event|listen", {
        event,
        target: { kind: "Any" },
        handler: callbackId
      });
      return () => {
        void invoke("plugin:event|unlisten", { event, eventId }).catch(() => {
        });
      };
    }
  };
}
var TargetBIpcClient = class {
  transport;
  constructor(transport = createTauriTransport()) {
    this.transport = transport;
  }
  getSessionState() {
    return this.transport.invoke("get_session_state");
  }
  getHardwareTapStatus() {
    return this.transport.invoke("get_hardware_tap_status");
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
  onSuggestionReady(handler) {
    if (!this.transport.listen) {
      return Promise.resolve(() => {
      });
    }
    return this.transport.listen("ai://suggestion-ready", handler);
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

// target-b-companion/src/companionController.ts
function renderHardwareTapPanel(report) {
  const edidLabel = report.edid_splitter_locked ? "Locked" : "Unlocked";
  const uvcLabel = report.uvc_device_present ? "Connected" : "Missing";
  const uacLabel = report.uac_device_present ? "Connected" : "Missing";
  return `
    <section class="interactive-panel" data-role="hardware-tap-status">
      <div>
        <strong>HDMI Hardware Tap</strong>
        <span class="status-badge" data-tap-status="${escapeHtml(report.status)}">${escapeHtml(report.status)}</span>
      </div>
      <div style="margin-top:6px;font-size:13px;">
        EDID Splitter: <strong>${edidLabel}</strong> &middot;
        UVC Video: <strong>${uvcLabel}</strong> &middot;
        UAC Audio: <strong>${uacLabel}</strong>
      </div>
      <div style="margin-top:4px;font-size:12px;opacity:0.8;">
        Degraded/HDCP frames: ${report.consecutive_degraded_frames}
      </div>
    </section>
  `;
}
function renderCompanionDashboardHtml(snapshot, tapReport, suggestion, avSync) {
  const syncLine = avSync ? `A/V Sync: ${escapeHtml(avSync.status)} (${avSync.drift_ms} ms)` : "A/V Sync: waiting";
  const suggestionHtml = suggestion ? renderTalkingPointCards(suggestion) : `<section class="interactive-panel" data-role="empty-card">
        <h3>Read-Only Companion</h3>
        <p>Waiting for HDMI UVC/UAC capture or VAD utterance trigger.</p>
      </section>`;
  return `
    <div class="companion-sidebar">
      <section class="interactive-panel" data-role="companion-header">
        <div>
          <strong>Bulaba Target B (Read-Only Companion)</strong>
        </div>
        <div style="margin-top:4px;font-size:13px;">
          State: <span>${escapeHtml(snapshot.state)}</span> &middot; Mode: <span>Presenting.Manual</span>
        </div>
        <div style="margin-top:4px;font-size:13px;">${syncLine}</div>
        <div style="display:flex;gap:8px;margin-top:10px;">
          <button type="button" data-action="trigger-capture" ${snapshot.capture_consent_granted ? "" : "disabled"}>Capture</button>
          <button type="button" class="panic" data-action="panic-abort">Panic Abort</button>
        </div>
      </section>
      ${renderHardwareTapPanel(tapReport)}
      ${renderCaptureConsentGate(snapshot.capture_consent_granted)}
      ${renderAiModeSwitcher(snapshot.ai_mode, snapshot.cloud_consent_granted)}
    </div>
    <div class="companion-main">
      ${suggestionHtml}
    </div>
  `;
}
var CompanionAppController = class {
  snapshot = {
    session_id: "boot",
    state: "Idle",
    ai_mode: "local",
    capture_consent_granted: false,
    cloud_consent_granted: false,
    os_input_permission_ready: false,
    abort_reason: null
  };
  tapReport = {
    status: "no_signal",
    edid_splitter_locked: false,
    uvc_device_present: false,
    uac_device_present: false,
    consecutive_degraded_frames: 0,
    last_updated_ms: 0
  };
  suggestion = null;
  avSync = null;
  ipc;
  logger = new StructuredLogger();
  constructor(ipc) {
    this.ipc = ipc;
  }
  getState() {
    return this.snapshot;
  }
  getHardwareTapReport() {
    return this.tapReport;
  }
  async refreshState() {
    const [snapshot, tapReport] = await Promise.all([
      this.ipc.getSessionState(),
      this.ipc.getHardwareTapStatus()
    ]);
    this.snapshot = snapshot;
    this.tapReport = tapReport;
    return this.snapshot;
  }
  async refreshHardwareTapStatus() {
    this.tapReport = await this.ipc.getHardwareTapStatus();
    return this.tapReport;
  }
  async setConsent(accepted) {
    this.snapshot = await this.ipc.grantCaptureConsent(accepted);
    this.logger.log("info", "capture_consent_updated", { accepted });
    return this.snapshot;
  }
  async switchAiMode(mode, consentConfirmed) {
    this.snapshot = await this.ipc.setAiMode(mode, consentConfirmed);
    this.logger.log("info", "ai_mode_updated", {
      mode,
      consent_confirmed: consentConfirmed
    });
    return this.snapshot;
  }
  async triggerCapture() {
    this.snapshot = await this.ipc.triggerCapture();
    return this.snapshot;
  }
  async panicAbort() {
    const res = await this.ipc.panicAbort();
    this.snapshot = res.snapshot;
    this.suggestion = null;
    this.logger.log("warn", "panic_abort_executed", {
      latency_ms: res.panic_abort_latency_ms
    });
    return this.snapshot;
  }
  onSuggestionReady(suggestion) {
    this.suggestion = suggestion;
  }
  onAvSyncStatus(avSync) {
    this.avSync = avSync;
  }
  render() {
    return renderCompanionDashboardHtml(
      this.snapshot,
      this.tapReport,
      this.suggestion,
      this.avSync
    );
  }
};

// target-b-companion/src/companionController.test.ts
describe("CompanionAppController (Target B)", () => {
  it("loads session state and hardware tap readiness without auto-execution controls", async () => {
    const calls = [];
    const transport = {
      async invoke(cmd) {
        calls.push(cmd);
        if (cmd === "get_session_state") {
          return {
            session_id: "b-1",
            state: "Idle",
            ai_mode: "local",
            capture_consent_granted: true,
            cloud_consent_granted: false,
            os_input_permission_ready: false,
            abort_reason: null
          };
        }
        if (cmd === "get_hardware_tap_status") {
          return {
            status: "ready",
            edid_splitter_locked: true,
            uvc_device_present: true,
            uac_device_present: true,
            consecutive_degraded_frames: 0,
            last_updated_ms: 42
          };
        }
        return void 0;
      }
    };
    const controller = new CompanionAppController(new TargetBIpcClient(transport));
    await controller.refreshState();
    assert.deepEqual(calls.sort(), ["get_hardware_tap_status", "get_session_state"]);
    const html = controller.render();
    assert.ok(html.includes('data-tap-status="ready"'));
    assert.ok(html.includes("EDID Splitter: <strong>Locked</strong>"));
    assert.ok(html.includes('data-action="panic-abort"'));
    assert.ok(!html.includes("toggle-auto"));
    assert.ok(!html.includes("Presenting.Auto"));
    assert.ok(!html.includes("hwnd_allowlist"));
    assert.ok(!html.includes("capability_token"));
  });
  it("surfaces HDCP black-frame status when HDMI signal is degraded", async () => {
    const controller = new CompanionAppController(
      new TargetBIpcClient({
        async invoke(cmd) {
          if (cmd === "get_hardware_tap_status") {
            return {
              status: "hdcp_black_frame",
              edid_splitter_locked: false,
              uvc_device_present: true,
              uac_device_present: true,
              consecutive_degraded_frames: 3,
              last_updated_ms: 120
            };
          }
          return void 0;
        }
      })
    );
    await controller.refreshHardwareTapStatus();
    const html = controller.render();
    assert.ok(html.includes('data-tap-status="hdcp_black_frame"'));
    assert.ok(html.includes("Degraded/HDCP frames: 3"));
  });
});
