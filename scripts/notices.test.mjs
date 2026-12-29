import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";

import { checkContractNotice, signingPackages, withoutOwn } from "./notices.mjs";

const read = (name) => readFileSync(new URL(`../${name}`, import.meta.url), "utf8");
const contract = "# The Licence\n#\n# Copyright A\n#\n# Do this\n# and that.\ndefinitions:\n  # not this\n";

test("NOTICE has the whole licence of the contract's names", () => {
  checkContractNotice(read("NOTICE"), read("api/esignature.yaml"));
});

test("another indent and other line ends are the same notice", () => {
  checkContractNotice("1. x\r\n     The Licence\r\n\r\n     Copyright A\r\n\r\n     Do this and\r\n     that.\r\n", contract);
});

test("a notice that lacks a part is refused", () => {
  assert.throws(() => checkContractNotice("The Licence Copyright A Do this", contract), /NOTICE doesn't have/);
});

test("a contract without a notice is refused", () => {
  assert.throws(() => checkContractNotice("x", "definitions:\n"), /begins with no licence/);
});

test("only this repository's crates are left out", () => {
  const crates = [["signxline"], ["signxline-pdf"], ["signxline-x", "registry"], ["signxliner"], ["serde", "registry"]].map(
    ([name, source = null]) => ({ name, source }),
  );
  const found = withoutOwn({
    crates: crates.map((crate) => ({ package: crate })),
    licenses: [{ id: "MIT", used_by: crates.map((crate) => ({ crate })) }],
  });
  const left = ["signxline-x", "signxliner", "serde"];
  assert.deepEqual(found.crates.map((crate) => crate.package.name), left);
  assert.deepEqual(found.licenses[0].used_by.map((use) => use.crate.name), left);
});

test("signing notices need the build list and include the packages it names", (t) => {
  const root = mkdtempSync("notice-test-");
  t.after(() => rmSync(root, { recursive: true, force: true }));
  assert.throws(() => signingPackages([], root), /make signing-ui/);
  const modules = ["vue", "@vue/shared", "vite", "@vitejs/plugin-vue"].map((name) => {
    const folder = join(root, "node_modules", name);
    mkdirSync(folder, { recursive: true });
    writeFileSync(join(folder, "package.json"), JSON.stringify({ name, version: "1", license: "MIT" }));
    writeFileSync(join(folder, "LICENSE"), read("LICENSE"));
    writeFileSync(join(folder, "index.js"), "");
    return `node_modules/${name}/index.js`;
  });
  writeFileSync(join(root, "page-modules.json"), JSON.stringify(["src/main.ts", "../page-layout/index.ts", ...modules.slice(0, 2), "\0vite/preload-helper.js", "\0plugin-vue:export-helper"]));
  const problems = [];
  const packages = signingPackages(problems, root);
  assert.deepEqual(problems, []);
  assert.deepEqual(packages.map((item) => item.name), ["vue", "@vue/shared", "vite", "@vitejs/plugin-vue"]);
  assert.ok(packages.every((item) => item.isNpm && item.texts.length));
  writeFileSync(join(root, "page-modules.json"), JSON.stringify(["\0unknown", "../page-layout/other.ts"]));
  signingPackages(problems, root);
  assert.match(problems.join(), /unknown/);
  assert.match(problems.join(), /other\.ts/);
});
