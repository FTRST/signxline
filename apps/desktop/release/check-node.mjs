// Fails if this version of Node is older than package.json asks for.
//
//   node release/check-node.mjs
//
// Without this, an old version fails later with a message that doesn't say why. It
// imports nothing of ours, so that it starts on an old version too.

import { readFileSync } from "node:fs";

const { engines } = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));
const wanted = /^>=(\d+)\.(\d+)$/.exec(engines.node);
const [major, minor] = process.versions.node.split(".").map(Number);
if (wanted === null) {
  console.error(`package.json: engines.node is not like ">=22.12": ${engines.node}`);
  process.exitCode = 1;
} else if (major < Number(wanted[1]) || (major === Number(wanted[1]) && minor < Number(wanted[2]))) {
  console.error(`this is Node ${process.versions.node}, but the app needs ${engines.node}`);
  process.exitCode = 1;
} else {
  console.log(`node ok: ${process.versions.node}`);
}
