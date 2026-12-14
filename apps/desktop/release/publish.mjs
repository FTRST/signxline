// Makes a published desktop release the one that installed apps find (spec §7.3).
//
//   node release/publish.mjs <tag>
//
// The apps read `latest.json` in the release `desktop-stable`. This checks the files of the
// release with the given tag as the apps do, compares it with what is in `desktop-stable`,
// and only then replaces that file. Does nothing for a tag that isn't `desktop-v…`. Needs
// `gh` with the right to write releases. Exit code 0, or 1 with one line per problem.
//
// It can be started again after any failure. Between the two calls that replace
// `latest.json`, a failure leaves `desktop-stable` without it. Then this stops until the
// maintainer has put the file back, because it can't tell which version was there.

import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { attempt, isMain, oneLine, readOptions, report } from "./lib/cli.mjs";
import { decodeUtf8, isObject } from "./lib/data.mjs";
import { decodePublicKey } from "./lib/minisign.mjs";
import { isVersion } from "./lib/version.mjs";
import { checkManifest, checkSums, releaseFiles } from "./manifest.mjs";
import { verifyFile } from "./verify.mjs";

const CONFIG = new URL("../src-tauri/tauri.release.conf.json", import.meta.url);

// Fixed, because the address in the app is fixed too.
const REPOSITORY = "occupysaas/signxline";
const PAGES = `https://github.com/${REPOSITORY}/releases`;

const START = "desktop-v";
const STABLE = "desktop-stable";
const MANIFEST = "latest.json";
const SUMS = "SHA256SUMS";
const KEY = "update-key.pub";

// The files that the app can download, so each has a signature.
function signedFiles(version) {
  const { dmg: _, ...signed } = releaseFiles(version);
  return Object.values(signed);
}

// Everything that is in a desktop release, and nothing more.
export function publishedFiles(version) {
  const signatures = signedFiles(version).map((name) => `${name}.sig`);
  return [...Object.values(releaseFiles(version)), ...signatures, MANIFEST, SUMS];
}

// Where the files of a release are.
export function downloadUrl(tag) {
  return `${PAGES}/download/${tag}`;
}

// The text of `desktop-stable`, which is the page that the app opens for a download.
export function stableText(version) {
  return [
    `**Download: [signxline desktop ${version}](${PAGES}/tag/${START}${version})**`,
    "",
    "On Windows, the app needs Microsoft's WebView2. Windows 11 includes it. On a computer" +
      " without it, the installer downloads it from Microsoft.",
    "",
    "The files below are for the app, which looks here for updates. GitHub calls this a" +
      " pre-release, so that it never takes the place of the server's latest release.",
    "",
  ].join("\n");
}

// GitHub

// Runs `gh` without a shell, and returns what it prints. The tests have a function of their
// own in its place.
function runGh(args) {
  const { error, status, signal, stdout, stderr } = spawnSync("gh", args, {
    encoding: "utf8",
    env: { ...process.env, GH_PROMPT_DISABLED: "1" },
    maxBuffer: 100_000_000,
    stdio: ["ignore", "pipe", "pipe"],
  });
  if (error !== undefined) {
    throw error;
  }
  if (status !== 0) {
    const reason = stderr.trim() || (signal ?? `exit code ${status}`);
    throw new Error(`gh ${args.slice(0, 2).join(" ")}: ${reason}`);
  }
  return stdout;
}

function release(gh, command, tag, ...args) {
  return gh(["release", command, tag, "--repo", REPOSITORY, ...args]);
}

// All releases. A draft can't be asked for by its tag, and it is only in this list for
// someone who may write. `tojson` puts each one into a line of its own.
function listReleases(gh) {
  const fields =
    "tag: .tag_name, isDraft: .draft, isPrerelease: .prerelease, isImmutable: .immutable," +
    " assets: [.assets[] | {name, state}]";
  const path = `repos/${REPOSITORY}/releases?per_page=100`;
  const text = gh(["api", "--paginate", "--jq", `.[] | {${fields}} | tojson`, path]);
  return text
    .split("\n")
    .filter((line) => line !== "")
    .map((line) => JSON.parse(line));
}

// Whether git has the tag of `desktop-stable`. GitHub makes it when the release is published.
// It stays when the release is deleted or made a draft again.
function hasStableTag(gh) {
  const path = `repos/${REPOSITORY}/git/matching-refs/tags/${STABLE}`;
  // Every tag that starts with this name.
  const text = gh(["api", "--paginate", "--jq", ".[].ref", path]);
  return text.split("\n").includes(`refs/tags/${STABLE}`);
}

