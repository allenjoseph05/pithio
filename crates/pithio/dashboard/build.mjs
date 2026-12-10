import { build } from "esbuild";
import { readFile, writeFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";

const root = new URL("./", import.meta.url);
const target = new URL("../src/dashboard/dashboard-overview.js", root);
const licenses = await Promise.all(["react", "react-dom", "scheduler"].map(name =>
  readFile(new URL(`./node_modules/${name}/LICENSE`, root), "utf8")));
const output = await build({
  absWorkingDir: fileURLToPath(root),
  entryPoints: ["overview.jsx"],
  jsx: "automatic",
  bundle: true,
  minify: true,
  legalComments: "inline",
  define: { "process.env.NODE_ENV": '"production"' },
  write: false,
});
const notices = [...new Set(licenses)].map(license => `/*!\n${license.trimEnd()}\n*/\n`).join("");
const source = (notices + output.outputFiles[0].text).replaceAll("</script", "<\\/script");
if (process.argv.includes("--check")) {
  if (await readFile(target, "utf8") !== source) {
    console.error("dashboard-overview.js is out of date. Run npm run build.");
    process.exitCode = 1;
  }
} else {
  await writeFile(target, source);
}
