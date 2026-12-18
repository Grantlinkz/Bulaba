import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  renderAiModeSwitcher,
  renderCaptureConsentGate,
  renderCodeBlock,
  renderTalkingPointCards,
} from "./components.ts";
import { StructuredLogger } from "./logger.ts";

describe("shared UI components", () => {
  it("escapes HTML in talking point cards and code blocks", () => {
    const html = renderTalkingPointCards({
      suggestion_id: "s-1",
      mode: "manual_card",
      talking_points: ["<script>alert(1)</script>", "```ts\nconst x = 1 < 2;\n```"],
      proposed_action: null,
      confidence: 0.9,
      trace_id: "t-1",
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
      safe_field: "ok",
    });
    assert.equal(entry.fields.api_key, "<redacted>");
    assert.equal(entry.fields.capability_token, "<redacted>");
    assert.equal(entry.fields.safe_field, "ok");
  });
});
