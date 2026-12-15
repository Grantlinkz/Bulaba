import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { createRequire } from "node:module";

const tsconfig = JSON.parse(readFileSync("tsconfig.json", "utf8"));
if (!tsconfig.compilerOptions?.strict) {
  process.stderr.write("tsconfig.json must enable strict mode.\n");
  process.exit(1);
}

const require = createRequire(import.meta.url);
let tscBin;
try {
  tscBin = require.resolve("typescript/bin/tsc");
} catch (err) {
  process.stderr.write(
    `TypeScript compiler (typescript) is not installed: ${err instanceof Error ? err.message : String(err)}\n`,
  );
  process.exit(1);
}

const tscCheck = spawnSync(process.execPath, [tscBin, "--noEmit"], {
  stdio: "inherit",
});

if (tscCheck.error) {
  process.stderr.write(
    `TypeScript compiler (tsc) could not be started: ${tscCheck.error.message}\n`,
  );
  process.exit(1);
}

process.exit(tscCheck.status ?? 1);
