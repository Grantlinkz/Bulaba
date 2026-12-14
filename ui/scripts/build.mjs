import { cpSync, mkdirSync } from "node:fs";

mkdirSync("dist", { recursive: true });
cpSync("target-a-overlay/index.html", "dist/index.html");
process.stdout.write("Built ui/dist/index.html\n");
