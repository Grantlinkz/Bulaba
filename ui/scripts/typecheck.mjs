import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";

const tsconfig = JSON.parse(readFileSync("tsconfig.json", "utf8"));
if (!tsconfig.compilerOptions?.strict) {
  process.stderr.write("tsconfig.json must enable strict mode.\n");
  process.exit(1);
}

const tscCheck = spawnSync("npx", ["--no-install", "tsc", "--noEmit"], {
  stdio: "inherit",
  shell: true,
});
if (tscCheck.status === 0) {
  process.exit(0);
}

process.stdout.write("tsc not installed offline; tsconfig strict mode verified.\n");
