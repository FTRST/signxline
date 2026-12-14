// Checks the configuration of a release: the three files, merged as Tauri does.
//
//   node release/check-config.mjs
//
// Exit code 0, or 1 with one line per broken rule.

import { readdirSync, readFileSync } from "node:fs";
import { isDeepStrictEqual } from "node:util";

import { attempt, isMain, report } from "./lib/cli.mjs";
import { decodeUtf8, isObject } from "./lib/data.mjs";
import { decodePublicKey } from "./lib/minisign.mjs";

const FOLDER = new URL("../src-tauri/", import.meta.url);

// In the order in which a release merges them. The first one is the base.
const FILES = ["tauri.conf.json", "tauri.package.conf.json", "tauri.release.conf.json"];

const ENDPOINTS = [
  "https://github.com/occupysaas/signxline/releases/download/desktop-stable/latest.json",
];

const SIGN_COMMAND = {
  cmd: "powershell",
  args: [
    "-NoProfile",
    "-NonInteractive",
    "-ExecutionPolicy",
    "Bypass",
    "-File",
    "../release/sign-windows.ps1",
    "%1",
  ],
};

// The licence texts in each package. `notices.mjs` makes them.
const RESOURCES = {
  "gen/THIRD-PARTY.txt": "THIRD-PARTY.txt",
  "gen/RUST-STANDARD-LIBRARY.html": "RUST-STANDARD-LIBRARY.html",
};

// What a later file may change. `bundle`, `plugins` and `version` have rules of their
// own.
const CHANGEABLE = ["$schema", "bundle", "plugins", "version"];

// Tauri merges or prefers these by itself. In lower case.
const READ_BY_TAURI = new Set([
  "tauri.conf.json5",
  "tauri.toml",
  ...["linux", "macos", "windows"].flatMap((platform) => [
    `tauri.${platform}.conf.json`,
    `tauri.${platform}.conf.json5`,
    `tauri.${platform}.toml`,
  ]),
]);

// RFC 7396. The objects are made from entries, because assigning the key
// `__proto__` would lose it.
function merge(target, patch) {
  if (!isObject(patch)) {
    return patch;
  }
  const merged = new Map(isObject(target) ? Object.entries(target) : []);
  for (const [key, value] of Object.entries(patch)) {
    if (value === null) {
      merged.delete(key);
    } else {
      merged.set(key, merge(merged.get(key), value));
    }
  }
  return Object.fromEntries(merged);
}

// One file after the other.
export function mergeConfigs(configs) {
  return configs.slice(1).reduce(merge, configs[0]);
}

// The later files together first, and the result into the base.
function mergeLaterFirst(configs) {
  return merge(configs[0], configs.slice(1).reduce(merge, {}));
}

// The paths of all nulls in a value, also in arrays.
function findNulls(value, path) {
  if (value === null) {
    return [path];
  }
  if (Array.isArray(value)) {
    return value.flatMap((item, index) => findNulls(item, `${path}[${index}]`));
  }
  if (isObject(value)) {
    return Object.entries(value).flatMap(([key, item]) =>
      findNulls(item, path === "" ? key : `${path}.${key}`),
    );
  }
  return [];
}

// One text for each key that is missing or too many.
function checkKeys(where, object, expected) {
  const keys = Object.keys(object);
  return [
    ...expected.filter((key) => !keys.includes(key)).map((key) => `${where} has no "${key}"`),
    ...keys.filter((key) => !expected.includes(key)).map((key) => `${where} must not have "${key}"`),
  ];
}

// `bundle` without what the later files add to it. Their values have rules of their own.
function withoutAdditions(bundle) {
  if (!isObject(bundle)) {
    return bundle;
  }
  const { resources: _, windows, ...rest } = bundle;
  if (!isObject(windows)) {
    return { ...rest, windows };
  }
  const { signCommand: __, ...others } = windows;
  return { ...rest, windows: others };
}

function checkPublicKey(key) {
  if (key === "") {
    return ["the public key is empty; the maintainer fills it in"];
  }
  const broken = [];
  attempt(broken, "plugins.updater.pubkey", () => decodePublicKey(key));
  return broken;
}

