import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";

const require = createRequire(import.meta.url);
const esbuild = require("esbuild");

const targets = [
  {
    name: "target-a-overlay",
    entry: "target-a-overlay/src/main.ts",
    html: "target-a-overlay/index.html",
    outDir: "dist/target-a-overlay",
  },
  {
    name: "target-b-companion",
    entry: "target-b-companion/src/main.ts",
    html: "target-b-companion/index.html",
    outDir: "dist/target-b-companion",
  },
];

rmSync("dist", { recursive: true, force: true });

for (const target of targets) {
  const assetsDir = path.join(target.outDir, "assets");
  mkdirSync(assetsDir, { recursive: true });

  await esbuild.build({
    entryPoints: [target.entry],
    outfile: path.join(assetsDir, "main.js"),
    bundle: true,
    format: "esm",
    platform: "browser",
    target: "es2022",
  });

  const html = readFileSync(target.html, "utf8");
  const rewritten = html.replace(
    /<script\s+type="module"\s+src="\/src\/main\.ts"\s*><\/script>/,
    '<script type="module" src="./assets/main.js"></script>',
  );
  if (rewritten === html) {
    throw new Error(`Failed to rewrite module script tag in ${target.html}`);
  }
  writeFileSync(path.join(target.outDir, "index.html"), rewritten, "utf8");
}

process.stdout.write(
  "Built ui/dist/target-a-overlay/index.html and ui/dist/target-b-companion/index.html\n",
);
