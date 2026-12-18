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
  FsmStateChangedEvent,
  InteractiveRect,
  ProposedAction,
  SessionStateSnapshot,
  TargetWindowInfo,
} from "../../shared/src/types.ts";
import type { TargetAIpcClient } from "./ipc.ts";

export interface RectLike {
  left: number;
  top: number;
  width: number;
  height: number;
}

export interface InteractiveElementLike {
  getBoundingClientRect(): RectLike;
}

export function collectInteractiveRects(
  elements: Iterable<InteractiveElementLike>,
  offsetX = 0,
  offsetY = 0,
): InteractiveRect[] {
  const rects: InteractiveRect[] = [];
  for (const el of elements) {
    const r = el.getBoundingClientRect();
    const width = Math.round(r.width);
    const height = Math.round(r.height);
    if (width > 0 && height > 0) {
      rects.push({
        x: Math.round(r.left + offsetX),
        y: Math.round(r.top + offsetY),
        width,
        height,
      });
    }
  }
  return rects;
}

function formatAbortReason(reason: string): string {
  switch (reason) {
    case "panic_hotkey":
      return "Panic Hotkey (Ctrl+Shift+Esc) — reverted to Presenting.Manual";
    case "hwnd_mismatch":
      return "Foreground HWND Mismatch — input aborted with zero chars leaked";
    case "invalid_token":
      return "Capability Token Invalid/Expired — reverted to Presenting.Manual";
    case "schema_fail":
      return "AI Output Schema Violation — fail-closed to Presenting.Manual";
    default:
      return reason;
  }
}

