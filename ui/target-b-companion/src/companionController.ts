import {
  escapeHtml,
  renderAiModeSwitcher,
  renderCaptureConsentGate,
  renderTalkingPointCards,
} from "../../shared/src/components.ts";
import { StructuredLogger } from "../../shared/src/logger.ts";
import type {
  AiMode,
  AssistantSuggestion,
  AvSyncStatusEvent,
  HardwareTapReport,
  SessionStateSnapshot,
} from "../../shared/src/types.ts";
import type { TargetBIpcClient } from "./ipc.ts";

export function renderHardwareTapPanel(report: HardwareTapReport): string {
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

export function renderCompanionDashboardHtml(
  snapshot: SessionStateSnapshot,
  tapReport: HardwareTapReport,
  suggestion: AssistantSuggestion | null,
  avSync: AvSyncStatusEvent | null,
  captureError: string | null = null,
): string {
  const syncLine = avSync
    ? `A/V Sync: ${escapeHtml(avSync.status)} (${avSync.drift_ms} ms)`
    : "A/V Sync: waiting";

  const captureErrorHtml = captureError
    ? `<section class="interactive-panel" data-role="capture-error" role="alert">
        <strong>Capture Rejected:</strong> ${escapeHtml(captureError)}
      </section>`
    : "";

  const suggestionHtml = suggestion
    ? renderTalkingPointCards(suggestion)
    : `<section class="interactive-panel" data-role="empty-card">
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
      ${captureErrorHtml}
      ${renderCaptureConsentGate(snapshot.capture_consent_granted)}
      ${renderAiModeSwitcher(snapshot.ai_mode, snapshot.cloud_consent_granted)}
    </div>
    <div class="companion-main">
      ${suggestionHtml}
    </div>
  `;
}

export class CompanionAppController {
  private snapshot: SessionStateSnapshot = {
    session_id: "boot",
    state: "Idle",
    ai_mode: "local",
    capture_consent_granted: false,
    cloud_consent_granted: false,
    os_input_permission_ready: false,
    abort_reason: null,
  };
  private tapReport: HardwareTapReport = {
    status: "no_signal",
    edid_splitter_locked: false,
    uvc_device_present: false,
    uac_device_present: false,
    consecutive_degraded_frames: 0,
    last_updated_ms: 0,
  };
  private suggestion: AssistantSuggestion | null = null;
  private avSync: AvSyncStatusEvent | null = null;
  private captureError: string | null = null;
  private readonly ipc: TargetBIpcClient;
  readonly logger = new StructuredLogger();

  constructor(ipc: TargetBIpcClient) {
    this.ipc = ipc;
  }

  getState(): SessionStateSnapshot {
    return this.snapshot;
  }

  getHardwareTapReport(): HardwareTapReport {
    return this.tapReport;
  }

  getCaptureError(): string | null {
    return this.captureError;
  }

  async refreshState(): Promise<SessionStateSnapshot> {
    const [snapshot, tapReport] = await Promise.all([
      this.ipc.getSessionState(),
      this.ipc.getHardwareTapStatus(),
    ]);
    this.snapshot = snapshot;
    this.tapReport = tapReport;
    return this.snapshot;
  }

  async refreshHardwareTapStatus(): Promise<HardwareTapReport> {
    this.tapReport = await this.ipc.getHardwareTapStatus();
    return this.tapReport;
  }

  async setConsent(accepted: boolean): Promise<SessionStateSnapshot> {
    this.captureError = null;
    this.snapshot = await this.ipc.grantCaptureConsent(accepted);
    this.logger.log("info", "capture_consent_updated", { accepted });
    return this.snapshot;
  }

  async switchAiMode(mode: AiMode, consentConfirmed: boolean): Promise<SessionStateSnapshot> {
    this.snapshot = await this.ipc.setAiMode(mode, consentConfirmed);
    this.logger.log("info", "ai_mode_updated", {
      mode,
      consent_confirmed: consentConfirmed,
    });
    return this.snapshot;
  }

  async triggerCapture(): Promise<SessionStateSnapshot> {
    this.captureError = null;
    try {
      this.snapshot = await this.ipc.triggerCapture();
      return this.snapshot;
    } catch (err) {
      this.captureError =
        err instanceof Error ? err.message : typeof err === "string" ? err : String(err);
      try {
        await this.refreshState();
      } catch {
        // Best-effort snapshot refresh after rejection; preserve original error.
      }
      throw err;
    }
  }

  async panicAbort(): Promise<SessionStateSnapshot> {
    this.captureError = null;
    const res = await this.ipc.panicAbort();
    this.snapshot = res.snapshot;
    this.suggestion = null;
    this.logger.log("warn", "panic_abort_executed", {
      latency_ms: res.panic_abort_latency_ms,
    });
    return this.snapshot;
  }

  onSuggestionReady(suggestion: AssistantSuggestion): void {
    this.captureError = null;
    this.suggestion = suggestion;
  }

  onAvSyncStatus(avSync: AvSyncStatusEvent): void {
    this.avSync = avSync;
  }

  render(): string {
    return renderCompanionDashboardHtml(
      this.snapshot,
      this.tapReport,
      this.suggestion,
      this.avSync,
      this.captureError,
    );
  }
}
