// shared/src/components.test.ts
import assert from "node:assert/strict";
import { describe, it } from "node:test";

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

// shared/src/components.test.ts
describe("shared UI components", () => {
  it("escapes HTML in talking point cards and code blocks", () => {
    const html = renderTalkingPointCards({
      suggestion_id: "s-1",
      mode: "manual_card",
      talking_points: ["<script>alert(1)</script>", "```ts\nconst x = 1 < 2;\n```"],
      proposed_action: null,
      confidence: 0.9,
      trace_id: "t-1"
    });
    assert.ok(!html.includes("<script>"));
    assert.ok(html.includes("&lt;script&gt;alert(1)&lt;/script&gt;"));
    assert.ok(html.includes("bulaba-code-block"));
    assert.ok(renderCodeBlock("a & b", "rust").includes("a &amp; b"));
  });
  it("renders consent gate and Local/Cloud switcher", () => {
    assert.ok(renderCaptureConsentGate(false).includes("grant-consent"));
    assert.ok(renderCaptureConsentGate(true).includes("revoke-consent"));
    assert.ok(renderAiModeSwitcher("local", false).includes("Local (127.0.0.1)"));
  });
  it("redacts secrets in StructuredLogger", () => {
    const logger = new StructuredLogger();
    const entry = logger.log("info", "test_event", {
      api_key: "sk-secret",
      capability_token: "tok-secret",
      safe_field: "ok"
    });
    assert.equal(entry.fields.api_key, "<redacted>");
    assert.equal(entry.fields.capability_token, "<redacted>");
    assert.equal(entry.fields.safe_field, "ok");
  });
});