export function renderOverlayHtml(
  snapshot: SessionStateSnapshot,
  suggestion: AssistantSuggestion | null,
  avSync: AvSyncStatusEvent | null,
  targetWindows: TargetWindowInfo[] = [],
  selectedHwnd: number | null = null,
  authorizedHwnd: number | null = null,
): string {
  const autoReady = snapshot.os_input_permission_ready && selectedHwnd !== null;
  const autoDisabled = !autoReady ? "disabled" : "";
  const autoTitle = !snapshot.os_input_permission_ready
    ? "Presenting.Auto requires Windows OS input preflight"
    : selectedHwnd === null
      ? "Select an allowlisted target HWND first"
      : "Enable gated Presenting.Auto";

  const syncLine = avSync
    ? `A/V Sync: ${escapeHtml(avSync.status)} (${avSync.drift_ms} ms)`
    : "A/V Sync: waiting";

  const abortBanner = snapshot.abort_reason
    ? `<section class="interactive-panel" data-interactive="true" data-role="containment-banner" data-abort-reason="${escapeHtml(snapshot.abort_reason)}">
        <strong>Containment:</strong> ${escapeHtml(formatAbortReason(snapshot.abort_reason))}
      </section>`
    : "";

  const windowOptions = targetWindows
    .map((win) => {
      const selected = win.hwnd === selectedHwnd ? "selected" : "";
      return `<option value="${win.hwnd}" ${selected}>${escapeHtml(win.title)} (HWND ${win.hwnd})</option>`;
    })
    .join("");

  const authorizedLine =
    snapshot.state === "Presenting.Auto" && authorizedHwnd !== null
      ? `<div data-role="authorized-target">Authorized Target: HWND ${authorizedHwnd}</div>`
      : "";

  const allowlistPicker = snapshot.os_input_permission_ready
    ? `<section class="interactive-panel" data-interactive="true" data-role="hwnd-allowlist">
        <label>Target HWND:
          <select data-action="select-target-hwnd">
            <option value="">-- Select Target Window --</option>
            ${windowOptions}
          </select>
        </label>
        <button type="button" data-action="refresh-windows">Refresh</button>
        ${authorizedLine}
      </section>`
    : "";

  const suggestionHtml = suggestion
    ? renderTalkingPointCards(suggestion)
    : `<section class="interactive-panel" data-interactive="true" data-role="empty-card">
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

export class OverlayAppController {
  private snapshot: SessionStateSnapshot = {
    session_id: "boot",
    state: "Idle",
    ai_mode: "local",
    capture_consent_granted: false,
    cloud_consent_granted: false,
    os_input_permission_ready: false,
    abort_reason: null,
  };
  private suggestion: AssistantSuggestion | null = null;
  private avSync: AvSyncStatusEvent | null = null;
  private targetWindows: TargetWindowInfo[] = [];
  private selectedHwnd: number | null = null;
  private authorizedHwnd: number | null = null;
  private pendingAutoHwnd: number | null = null;
  private readonly ipc: TargetAIpcClient;
  readonly logger = new StructuredLogger();

  constructor(ipc: TargetAIpcClient) {
    this.ipc = ipc;
  }

  private applySnapshot(next: SessionStateSnapshot): SessionStateSnapshot {
    if (
      typeof next.revision === "number" &&
      typeof this.snapshot.revision === "number" &&
      next.revision < this.snapshot.revision
    ) {
      return this.snapshot;
    }
    this.snapshot = next;
    if (next.state !== "Presenting.Auto") {
      this.authorizedHwnd = null;
    }
    return this.snapshot;
  }

  getState(): SessionStateSnapshot {
    return this.snapshot;
  }

  getTargetWindows(): TargetWindowInfo[] {
    return this.targetWindows;
  }

  getSelectedHwnd(): number | null {
    return this.selectedHwnd;
  }

  getAuthorizedHwnd(): number | null {
    return this.authorizedHwnd;
  }

  selectTargetHwnd(hwnd: number | null): void {
    if (this.pendingAutoHwnd !== null && hwnd !== this.pendingAutoHwnd) {
      this.pendingAutoHwnd = null;
    }
    this.selectedHwnd = hwnd;
  }

  async refreshState(): Promise<SessionStateSnapshot> {
    const next = await this.ipc.getSessionState();
    return this.applySnapshot(next);
  }

  async refreshTargetWindows(): Promise<TargetWindowInfo[]> {
    this.targetWindows = await this.ipc.listTargetWindows();
    if (
      this.selectedHwnd !== null &&
      !this.targetWindows.some((w) => w.hwnd === this.selectedHwnd)
    ) {
      this.selectTargetHwnd(null);
    }
    return this.targetWindows;
  }

  async enableAutoMode(): Promise<SessionStateSnapshot> {
    if (!this.snapshot.os_input_permission_ready) {
      throw new Error("OS input permission preflight is not ready");
    }
    if (this.selectedHwnd === null) {
      throw new Error("Target HWND must be selected before enabling Presenting.Auto");
    }
    const targetHwnd = this.selectedHwnd;
    this.pendingAutoHwnd = targetHwnd;
    const allowlist = [targetHwnd];
    const issued = await this.ipc.issueCapabilityToken(allowlist);
    if (this.pendingAutoHwnd !== targetHwnd || this.selectedHwnd !== targetHwnd) {
      this.pendingAutoHwnd = null;
      throw new Error("Target HWND selection changed while enabling Presenting.Auto");
    }
    const next = await this.ipc.enableAutoMode(issued.capability_token, allowlist);
    this.pendingAutoHwnd = null;
    const applied = this.applySnapshot(next);
    if (applied.state === "Presenting.Auto") {
      this.authorizedHwnd = targetHwnd;
    }
    this.logger.log("info", "auto_mode_enabled", {
      allowlist_len: allowlist.length,
      expires_at_ms: issued.expires_at_ms,
    });
    return applied;
  }

  async executeAutoAction(action: ProposedAction): Promise<SessionStateSnapshot> {
    const next = await this.ipc.executeAutoAction(action);
    return this.applySnapshot(next);
  }

  async setConsent(accepted: boolean): Promise<SessionStateSnapshot> {
    const next = await this.ipc.grantCaptureConsent(accepted);
    this.logger.log("info", "capture_consent_updated", { accepted });
    return this.applySnapshot(next);
  }

  async switchAiMode(mode: AiMode, consentConfirmed: boolean): Promise<SessionStateSnapshot> {
    const next = await this.ipc.setAiMode(mode, consentConfirmed);
    this.logger.log("info", "ai_mode_updated", { mode });
    return this.applySnapshot(next);
  }

  async triggerCapture(): Promise<SessionStateSnapshot> {
    const next = await this.ipc.triggerCapture();
    return this.applySnapshot(next);
  }

  async panicAbort(): Promise<SessionStateSnapshot> {
    this.pendingAutoHwnd = null;
    const res = await this.ipc.panicAbort();
    const applied = this.applySnapshot(res.snapshot);
    this.logger.log("warn", "panic_abort_invoked", {
      latency_ms: res.panic_abort_latency_ms,
      buffers_purged: res.buffers_purged,
    });
    return applied;
  }

  onStateChanged(event: FsmStateChangedEvent): void {
    this.applySnapshot(event.snapshot);
  }

  onSuggestionReady(suggestion: AssistantSuggestion): void {
    this.suggestion = suggestion;
  }

  onAvSyncStatus(event: AvSyncStatusEvent): void {
    this.avSync = event;
  }

  async syncInteractiveRects(
    elements: Iterable<InteractiveElementLike>,
    offsetX = 0,
    offsetY = 0,
  ): Promise<InteractiveRect[]> {
    const rects = collectInteractiveRects(elements, offsetX, offsetY);
    await this.ipc.updateOverlayInteractiveRects(rects);
    return rects;
  }

  render(): string {
    return renderOverlayHtml(
      this.snapshot,
      this.suggestion,
      this.avSync,
      this.targetWindows,
      this.selectedHwnd,
      this.authorizedHwnd,
    );
  }
}
