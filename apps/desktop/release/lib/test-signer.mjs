// Keys and signatures for the tests, made by Tauri's own command line, so that
// the format is the real one.

import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const COMMAND = fileURLToPath(
  new URL("../../node_modules/@tauri-apps/cli/tauri.js", import.meta.url),
);

// The most for one call, in milliseconds. It takes a moment, so this only ends one that hangs.
const TIMEOUT = 5 * 60_000;

// The output is never shown, because it can have a key in it.
function run(dir, args) {
  if (!existsSync(COMMAND)) {
    throw new Error(
      "Tauri's command line is missing. Run `make desktop-test`, which installs it.",
    );
  }
  // A developer's own key must not be used.
  const env = Object.fromEntries(
    Object.entries(process.env).filter(([name]) => !name.toUpperCase().startsWith("TAURI_")),
  );
  const { error, status } = spawnSync(process.execPath, [COMMAND, "signer", ...args], {
    cwd: dir,
    env,
    stdio: "ignore",
    timeout: TIMEOUT,
  });
  if (error !== undefined) {
    throw new Error(`\`tauri signer ${args[0]}\` couldn't run to its end: ${error.message}`);
  }
  if (status !== 0) {
    throw new Error(
      `\`tauri signer ${args[0]}\` failed. Run \`make desktop-test\`, which installs the right version.`,
    );
  }
}

// The private keys are in a folder of their own, which is deleted when the
// process ends, also after a failure.
export function makeSigner() {
  const dir = mkdtempSync(join(tmpdir(), "test-signer-"));
  process.once("exit", () => rmSync(dir, { recursive: true, force: true }));
  return {
    // Makes a key and returns the public part.
    newKey(name) {
      run(dir, ["generate", "--ci", "--write-keys", join(dir, name)]);
      return readFileSync(join(dir, `${name}.pub`), "utf8");
    },
    // Makes `<file>.sig`. Without a version if that is null.
    sign(name, file, version) {
      const options = version === null ? [] : ["--app-version", version];
      const key = join(dir, name);
      run(dir, ["sign", "--private-key-path", key, "--password", "", ...options, file]);
    },
  };
}
