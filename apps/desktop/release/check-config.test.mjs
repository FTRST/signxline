import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  cpSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { checkConfigs, checkFolder, mergeConfigs } from "./check-config.mjs";
import { makeSigner } from "./lib/test-signer.mjs";

const RELEASE = fileURLToPath(new URL(".", import.meta.url));
const FOLDER = new URL("../src-tauri/", import.meta.url);

function readConfig(name) {
  return JSON.parse(readFileSync(new URL(name, FOLDER), "utf8"));
}

// The real release configuration with this key.
function releaseWithKey(key) {
  const config = readConfig("tauri.release.conf.json");
  config.plugins.updater.pubkey = key;
  return config;
}

const BASE = readConfig("tauri.conf.json");
const PACKAGE = readConfig("tauri.package.conf.json");
const KEY = makeSigner().newKey("test");
const RELEASE_WITH_KEY = releaseWithKey(KEY);
const GOOD = [BASE, PACKAGE, RELEASE_WITH_KEY];

const EMPTY_KEY = "the public key is empty; the maintainer fills it in";
const ORDER = "the result depends on the order in which the files are merged";
const SIGN_COMMAND = "bundle.windows.signCommand is not the call of release/sign-windows.ps1";
const RESOURCES = "bundle.resources is not only the two files with the licence texts";
const MORE = 'a later file changes more of "bundle" than resources and signCommand';

test("real_configuration_with_a_key_follows_the_rules", () => {
  assert.deepEqual(checkConfigs(GOOD), []);
});

test("all_real_files_with_a_key_follow_the_rules", () => {
  assert.deepEqual(checkConfigs(GOOD), []);
  assert.deepEqual(mergeConfigs(GOOD).bundle.resources, {
    "gen/THIRD-PARTY.txt": "THIRD-PARTY.txt",
    "gen/RUST-STANDARD-LIBRARY.html": "RUST-STANDARD-LIBRARY.html",
  });
  // In the base, every `cargo test` would need the two files.
  assert.ok(!Object.hasOwn(BASE.bundle, "resources"));
  assert.equal(BASE.bundle.createUpdaterArtifacts, false);
});

test("empty_key_is_refused", () => {
  assert.deepEqual(checkConfigs([BASE, PACKAGE, releaseWithKey("")]), [EMPTY_KEY]);
});

test("later_file_may_change_only_a_little", () => {
  // The same value again is no change.
  const later = {
    $schema: "other",
    identifier: BASE.identifier,
    bundle: {
      targets: BASE.bundle.targets,
      createUpdaterArtifacts: false,
      resources: { "gen/THIRD-PARTY.txt": "THIRD-PARTY.txt" },
      macOS: { hardenedRuntime: true },
      windows: { nsis: { installMode: "currentUser" } },
    },
  };
  assert.deepEqual(checkConfigs([BASE, later, PACKAGE, RELEASE_WITH_KEY]), []);
  assert.deepEqual(checkConfigs([...GOOD, later]), []);

  const list = Object.keys(PACKAGE.bundle.resources);
  for (const [bundle, rule] of [
    [{ targets: ["deb"] }, MORE],
    [{ active: false }, MORE],
    [{ externalBin: ["other"] }, MORE],
    [{ macOS: { hardenedRuntime: false } }, MORE],
    [{ macOS: { entitlements: "other.plist" } }, MORE],
    [{ windows: { nsis: { installMode: "perMachine" } } }, MORE],
    [{ windows: { nsis: { installerHooks: "other.nsh" } } }, MORE],
    // Scripts in a `.deb` run as root.
    [{ linux: { deb: { postInstallScript: "other.sh" } } }, MORE],
    [{ linux: { deb: { files: { "/etc/other": "other" } } } }, MORE],

    [{ resources: { "gen/THIRD-PARTY.txt": "other.txt" } }, RESOURCES],
    [{ resources: { "../THIRD-PARTY.txt": "THIRD-PARTY.txt" } }, RESOURCES],
    [{ resources: { "other.txt": "other.txt" } }, RESOURCES],
    // Tauri takes a list too, but puts the files into other folders.
    [{ resources: list }, RESOURCES],
    [{ resources: [] }, RESOURCES],
  ]) {
    assert.deepEqual(checkConfigs([...GOOD, { bundle }]), [rule], JSON.stringify(bundle));
  }

  // The licence texts are missing.
  assert.deepEqual(checkConfigs([BASE, RELEASE_WITH_KEY]), [RESOURCES]);
  assert.deepEqual(checkConfigs([BASE, {}, RELEASE_WITH_KEY]), [RESOURCES]);
  const { [list[0]]: _, ...single } = PACKAGE.bundle.resources;
  const one = { bundle: { resources: single } };
  assert.deepEqual(checkConfigs([BASE, one, RELEASE_WITH_KEY]), [RESOURCES]);
});

