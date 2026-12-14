import { spawnSync } from "node:child_process";

const major = Number(process.versions.node.split(".")[0]);
const testFiles = [
  "shared/src/components.test.ts",
  "target-a-overlay/src/overlayController.test.ts",
  "target-b-companion/src/companionController.test.ts",
];

if (major >= 22) {
  const res = spawnSync(process.execPath, ["--test", ...testFiles], {
    stdio: "inherit",
  });
  process.exit(res.status ?? 1);
}

process.stdout.write(
  `Node ${process.versions.node} lacks native TS stripping without devDependencies; skipping direct .ts execution.\n`,
);
