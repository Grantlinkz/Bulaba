import type { AiMode, AssistantSuggestion } from "./types.ts";

export function escapeHtml(raw: string): string {
  return raw
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

export function renderCaptureConsentGate(consentGranted: boolean): string {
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

export function renderAiModeSwitcher(
  activeMode: AiMode,
  cloudConsentGranted: boolean,
): string {
  const localActive = activeMode === "local" ? "aria-pressed=\"true\"" : "";
  const cloudActive = activeMode === "cloud" ? "aria-pressed=\"true\"" : "";
  const cloudLabel = cloudConsentGranted ? "Cloud (Consented)" : "Cloud (Opt-In Required)";

  return `<section class="interactive-panel" data-interactive="true" data-role="ai-mode-switcher">
    <span>AI Mode: <strong>${escapeHtml(activeMode.toUpperCase())}</strong></span>
    <button type="button" data-action="mode-local" ${localActive}>Local (127.0.0.1)</button>
    <button type="button" data-action="mode-cloud" ${cloudActive}>${escapeHtml(cloudLabel)}</button>
  </section>`;
}

export function renderCodeBlock(code: string, language = "text"): string {
  return `<pre class="bulaba-code-block" data-lang="${escapeHtml(language)}"><code>${escapeHtml(code)}</code></pre>`;
}

export function renderTalkingPointCards(suggestion: AssistantSuggestion): string {
  const items = suggestion.talking_points
    .map((point) => {
      if (point.startsWith("```") && point.endsWith("```") && point.length >= 6) {
        const body = point.slice(3, -3).trim();
        return `<li>${renderCodeBlock(body)}</li>`;
      }
      return `<li>${escapeHtml(point)}</li>`;
    })
    .join("");

  const actionNote = suggestion.proposed_action
    ? `<div class="proposed-action">Proposed: ${escapeHtml(suggestion.proposed_action.action_type)} &rarr; ${escapeHtml(suggestion.proposed_action.target_hint)}</div>`
    : "";

  return `<article class="interactive-panel" data-interactive="true" data-suggestion-id="${escapeHtml(suggestion.suggestion_id)}">
    <header>
      <strong>Suggestion (${escapeHtml(suggestion.mode)})</strong>
      <span>Confidence: ${(suggestion.confidence * 100).toFixed(0)}%</span>
    </header>
    <ul>${items}</ul>
    ${actionNote}
  </article>`;
}