test("config_rules", () => {
  const updater = (change) => ({ plugins: { updater: change } });
  const windows = (change) => ({ bundle: { windows: change } });
  const realEndpoints = RELEASE_WITH_KEY.plugins.updater.endpoints;
  const endpoints = `plugins.updater.endpoints is not only ${realEndpoints[0]}`;
  const signed = "plugins.updater.requireSignedVersion is not true";
  const passive = 'plugins.updater.windows is not only the installMode "passive"';
  const artifacts = "bundle.createUpdaterArtifacts is not off";
  const version = "there is a version, but the one in Cargo.toml counts";
  const notBase = (key) => `"${key}" is not what tauri.conf.json says`;

  // A later file with one change, and exactly the rules that it breaks.
  for (const [later, ...rules] of [
    [{ plugins: { shell: {} } }, 'plugins must not have "shell"'],
    [JSON.parse('{"plugins":{"__proto__":{}}}'), 'plugins must not have "__proto__"'],
    [{ plugins: [] }, 'plugins has no "updater"'],
    [updater(5), "plugins.updater is not an object"],

    ...[
      "dangerousInsecureTransportProtocol",
      "dangerous-insecure-transport-protocol",
      "dangerousAcceptInvalidCerts",
      "allowDowngrades",
      "allow-downgrades",
      "require-signed-version",
    ].map((key) => [updater({ [key]: false }), `plugins.updater must not have "${key}"`]),

    [updater({ endpoints: [] }), endpoints],
    [updater({ endpoints: ["https://example.com/latest.json"] }), endpoints],
    [updater({ endpoints: [...realEndpoints, "https://a.b"] }), endpoints],
    [updater({ endpoints: realEndpoints[0] }), endpoints],

    [updater({ requireSignedVersion: false }), signed],
    [updater({ requireSignedVersion: "true" }), signed],

    [updater({ windows: { installMode: "quiet" } }), passive],
    [updater({ windows: { installerArgs: ["/x"] } }), passive],
    [updater({ windows: "passive" }), passive],

    [updater({ pubkey: "" }), EMPTY_KEY],
    [
      updater({ pubkey: " " }),
      "plugins.updater.pubkey: not a public key: it is not plain base64",
    ],
    [
      updater({ pubkey: `${KEY}\n` }),
      "plugins.updater.pubkey: not a public key: it is not plain base64",
    ],
    [updater({ pubkey: 5 }), "plugins.updater.pubkey: not a public key: it is not plain base64"],

    [{ bundle: "x" }, SIGN_COMMAND, RESOURCES, MORE],
    [windows({ signCommand: "signtool %1" }), SIGN_COMMAND],
    [windows({ signCommand: { args: ["%1"] } }), SIGN_COMMAND],
    [windows({ signCommand: { other: 1 } }), SIGN_COMMAND],

    [{ bundle: { createUpdaterArtifacts: true } }, MORE, artifacts],
    [{ bundle: { createUpdaterArtifacts: "v1Compatible" } }, MORE, artifacts],

    [{ version: "0.1.0" }, version],

    [{ identifier: "com.example.other" }, notBase("identifier")],
    [{ productName: "other" }, notBase("productName")],
    [{ app: { security: { csp: "default-src *" } } }, notBase("app")],
    [{ app: { withGlobalTauri: true } }, notBase("app")],
    [{ build: { beforeBuildCommand: "x" } }, notBase("build")],
    [{ mainBinaryName: "other" }, notBase("mainBinaryName")],
  ]) {
    assert.deepEqual(checkConfigs([...GOOD, later]), rules, JSON.stringify(later));
  }

  // A release file without one of its keys.
  for (const [remove, rule] of [
    [(config) => delete config.plugins, 'plugins has no "updater"'],
    [(config) => delete config.plugins.updater, 'plugins has no "updater"'],
    ...["pubkey", "endpoints", "requireSignedVersion", "windows"].map((key) => [
      (config) => delete config.plugins.updater[key],
      `plugins.updater has no "${key}"`,
    ]),
    [(config) => delete config.bundle, SIGN_COMMAND],
    [(config) => delete config.bundle.windows, SIGN_COMMAND],
    [(config) => delete config.bundle.windows.signCommand, SIGN_COMMAND],
  ]) {
    const config = releaseWithKey(KEY);
    remove(config);
    assert.deepEqual(checkConfigs([BASE, PACKAGE, config]), [rule], String(remove));
  }

  // In the base itself.
  const withBase = (change) => [{ ...BASE, ...change }, PACKAGE, RELEASE_WITH_KEY];
  assert.deepEqual(checkConfigs(withBase({ version: "0.1.0" })), [version]);
  const inBase =
    '"plugins" is in tauri.conf.json, but only the release file sets up the updater';
  for (const plugins of [{}, { updater: {} }, RELEASE_WITH_KEY.plugins, null]) {
    assert.deepEqual(checkConfigs(withBase({ plugins })), [inBase]);
  }
  assert.deepEqual(checkConfigs(withBase({ plugins: { shell: {} } })), [
    inBase,
    'plugins must not have "shell"',
  ]);

  // All broken rules are there, not only the first.
  const two = { version: "0.1.0", plugins: { updater: { pubkey: "" } } };
  assert.deepEqual(checkConfigs([...GOOD, two]), [EMPTY_KEY, version]);
});

