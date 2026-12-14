import { cpSync, mkdirSync } from "node:fs";

mkdirSync("dist", { recursive: true });
cpSync("target-a-overlay/index.html", "dist/index.html");
cpSync("target-b-companion/index.html", "dist/target-b-companion.html");
process.stdout.write("Built ui/dist/index.html and ui/dist/target-b-companion.html\n");