// An upload that broke off can leave a file that GitHub lists, but without its content.
function isWhole({ assets }, name) {
  return assets.some((asset) => asset.name === name && asset.state === "uploaded");
}

function download(gh, tag, names, dir) {
  mkdirSync(dir);
  const patterns = names.flatMap((name) => ["--pattern", name]);
  release(gh, "download", tag, "--dir", dir, ...patterns);
}

// The checks

// Downloads the files of the new release and checks them. Returns the problems.
function checkRelease({ releases, tag, version, publicKey, gh, dir }) {
  const found = releases.find((other) => other.tag === tag && other.isDraft === false);
  if (found === undefined) {
    return ["there is no published release with this tag"];
  }
  // GitHub makes a release immutable when it is published, if the setting is on then. With
  // it, the first `desktop-stable` could never be changed, and its address is in every app.
  // So the newest release shows whether that would happen. An unknown answer counts as yes.
  // It only shows how the setting was when that release was published. A later change of the
  // setting isn't seen here.
  if (found.isImmutable !== false) {
    return [
      'GitHub doesn\'t say that this release can be changed. Switch "immutable releases" off for' +
        " the repository and its organisation. This release stays as it is, so then release a" +
        " new version. Nothing was changed",
    ];
  }
  if (found.isPrerelease !== true) {
    // It could be shown as the repository's latest release, in place of the server's.
    return ["the release is not a pre-release. Make it one, and start this again"];
  }
  const names = publishedFiles(version);
  const problems = [
    ...names
      .filter((name) => !isWhole(found, name))
      .map((name) => `${name} is missing in the release`),
    ...found.assets
      .filter(({ name }) => !names.includes(name))
      .map(({ name }) => `${name} must not be in the release`),
  ];
  if (problems.length > 0) {
    return problems;
  }

  download(gh, tag, names, dir);
  // They could have been changed while the release was a draft.
  for (const name of signedFiles(version)) {
    attempt(problems, name, () => verifyFile(join(dir, name), { publicKey, version }));
  }
  const check = join(dir, MANIFEST);
  problems.push(...checkManifest({ check, version, "base-url": downloadUrl(tag), dir }));
  // The only check of the `.dmg`. Apple's signature in it is checked by macOS.
  problems.push(...checkSums({ version, dir }));
  return problems;
}

function compareVersions(one, other) {
  const [first, second] = [one, other].map((version) => version.split(".").map(BigInt));
  const index = first.findIndex((number, place) => number !== second[place]);
  if (index === -1) {
    return 0;
  }
  return first[index] < second[index] ? -1 : 1;
}

// Null if there never was one. Throws if it can't be used as it is.
function findStable(releases, gh) {
  const found = releases.filter((other) => other.tag === STABLE);
  if (found.length > 1) {
    throw new Error(
      `there are ${found.length} releases with the tag ${STABLE}. Delete the wrong drafts by hand`,
    );
  }
  const stable = found[0] ?? null;
  if (stable !== null && stable.isImmutable !== false) {
    throw new Error(
      `GitHub doesn't say that ${STABLE} can be changed, so it can't get the new ${MANIFEST}.` +
        " Nothing was changed. See docs/desktop-release.md",
    );
  }
  // A draft without a tag, or no release and no tag, is the first time. What is missing then
  // is only not uploaded yet.
  const wasLive = (stable !== null && stable.isDraft !== true) || hasStableTag(gh);
  if (!wasLive) {
    return stable;
  }
  if (stable === null) {
    throw new Error(
      `the release ${STABLE} is gone, but its git tag is there, so it was live. Make a draft` +
        ` with that tag by hand, put back the ${MANIFEST} and the ${KEY} that were there, as` +
        " docs/desktop-release.md describes, and start this again",
    );
  }
  const missing = [MANIFEST, KEY].filter((name) => !isWhole(stable, name));
  if (missing.length > 0) {
    throw new Error(
      `${STABLE} has no ${missing.join(" and no ")}. Put back what was there by hand, as` +
        " docs/desktop-release.md describes, and start this again",
    );
  }
  return stable;
}