test("order_of_merging_must_not_matter", () => {
  // Merged in turn, this removes what the base has there. If the later files are put
  // together first, the release file replaces it, and the base keeps everything.
  for (const between of [{ bundle: "x" }, { bundle: [] }, { bundle: { windows: 5 } }]) {
    assert.deepEqual(
      checkConfigs([BASE, between, PACKAGE, RELEASE_WITH_KEY]),
      [ORDER, MORE],
      JSON.stringify(between),
    );
  }
  assert.deepEqual(checkConfigs([...GOOD, { app: "x" }, { app: {} }]), [
    ORDER,
    '"app" is not what tauri.conf.json says',
  ]);
});

test("null_in_a_later_file_is_refused", () => {
  const isNull = (path) => `${path} is null, which a later file must not have`;
  // With what else is broken if the file is the last one, and if it is the first one
  // after the base. The order matters only if the null removes something of the base.
  for (const [later, path, last = [], first = []] of [
    [{ $schema: null }, "$schema", [ORDER]],
    [{ other: null }, "other"],
    [{ bundle: { resources: null } }, "bundle.resources", [RESOURCES]],
    [{ bundle: { windows: { nsis: null } } }, "bundle.windows.nsis", [ORDER, MORE], [ORDER, MORE]],
    [{ bundle: { targets: ["deb", null] } }, "bundle.targets[1]", [MORE], [MORE]],
    [{ bundle: { targets: [["deb"], [{ a: null }]] } }, "bundle.targets[1][0].a", [MORE], [MORE]],
  ]) {
    assert.deepEqual(checkConfigs([...GOOD, later]), [isNull(path), ...last]);
    assert.deepEqual(checkConfigs([BASE, later, PACKAGE, RELEASE_WITH_KEY]), [
      isNull(path),
      ...first,
    ]);
  }

  // Each of them is named, beside what else it breaks.
  const later = { identifier: null, plugins: { updater: { requireSignedVersion: null } } };
  assert.deepEqual(checkConfigs([...GOOD, later]), [
    isNull("identifier"),
    isNull("plugins.updater.requireSignedVersion"),
    ORDER,
    'plugins.updater has no "requireSignedVersion"',
    '"identifier" is not what tauri.conf.json says',
  ]);

  // The base is read as it is.
  const base = { ...BASE, bundle: { ...BASE.bundle, copyright: null } };
  assert.deepEqual(checkConfigs([base, PACKAGE, RELEASE_WITH_KEY]), []);
});

test("config_that_is_not_an_object_is_refused", () => {
  const rule = "not every configuration is an object";
  for (const configs of [
    [],
    [null],
    [BASE, null],
    [BASE, []],
    ["x", PACKAGE, RELEASE_WITH_KEY],
    [BASE, "x", RELEASE_WITH_KEY],
    [BASE, PACKAGE, null],
    [BASE, undefined],
  ]) {
    assert.deepEqual(checkConfigs(configs), [rule]);
  }
  // Nothing is in there, and it isn't a crash.
  assert.deepEqual(checkConfigs([{}]), ['plugins has no "updater"', SIGN_COMMAND, RESOURCES]);
});

