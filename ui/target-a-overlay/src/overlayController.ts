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
  InteractiveRect,
  SessionStateSnapshot,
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

export function renderOverlayHtml(
  snapshot: SessionStateSnapshot,
  suggestion: AssistantSuggestion | null,
  avSync: AvSyncStatusEvent | null,
): string {
  const autoDisabled = !snapshot.os_input_permission_ready ? "disabled" : "";
  const autoTitle = snapshot.os_input_permission_ready
    ? "Enable gated Presenting.Auto"
    : "Presenting.Auto requires Phase 5 OS input preflight";

  const syncLine = avSync
    ? `A/V Sync: ${escapeHtml(avSync.status)} (${avSync.drift_ms} ms)`
    : "A/V Sync: waiting";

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
  private readonly ipc: TargetAIpcClient;
  readonly logger = new StructuredLogger();

  constructor(ipc: TargetAIpcClient) {
    this.ipc = ipc;
  }

  getState(): SessionStateSnapshot {
    return this.snapshot;
  }

  async refreshState(): Promise<SessionStateSnapshot> {
    this.snapshot = await this.ipc.getSessionState();
    return this.snapshot;
  }

  async setConsent(accepted: boolean): Promise<SessionStateSnapshot> {
    this.snapshot = await this.ipc.grantCaptureConsent(accepted);
    this.logger.log("info", "capture_consent_updated", { accepted });
    return this.snapshot;
  }

  async switchAiMode(mode: AiMode, consentConfirmed: boolean): Promise<SessionStateSnapshot> {
    this.snapshot = await this.ipc.setAiMode(mode, consentConfirmed);
    this.logger.log("info", "ai_mode_updated", { mode });
    return this.snapshot;
  }

  async triggerCapture(): Promise<SessionStateSnapshot> {
    this.snapshot = await this.ipc.triggerCapture();
    return this.snapshot;
  }

  async panicAbort(): Promise<SessionStateSnapshot> {
    const res = await this.ipc.panicAbort();
    this.snapshot = res.snapshot;
    this.logger.log("warn", "panic_abort_invoked", {
      latency_ms: res.panic_abort_latency_ms,
      buffers_purged: res.buffers_purged,
    });
    return this.snapshot;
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
    return renderOverlayHtml(this.snapshot, this.suggestion, this.avSync);
  }
}
