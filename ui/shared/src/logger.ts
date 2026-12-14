export type LogLevel = "info" | "warn" | "error";

export interface StructuredLogEntry {
  timestamp_ms: number;
  level: LogLevel;
  event: string;
  fields: Record<string, string | number | boolean>;
}

const REDACTED_KEYS = new Set([
  "authorization",
  "api_key",
  "capability_token",
  "secret_key",
  "password",
  "raw_transcript",
]);

/**
 * Structured in-memory JSON logger with strict secret/PII redaction.
 * Avoids raw `console.*` calls to comply with CI secured-logging audit.
 */
export class StructuredLogger {
  private readonly entries: StructuredLogEntry[] = [];
  private readonly maxEntries: number;

  constructor(maxEntries = 100) {
    this.maxEntries = Math.max(1, maxEntries);
  }

  log(
    level: LogLevel,
    event: string,
    fields: Record<string, string | number | boolean> = {},
  ): StructuredLogEntry {
    const sanitized: Record<string, string | number | boolean> = {};
    for (const [key, value] of Object.entries(fields)) {
      if (REDACTED_KEYS.has(key.toLowerCase())) {
        sanitized[key] = "<redacted>";
      } else {
        sanitized[key] = value;
      }
    }

    const entry: StructuredLogEntry = {
      timestamp_ms: Date.now(),
      level,
      event,
      fields: sanitized,
    };

    if (this.entries.length >= this.maxEntries) {
      this.entries.shift();
    }
    this.entries.push(entry);
    return entry;
  }

  recent(): readonly StructuredLogEntry[] {
    return this.entries;
  }
}