test("merge_is_that_of_rfc_7396", () => {
  for (const [target, patch, expected] of [
    [{ a: "b" }, { a: "c" }, { a: "c" }],
    [{ a: "b" }, { b: "c" }, { a: "b", b: "c" }],
    [{ a: "b", b: "c" }, { a: null }, { b: "c" }],
    [{ a: "b" }, { c: null }, { a: "b" }],
    // Arrays are replaced.
    [{ a: ["b", "c"] }, { a: ["d"] }, { a: ["d"] }],
    [{ a: [1] }, { a: [null] }, { a: [null] }],
    [{ a: { b: 1, c: 2 } }, { a: { b: 3, c: null } }, { a: { b: 3 } }],
    // An object over something else.
    [{ a: "b" }, { a: { c: 1 } }, { a: { c: 1 } }],
    [{ a: ["b"] }, { a: { c: 1, d: null } }, { a: { c: 1 } }],
    [{}, { a: { b: { c: null } } }, { a: { b: {} } }],
    // A null that was there stays.
    [{ a: null }, { b: 1 }, { a: null, b: 1 }],
    [{ a: 1 }, ["c"], ["c"]],
  ]) {
    assert.deepEqual(mergeConfigs([target, patch]), expected);
  }
  assert.deepEqual(mergeConfigs([{ a: 1 }]), { a: 1 });
  assert.deepEqual(mergeConfigs([{ a: 1 }, { a: 2, b: 2 }, { a: 3 }]), { a: 3, b: 2 });

  const merged = mergeConfigs([{}, JSON.parse('{"__proto__":{"a":1}}')]);
  assert.deepEqual(Object.keys(merged), ["__proto__"]);
  assert.equal(merged.a, undefined);
});

test("files_that_tauri_adds_by_itself_are_refused", () => {
  const names = [
    "tauri.linux.conf.json",
    "tauri.macos.conf.json",
    "tauri.windows.conf.json",
    "tauri.linux.conf.json5",
    "tauri.macos.conf.json5",
    "tauri.windows.conf.json5",
    "tauri.conf.json5",
    "Tauri.toml",
    "Tauri.linux.toml",
    "Tauri.macos.toml",
    "Tauri.windows.toml",
    "tauri.toml",
    "TAURI.Windows.Conf.json",
  ];
  for (const name of names) {
    assert.deepEqual(checkFolder(["Cargo.toml", name]), [
      `${name} must not be there, because Tauri reads it by itself`,
    ]);
  }
  assert.equal(checkFolder(names).length, names.length);

  const real = readdirSync(FOLDER);
  assert.ok(real.includes("tauri.conf.json"));
  assert.deepEqual(checkFolder(real), []);
});

// A copy of the script with a folder of its own, because it takes no arguments.
test("command_sets_the_exit_code", (t) => {
  const dir = mkdtempSync(join(tmpdir(), "check-config-"));
  t.after(() => rmSync(dir, { recursive: true }));
  const script = join(dir, "release", "check-config.mjs");
  mkdirSync(join(dir, "release"));
  cpSync(join(RELEASE, "check-config.mjs"), script);
  cpSync(join(RELEASE, "lib"), join(dir, "release", "lib"), { recursive: true });
  mkdirSync(join(dir, "src-tauri"));
  const write = (name, text) => writeFileSync(join(dir, "src-tauri", name), text);
  const run = (...args) => spawnSync(process.execPath, [script, ...args], { encoding: "utf8" });
  const assertBroken = (...starts) => {
    const result = run();
    const lines = result.stderr.trimEnd().split("\n");
    assert.equal(lines.length, starts.length, result.stderr);
    for (const [index, start] of starts.entries()) {
      assert.ok(lines[index].startsWith(`configuration: ${start}`), result.stderr);
    }
    assert.equal(result.stdout, "");
    assert.equal(result.status, 1);
  };

  write("tauri.conf.json", JSON.stringify(BASE));
  write("tauri.release.conf.json", JSON.stringify(RELEASE_WITH_KEY));
  assertBroken("tauri.package.conf.json: ENOENT");
  write("tauri.package.conf.json", "{}");
  assertBroken(RESOURCES);

  write("tauri.package.conf.json", JSON.stringify(PACKAGE));
  const good = run();
  assert.equal(good.stderr, "");
  assert.equal(good.stdout, "release configuration ok\n");
  assert.equal(good.status, 0);

  // Each of the three files is read.
  write("tauri.package.conf.json", JSON.stringify({ ...PACKAGE, version: "0.1.0" }));
  write("tauri.release.conf.json", JSON.stringify(releaseWithKey("")));
  write("tauri.linux.conf.json", "{}");
  assertBroken("tauri.linux.conf.json must not be there", EMPTY_KEY, "there is a version");

  write("tauri.package.conf.json", "{");
  assertBroken("tauri.linux.conf.json must not be there", "tauri.package.conf.json: ");

  const wrong = run("x");
  assert.match(wrong.stderr, /^usage: /);
  assert.equal(wrong.status, 1);
});
