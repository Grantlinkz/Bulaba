import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";

const ROOTS = ["shared", "target-a-overlay", "target-b-companion"];
const CONSOLE_RE = /\bconsole\.(log|debug|info|warn|error)\s*\(/;
const ANY_RE = /:\s*any\b|\bas\s+any\b/;

function walk(dir) {
  const out = [];
  for (const entry of readdirSync(dir)) {
    const full = join(dir, entry);
    if (statSync(full).isDirectory()) {
      out.push(...walk(full));
    } else if (full.endsWith(".ts")) {
      out.push(full);
    }
  }
  return out;
}

const violations = [];
for (const root of ROOTS) {
  for (const file of walk(root)) {
    const isTest = file.endsWith(".test.ts") || file.endsWith(".spec.ts");
    const content = readFileSync(file, "utf8");
    if (!isTest && CONSOLE_RE.test(content)) {
      violations.push(`Disallowed console.* call in ${file}`);
    }
    if (ANY_RE.test(content)) {
      violations.push(`Disallowed 'any' type in ${file}`);
    }
  }
}

if (violations.length > 0) {
  process.stderr.write(`${violations.join("\n")}\n`);
  process.exit(1);
}
process.stdout.write("UI lint passed (0 violations).\n");
