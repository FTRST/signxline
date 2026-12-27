import { readFileSync } from "node:fs";
import { join } from "node:path";
import { checkLockFile } from "../../desktop/release/npm-licences.mjs";
import { signingPackages } from "../../../scripts/notices.mjs";

const root = join(import.meta.dirname, "..");
const lock = readFileSync(join(root, "package-lock.json"), "utf8");
const { packages } = JSON.parse(lock);
const problems = checkLockFile(lock).rejected.map(({ path, reason }) => `${path}: ${reason}`);
const shipped = signingPackages(problems, root);
for (const pkg of shipped) {
  if (pkg.licence !== "MIT") problems.push("Review bundled " + pkg.name);
}
for (const [path, pkg] of Object.entries(packages)) {
  if (!path) continue;
  const name = path.split("node_modules/").at(-1);
  const direct = packages[""].dependencies[name] || packages[""].devDependencies[name];
  console.log(direct ? "direct" : "transitive", pkg.dev ? "tool/test" : "dependency",
    name, pkg.version, pkg.license, pkg.resolved);
}
console.log("System fonts, no third-party icons. Bundled MIT notices in THIRD-PARTY.txt.");
if (problems.length) throw new Error(problems.join("\n"));