// Throws if the new release must not follow what is there. Returns whether `latest.json`
// must be replaced.
function compareWithStable({ stable, version, pubkey, manifest, gh, dir }) {
  const names = [KEY, MANIFEST].filter((name) => isWhole(stable, name));
  if (names.length === 0) {
    return true;
  }
  download(gh, STABLE, names, dir);

  // A line end can come from putting the file back by hand.
  if (names.includes(KEY) && decodeUtf8(readFileSync(join(dir, KEY))).trimEnd() !== pubkey) {
    throw new Error(
      `the public key is not the one in ${STABLE}, and apps in use only know that one`,
    );
  }
  if (!names.includes(MANIFEST)) {
    return true;
  }
  const bytes = readFileSync(join(dir, MANIFEST));
  const current = JSON.parse(decodeUtf8(bytes));
  if (!isObject(current) || !isVersion(current.version)) {
    throw new Error(`${MANIFEST} in ${STABLE} has no version`);
  }
  const order = compareVersions(version, current.version);
  if (order < 0) {
    throw new Error(`version ${version} is lower than ${current.version} in ${STABLE}`);
  }
  if (order === 0 && !bytes.equals(manifest)) {
    throw new Error(`${STABLE} already has version ${version}, with another ${MANIFEST}`);
  }
  return order > 0;
}

// Going live

// Every call can be repeated. The last one makes a draft public, and GitHub makes the git tag
// only then. So the first time, there is no tag before both files are there.
function goLive({ stable, version, pubkey, replaces, gh, dir }) {
  const notes = join(dir, "notes.md");
  writeFileSync(notes, stableText(version));
  // GitHub never takes a pre-release for the repository's latest release.
  const texts = ["--prerelease", "--title", "signxline desktop", "--notes-file", notes];
  if (stable === null) {
    release(gh, "create", STABLE, "--draft", ...texts);
  }

  const put = (name, path) => {
    // GitHub can't replace a file. Also removes what an upload that broke off has left.
    if (stable?.assets.some((asset) => asset.name === name)) {
      release(gh, "delete-asset", STABLE, name, "--yes");
    }
    release(gh, "upload", STABLE, path);
  };
  if (stable === null || !isWhole(stable, KEY)) {
    const path = join(dir, KEY);
    writeFileSync(path, pubkey);
    put(KEY, path);
  }
  if (replaces) {
    put(MANIFEST, join(dir, "release", MANIFEST));
  }
  release(gh, "edit", STABLE, "--draft=false", ...texts);
}

// `pubkey` is the text in the release configuration, and `gh` takes the arguments of a `gh`
// command and returns what it prints. Returns the problems, and what was done if there are
// none.
export function publish({ tag, pubkey, gh }) {
  if (!tag.startsWith(START)) {
    return { problems: [], done: `nothing to do: ${tag} is not a desktop release` };
  }
  const problems = [];
  const version = tag.slice(START.length);
  if (!isVersion(version)) {
    problems.push(`${tag}: not a version after ${START}`);
  }
  const publicKey = attempt(problems, "the release configuration", () => decodePublicKey(pubkey));
  if (problems.length > 0) {
    return { problems };
  }
  const dir = attempt(problems, "temporary folder", () => mkdtempSync(join(tmpdir(), "publish-")));
  if (dir === undefined) {
    return { problems };
  }

  let done;
  try {
    attempt(problems, tag, () => {
      const releases = listReleases(gh);
      const files = join(dir, "release");
      const found = checkRelease({ releases, tag, version, publicKey, gh, dir: files });
      problems.push(...found.map((problem) => `${tag}: ${problem}`));
      if (problems.length > 0) {
        return;
      }
      const stable = findStable(releases, gh);
      const manifest = readFileSync(join(files, MANIFEST));
      const replaces =
        stable === null ||
        compareWithStable({ stable, version, pubkey, manifest, gh, dir: join(dir, "stable") });
      // Nothing was changed up to here.
      goLive({ stable, version, pubkey, replaces, gh, dir });
      done = `${STABLE} ${replaces ? "now has" : "already had"} version ${version}`;
    });
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
  return { problems, done };
}

function main(args) {
  const tags = readOptions(args, [], true)?.files ?? [];
  if (tags.length !== 1 || tags[0] === "") {
    console.error("usage: node release/publish.mjs <tag>");
    return 1;
  }
  const [tag] = tags;
  // In a fork, this would look at the releases of the real repository.
  const here = process.env.GITHUB_REPOSITORY ?? REPOSITORY;
  if (tag.startsWith(START) && here !== REPOSITORY) {
    return report([`this is ${here}, but the app looks for updates in ${REPOSITORY}`]);
  }
  const problems = [];
  const pubkey = attempt(problems, "tauri.release.conf.json", () => {
    return JSON.parse(decodeUtf8(readFileSync(CONFIG))).plugins.updater.pubkey;
  });
  if (problems.length > 0) {
    return report(problems);
  }
  const result = publish({ tag, pubkey, gh: runGh });
  if (result.problems.length === 0) {
    console.log(oneLine(result.done));
  }
  return report(result.problems);
}

if (isMain(import.meta.url)) {
  process.exitCode = main(process.argv.slice(2));
}
