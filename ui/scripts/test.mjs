import { spawnSync } from "node:child_process";
import { rmSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";

const require = createRequire(import.meta.url);
const testFiles = [
  "shared/src/components.test.ts",
  "target-a-overlay/src/overlayController.test.ts",
  "target-b-companion/src/companionController.test.ts",
];

const major = Number(process.versions.node.split(".")[0]);
if (major >= 22) {
  const res = spawnSync(process.execPath, ["--test", ...testFiles], {
    stdio: "inherit",
  });
  process.exit(res.status ?? 1);
}

let esbuild;
try {
  esbuild = require("esbuild");
} catch (err) {
  process.stderr.write(
    `Node ${process.versions.node} requires esbuild (devDependency) to run TypeScript tests: ${err instanceof Error ? err.message : String(err)}\n`,
  );
  process.exit(1);
}

const outDir = ".test-dist";
rmSync(outDir, { recursive: true, force: true });

try {
  await esbuild.build({
    entryPoints: testFiles,
    outdir: outDir,
    outbase: ".",
    bundle: true,
    format: "esm",
    platform: "node",
    target: "node20",
    outExtension: { ".js": ".mjs" },
  });

  const compiledTests = testFiles.map((file) =>
    path.join(outDir, file.replace(/\.ts$/, ".mjs")),
  );
  const res = spawnSync(process.execPath, ["--test", ...compiledTests], {
    stdio: "inherit",
  });
  process.exit(res.status ?? 1);
} finally {
  rmSync(outDir, { recursive: true, force: true });
}