function checkUpdater(updater) {
  if (!isObject(updater)) {
    return ["plugins.updater is not an object"];
  }
  // All keys are compared, so there is no `dangerous…` option and no
  // `allowDowngrades`, in any spelling.
  const keys = ["pubkey", "endpoints", "requireSignedVersion", "windows"];
  const broken = checkKeys("plugins.updater", updater, keys);
  // A missing key is already in the list.
  const has = (key) => Object.hasOwn(updater, key);
  if (has("endpoints") && !isDeepStrictEqual(updater.endpoints, ENDPOINTS)) {
    broken.push(`plugins.updater.endpoints is not only ${ENDPOINTS[0]}`);
  }
  if (has("requireSignedVersion") && updater.requireSignedVersion !== true) {
    broken.push("plugins.updater.requireSignedVersion is not true");
  }
  if (has("windows") && !isDeepStrictEqual(updater.windows, { installMode: "passive" })) {
    broken.push('plugins.updater.windows is not only the installMode "passive"');
  }
  if (has("pubkey")) {
    broken.push(...checkPublicKey(updater.pubkey));
  }
  return broken;
}

// Returns the broken rules, none if all is fine. The first configuration is the
// base.
export function checkConfigs(configs) {
  if (configs.length === 0 || !configs.every(isObject)) {
    return ["not every configuration is an object"];
  }
  const base = configs[0];
  const config = mergeConfigs(configs);

  // A null in a later file removes something, and no file needs that.
  const broken = configs
    .slice(1)
    .flatMap((later) => findNulls(later, ""))
    .map((path) => `${path} is null, which a later file must not have`);
  // Tauri's command line may put the later files together before it merges them
  // into the base. That gives something else if one of them has a null, or a text
  // where the base and another one have an object. The rules below would then be
  // checked on something else than what is built.
  if (!isDeepStrictEqual(config, mergeLaterFirst(configs))) {
    broken.push("the result depends on the order in which the files are merged");
  }
  if (Object.hasOwn(base, "plugins")) {
    broken.push(`"plugins" is in ${FILES[0]}, but only the release file sets up the updater`);
  }

  const plugins = isObject(config.plugins) ? config.plugins : {};
  broken.push(...checkKeys("plugins", plugins, ["updater"]));
  if (Object.hasOwn(plugins, "updater")) {
    broken.push(...checkUpdater(plugins.updater));
  }

  if (!isDeepStrictEqual(config.bundle?.windows?.signCommand, SIGN_COMMAND)) {
    broken.push("bundle.windows.signCommand is not the call of release/sign-windows.ps1");
  }
  if (!isDeepStrictEqual(config.bundle?.resources, RESOURCES)) {
    broken.push("bundle.resources is not only the two files with the licence texts");
  }
  // The rest of `bundle` is the base's. Among other things it has the hardened runtime
  // of macOS, and it could have scripts that the `.deb` runs as root.
  if (!isDeepStrictEqual(withoutAdditions(config.bundle), withoutAdditions(base.bundle))) {
    broken.push(`a later file changes more of "bundle" than resources and signCommand`);
  }
  // Otherwise the build would need the update key, and every build script in it
  // could read the key.
  if (![undefined, false].includes(config.bundle?.createUpdaterArtifacts)) {
    broken.push("bundle.createUpdaterArtifacts is not off");
  }
  // The tag is compared with the one in Cargo.toml.
  if (Object.hasOwn(config, "version")) {
    broken.push("there is a version, but the one in Cargo.toml counts");
  }
  for (const key of new Set([...Object.keys(base), ...Object.keys(config)])) {
    const same =
      Object.hasOwn(base, key) === Object.hasOwn(config, key) &&
      isDeepStrictEqual(base[key], config[key]);
    if (!CHANGEABLE.includes(key) && !same) {
      broken.push(`"${key}" is not what ${FILES[0]} says`);
    }
  }
  return broken;
}

// Takes the names of the files in `src-tauri`. Returns the broken rules.
export function checkFolder(names) {
  return names
    .filter((name) => READ_BY_TAURI.has(name.toLowerCase()))
    .map((name) => `${name} must not be there, because Tauri reads it by itself`);
}

function main(args) {
  if (args.length !== 0) {
    console.error("usage: node release/check-config.mjs");
    return 1;
  }
  const broken = [];
  attempt(broken, "src-tauri", () => broken.push(...checkFolder(readdirSync(FOLDER))));
  const unreadable = [];
  const configs = FILES.map((name) =>
    attempt(unreadable, name, () => JSON.parse(decodeUtf8(readFileSync(new URL(name, FOLDER))))),
  );
  // Without one of the files, the rules would be checked on something else.
  broken.push(...(unreadable.length > 0 ? unreadable : checkConfigs(configs)));
  if (broken.length === 0) {
    console.log("release configuration ok");
  }
  return report(broken.map((text) => `configuration: ${text}`));
}

if (isMain(import.meta.url)) {
  process.exitCode = main(process.argv.slice(2));
}
