import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  chmodSync,
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

import { makeSigner } from "./lib/test-signer.mjs";
import { releaseFiles } from "./manifest.mjs";
import { checkLockFile } from "./npm-licences.mjs";
import { downloadUrl, publish, publishedFiles, stableText } from "./publish.mjs";

const RELEASE = fileURLToPath(new URL(".", import.meta.url));
const SCRIPT = join(RELEASE, "publish.mjs");

// As texts, the first one would be the higher one.
const OLD = "0.1.9";
const NEW = "0.1.10";
const OLD_TAG = `desktop-v${OLD}`;
const NEW_TAG = `desktop-v${NEW}`;
const STABLE = "desktop-stable";
const MANIFEST = "latest.json";
const KEY_FILE = "update-key.pub";

const signer = makeSigner();
const KEY = signer.newKey("test");
const OTHER_KEY = signer.newKey("other");

// Made up, except for what shows the kind of the file.
function contentOf(kind, version) {
  const text = Buffer.from(`the ${kind} of ${version}`);
  const imageEnd = Buffer.alloc(512);
  imageEnd.write("koly");
  return {
    dmg: Buffer.concat([text, imageEnd]),
    app: Buffer.concat([Buffer.from([0x1f, 0x8b, 0x08, 0x00]), text]),
    exe: Buffer.concat([Buffer.from("MZ"), text]),
    deb: Buffer.concat([Buffer.from("!<arch>\ndebian-binary   "), text]),
  }[kind];
}

// The files of a whole release by their names, made with the real scripts.
function makeFiles(version, { key = "test", notes = "What is new" } = {}) {
  const root = mkdtempSync(join(tmpdir(), "publish-files-"));
  try {
    const dir = join(root, "files");
    mkdirSync(dir);
    for (const [kind, name] of Object.entries(releaseFiles(version))) {
      const path = join(dir, name);
      writeFileSync(path, contentOf(kind, version));
      if (kind !== "dmg") {
        signer.sign(key, path, version);
      }
    }
    const notesFile = join(root, "notes.txt");
    writeFileSync(notesFile, notes);
    const args = ["--version", version, "--notes", notesFile, "--dir", dir];
    const base = `https://github.com/occupysaas/signxline/releases/download/desktop-v${version}`;
    const { stderr } = spawnSync(
      process.execPath,
      [join(RELEASE, "manifest.mjs"), ...args, "--base-url", base],
      { encoding: "utf8" },
    );
    assert.equal(stderr, "");
    return new Map(readdirSync(dir).map((name) => [name, readFileSync(join(dir, name))]));
  } finally {
    rmSync(root, { recursive: true });
  }
}

const FILES = { [OLD]: makeFiles(OLD), [NEW]: makeFiles(NEW) };

// The pretend GitHub

const whole = (bytes) => ({ state: "uploaded", bytes: Buffer.from(bytes) });
// What an upload that broke off leaves.
const BROKEN_FILE = { state: "starter", bytes: Buffer.alloc(0) };

function assetsOf(files) {
  return new Map([...files].map(([name, bytes]) => [name, whole(bytes)]));
}

function releaseOf(version, { files = FILES[version], ...changes } = {}) {
  return {
    tag: `desktop-v${version}`,
    isDraft: false,
    isPrerelease: true,
    isImmutable: false,
    title: `signxline desktop ${version}`,
    notes: "What is new",
    assets: assetsOf(files),
    ...changes,
  };
}

// `assets` replaces single files, and null removes one.
function stableOf(version, { assets = {}, ...changes } = {}) {
  const all = new Map([
    [MANIFEST, whole(FILES[version].get(MANIFEST))],
    [KEY_FILE, whole(KEY)],
    ...Object.entries(assets),
  ]);
  return {
    tag: STABLE,
    isDraft: false,
    isPrerelease: true,
    isImmutable: false,
    title: "signxline desktop",
    notes: stableText(version),
    assets: new Map([...all].filter(([, asset]) => asset !== null)),
    ...changes,
  };
}

const SERVER = {
  tag: "v1.0.0",
  isDraft: false,
  isPrerelease: false,
  isImmutable: false,
  title: "signxline 1.0.0",
  notes: "The server",
  assets: assetsOf(new Map([["signxline.tar.gz", "x"]])),
};

const LIST = [
  "api",
  "--paginate",
  "--jq",
  ".[] | {tag: .tag_name, isDraft: .draft, isPrerelease: .prerelease, isImmutable: .immutable," +
    " assets: [.assets[] | {name, state}]} | tojson",
  "repos/occupysaas/signxline/releases?per_page=100",
];

const TAGS = [
  "api",
  "--paginate",
  "--jq",
  ".[].ref",
  "repos/occupysaas/signxline/git/matching-refs/tags/desktop-stable",
];

const OPTIONS = {
  repo: { type: "string" },
  dir: { type: "string" },
  pattern: { type: "string", multiple: true },
  title: { type: "string" },
  "notes-file": { type: "string" },
  draft: { type: "boolean" },
  prerelease: { type: "boolean" },
  yes: { type: "boolean" },
};

const FAILURE = "made-up failure";

// Releases in memory, and a function that does what `gh` would do with them. It knows only
// the commands and options that the script uses, and any other one is an error.
//
// - `tags`: git tags beside those of the published releases
// - `makesImmutable`: the setting "immutable releases" of the repository
// - `usedTags`: those of immutable releases that were deleted. GitHub never takes them again.
function pretendGitHub(given, { tags: more = [], makesImmutable = false, usedTags = [] } = {}) {
  const releases = given.map((release) => ({ ...release, assets: new Map(release.assets) }));
  const live = releases.filter(({ isDraft }) => !isDraft).map(({ tag }) => tag);
  const tags = new Set([...live, ...more]);
  const calls = [];
  let failure = { at: null, how: null };

  const find = (tag) => {
    const found = releases.filter((release) => release.tag === tag);
    const release = found.find(({ isDraft }) => !isDraft) ?? found[0];
    if (release === undefined) {
      throw new Error(`release not found: ${tag}`);
    }
    return release;
  };
  const findChangeable = (tag) => {
    const release = find(tag);
    assert.ok(release.isImmutable !== true, `${tag} is immutable`);
    return release;
  };
  const texts = (options) => ({
    isPrerelease: options.prerelease === true,
    title: options.title,
    notes: readFileSync(options["notes-file"], "utf8"),
  });

  // With the options that each one must have.
  const commands = {
    create: [
      ["draft", "notes-file", "prerelease", "title"],
      (tag, options, files) => {
        assert.deepEqual(files, []);
        assert.ok(!usedTags.includes(tag), `${tag} was used by an immutable release`);
        const release = { tag, isDraft: true, isImmutable: false, ...texts(options) };
        releases.push({ ...release, assets: new Map() });
      },
    ],
    download: [
      ["dir", "pattern"],
      (tag, { dir, pattern }, files) => {
        assert.deepEqual(files, []);
        const { assets } = find(tag);
        for (const name of pattern) {
          assert.equal(assets.get(name)?.state, "uploaded", name);
          writeFileSync(join(dir, name), assets.get(name).bytes);
        }
      },
    ],
    "delete-asset": [
      ["yes"],
      (tag, _, files) => {
        assert.equal(files.length, 1);
        assert.ok(findChangeable(tag).assets.delete(files[0]), `${files[0]} isn't there`);
      },
    ],
    upload: [
      [],
      (tag, _, files, isHalfway) => {
        assert.equal(files.length, 1);
        const { assets } = findChangeable(tag);
        const name = basename(files[0]);
        assert.ok(!assets.has(name), `${name} is already there`);
        assets.set(name, isHalfway ? BROKEN_FILE : whole(readFileSync(files[0])));
      },
    ],
    edit: [
      ["notes-file", "prerelease", "title"],
      (tag, options, files) => {
        assert.deepEqual(files, []);
        const release = findChangeable(tag);
        // Only publishing makes a release immutable, and only then GitHub makes the tag.
        const isImmutable = release.isDraft ? makesImmutable : release.isImmutable;
        Object.assign(release, texts(options), { isDraft: false, isImmutable });
        tags.add(tag);
      },
    ],
  };

  const run = (args, isHalfway) => {
    if (args[0] === "api" && args.at(-1) === TAGS.at(-1)) {
      assert.deepEqual(args, TAGS);
      const found = [...tags].filter((tag) => tag.startsWith(STABLE));
      return found.map((tag) => `refs/tags/${tag}\n`).join("");
    }
    if (args[0] === "api") {
      assert.deepEqual(args, LIST);
      const lines = releases.map(({ title: _, notes: __, assets, ...release }) => {
        const list = [...assets].map(([name, { state }]) => ({ name, state }));
        return `${JSON.stringify({ ...release, assets: list })}\n`;
      });
      return lines.join("");
    }
    assert.equal(args[0], "release");
    assert.ok(Object.hasOwn(commands, args[1]), args[1]);
    const [needed, command] = commands[args[1]];
    // `parseArgs` has no values for these.
    const isLive = args.includes("--draft=false");
    assert.equal(isLive, args[1] === "edit");
    const { values, positionals } = parseArgs({
      args: args.slice(2).filter((arg) => arg !== "--draft=false"),
      options: OPTIONS,
      allowPositionals: true,
    });
    const { repo, ...options } = values;
    assert.equal(repo, "occupysaas/signxline");
    assert.deepEqual(Object.keys(options).sort(), needed);
    const [tag, ...files] = positionals;
    command(tag, options, files, isHalfway);
    return "";
  };

  return {
    releases,
    calls,
    // The call with this number fails: "before" it does anything, "halfway", or "after" it
    // has done everything, when only the answer gets lost.
    failAt(at, how) {
      failure = { at, how };
    },
    gh(args) {
      const how = calls.length === failure.at ? failure.how : null;
      calls.push(args);
      if (how === "before") {
        throw new Error(FAILURE);
      }
      const output = run(args, how === "halfway");
      if (how !== null) {
        throw new Error(FAILURE);
      }
      return output;
    },
    // Everything that someone could see, in a form that can be compared.
    state() {
      const list = releases.map((release) => {
        const assets = [...release.assets].map(([name, { state, bytes }]) => [
          name,
          `${state} ${createHash("sha256").update(bytes).digest("hex")}`,
        ]);
        return { ...release, assets: Object.fromEntries(assets) };
      });
      return { releases: list, tags: [...tags].sort() };
    },
  };
}

function stateOf(releases, options) {
  return pretendGitHub(releases, options).state();
}

function run(github, tag, pubkey = KEY) {
  const result = publish({ tag, pubkey, gh: github.gh });
  for (const args of github.calls) {
    const dir = args.indexOf("--dir");
    assert.ok(dir === -1 || !existsSync(args[dir + 1]), "the temporary folder is still there");
  }
  return result;
}

function assertPublished(releases, tag, expected, options) {
  const github = pretendGitHub(releases, options);
  const { problems } = run(github, tag);
  assert.deepEqual(problems, []);
  assert.deepEqual(github.state(), stateOf(expected, options));
  return github;
}

// Nothing is changed, not even for a moment.
function assertRefused(releases, tag, expected, { pubkey = KEY, ...options } = {}) {
  const github = pretendGitHub(releases, options);
  const { problems } = run(github, tag, pubkey);
  assert.deepEqual(problems, expected.map((problem) => `${tag}: ${problem}`));
  const isReading = ([group, command]) => group === "api" || command === "download";
  assert.deepEqual(github.calls.filter((args) => !isReading(args)), []);
  assert.deepEqual(github.state(), stateOf(releases, options));
}

function commandsOf({ calls }) {
  const names = new Map([
    [LIST.at(-1), "list"],
    [TAGS.at(-1), "tags"],
  ]);
  return calls.map((args) => names.get(args.at(-1)) ?? `${args[1]} ${args[2]}`);
}

function withFile(files, name, change) {
  const changed = new Map(files);
  changed.set(name, change(Buffer.from(files.get(name))));
  return changed;
}

// Going live

test("release_has_exactly_these_files", () => {
  const expected = [
    "SHA256SUMS",
    "latest.json",
    "signxline_0.1.10_amd64.deb",
    "signxline_0.1.10_amd64.deb.sig",
    "signxline_0.1.10_universal.app.tar.gz",
    "signxline_0.1.10_universal.app.tar.gz.sig",
    "signxline_0.1.10_universal.dmg",
    "signxline_0.1.10_x64-setup.exe",
    "signxline_0.1.10_x64-setup.exe.sig",
  ];
  assert.deepEqual(publishedFiles(NEW).sort(), expected);
  assert.deepEqual([...FILES[NEW].keys()].sort(), expected);
});

test("first_release_creates_stable", () => {
  const before = [SERVER, releaseOf(OLD)];
  const github = assertPublished(before, OLD_TAG, [...before, stableOf(OLD)]);
  // It is a draft until everything is in it.
  assert.deepEqual(commandsOf(github), [
    "list",
    `download ${OLD_TAG}`,
    "tags",
    `create ${STABLE}`,
    `upload ${STABLE}`,
    `upload ${STABLE}`,
    `edit ${STABLE}`,
  ]);
});

test("newer_version_goes_live", () => {
  const releases = [SERVER, releaseOf(OLD), releaseOf(NEW)];
  const github = assertPublished([...releases, stableOf(OLD)], NEW_TAG, [
    ...releases,
    stableOf(NEW),
  ]);
  assert.deepEqual(commandsOf(github), [
    "list",
    `download ${NEW_TAG}`,
    `download ${STABLE}`,
    `delete-asset ${STABLE}`,
    `upload ${STABLE}`,
    `edit ${STABLE}`,
  ]);
  const { done } = run(pretendGitHub([...releases, stableOf(OLD)]), NEW_TAG);
  assert.equal(done, "desktop-stable now has version 0.1.10");
});

test("page_has_the_link_and_the_note", () => {
  const text = stableText(NEW);
  const link = "(https://github.com/occupysaas/signxline/releases/tag/desktop-v0.1.10)";
  assert.ok(text.includes(link), text);
  assert.match(text, /WebView2/);

  // It is the page that the app opens, and the address that it asks.
  const read = (name) => readFileSync(new URL(`../src-tauri/${name}`, import.meta.url), "utf8");
  const releases = "https://github.com/occupysaas/signxline/releases";
  assert.ok(read("src/commands.rs").includes(`"${releases}/tag/${STABLE}"`));
  const { endpoints } = JSON.parse(read("tauri.release.conf.json")).plugins.updater;
  assert.deepEqual(endpoints, [`${downloadUrl(STABLE)}/${MANIFEST}`]);
});

test("lower_version_is_refused", () => {
  const releases = [releaseOf(OLD), releaseOf(NEW)];
  const lower = "version 0.1.9 is lower than 0.1.10 in desktop-stable";
  assertRefused([...releases, stableOf(NEW)], OLD_TAG, [lower]);
  assertRefused([...releases, stableOf(NEW, { isDraft: true })], OLD_TAG, [lower]);
});

test("same_version_can_be_repeated", () => {
  const releases = [releaseOf(OLD), releaseOf(NEW)];
  // The last step of the earlier run is missing.
  const before = stableOf(NEW, { notes: stableText(OLD) });
  const expected = [...releases, stableOf(NEW)];
  const github = assertPublished([...releases, before], NEW_TAG, expected);
  assert.deepEqual(commandsOf(github), [
    "list",
    `download ${NEW_TAG}`,
    `download ${STABLE}`,
    `edit ${STABLE}`,
  ]);
  const second = run(github, NEW_TAG);
  assert.deepEqual(second, {
    problems: [],
    done: "desktop-stable already had version 0.1.10",
  });
  assert.deepEqual(github.state(), stateOf(expected));
});

test("same_version_changed_is_refused", () => {
  const other = withFile(FILES[NEW], MANIFEST, (bytes) => {
    const manifest = JSON.parse(bytes);
    manifest.notes = "Other notes";
    return Buffer.from(`${JSON.stringify(manifest, null, 2)}\n`);
  });
  const changed = ["desktop-stable already has version 0.1.10, with another latest.json"];
  // It is a good release by itself.
  const releases = [releaseOf(NEW, { files: other })];
  assertPublished([...releases, stableOf(OLD)], NEW_TAG, [
    ...releases,
    stableOf(NEW, { assets: { [MANIFEST]: whole(other.get(MANIFEST)) } }),
  ]);
  assertRefused([...releases, stableOf(NEW)], NEW_TAG, changed);

  const space = whole(Buffer.concat([FILES[NEW].get(MANIFEST), Buffer.from("\n")]));
  const stable = stableOf(NEW, { assets: { [MANIFEST]: space } });
  assertRefused([releaseOf(NEW), stable], NEW_TAG, changed);
});

test("wrong_prerelease_setting_of_stable_is_put_right", () => {
  const before = stableOf(NEW, { isPrerelease: false });
  assertPublished([releaseOf(NEW), before], NEW_TAG, [releaseOf(NEW), stableOf(NEW)]);
});

test("first_draft_is_completed", () => {
  const releases = [releaseOf(OLD), releaseOf(NEW)];
  const expected = [...releases, stableOf(NEW)];
  const states = [null, BROKEN_FILE];
  for (const key of [...states, whole(KEY)]) {
    for (const manifest of [...states, ...[OLD, NEW].map((v) => whole(FILES[v].get(MANIFEST)))]) {
      const assets = { [KEY_FILE]: key, [MANIFEST]: manifest };
      const draft = stableOf(OLD, { isDraft: true, isPrerelease: false, assets });
      assertPublished([...releases, draft], NEW_TAG, expected);
    }
  }
});

// What is refused

const OTHER_KEY_THERE =
  "the public key is not the one in desktop-stable, and apps in use only know that one";

test("changed_key_is_refused", () => {
  // In the configuration and for the signatures, so the release alone is good.
  const releases = [releaseOf(NEW, { files: makeFiles(NEW, { key: "other" }) })];
  for (const isDraft of [false, true]) {
    const stable = stableOf(OLD, { isDraft });
    assertRefused([...releases, stable], NEW_TAG, [OTHER_KEY_THERE], { pubkey: OTHER_KEY });
  }
  // Only for the signatures.
  const { dmg: _, ...signed } = releaseFiles(NEW);
  const problems = Object.values(signed).map((name) => `${name}: signed with another key`);
  assertRefused([...releases, stableOf(OLD)], NEW_TAG, problems);

  // In `desktop-stable`, with the same version and a lower one.
  for (const version of [OLD, NEW]) {
    for (const text of [OTHER_KEY, "", "x"]) {
      const stable = stableOf(version, { assets: { [KEY_FILE]: whole(text) } });
      assertRefused([releaseOf(NEW), stable], NEW_TAG, [OTHER_KEY_THERE]);
    }
  }
});

test("key_that_was_put_back_with_a_line_end_is_the_same", () => {
  const assets = { [KEY_FILE]: whole(`${KEY}\n`) };
  assertPublished([releaseOf(NEW), stableOf(OLD, { assets })], NEW_TAG, [
    releaseOf(NEW),
    stableOf(NEW, { assets }),
  ]);
});

function missing(names) {
  return (
    `desktop-stable has no ${names}. Put back what was there by hand, as` +
    " docs/desktop-release.md describes, and start this again"
  );
}

test("missing_manifest_or_key_is_an_error", () => {
  for (const asset of [null, BROKEN_FILE]) {
    for (const [assets, names] of [
      [{ [MANIFEST]: asset }, "latest.json"],
      [{ [KEY_FILE]: asset }, "update-key.pub"],
      [{ [MANIFEST]: asset, [KEY_FILE]: asset }, "latest.json and no update-key.pub"],
    ]) {
      // Also for the version that was there.
      for (const version of [OLD, NEW]) {
        const stable = stableOf(version, { assets });
        assertRefused([releaseOf(NEW), stable], NEW_TAG, [missing(names)]);
      }
    }
  }
});

test("deleted_stable_is_not_the_first_time", () => {
  const gone =
    "the release desktop-stable is gone, but its git tag is there, so it was live. Make a draft" +
    " with that tag by hand, put back the latest.json and the update-key.pub that were there," +
    " as docs/desktop-release.md describes, and start this again";
  for (const version of [OLD, NEW]) {
    assertRefused([releaseOf(version)], `desktop-v${version}`, [gone], { tags: [STABLE] });
  }
  // Then the maintainer does what the message says.
  const draft = stableOf(OLD, { isDraft: true, title: "x", notes: "" });
  const tags = [STABLE];
  assertPublished([releaseOf(NEW), draft], NEW_TAG, [releaseOf(NEW), stableOf(NEW)], { tags });

  // GitHub gives all tags that start with the name.
  const others = { tags: [`${STABLE}-old`, `${STABLE}2`] };
  assertPublished([releaseOf(NEW)], NEW_TAG, [releaseOf(NEW), stableOf(NEW)], others);
});

test("live_stable_that_was_made_a_draft_is_not_the_first_time", () => {
  const options = { tags: [STABLE] };
  const stable = (version, assets = {}) => stableOf(version, { isDraft: true, assets });
  const releases = [releaseOf(OLD), releaseOf(NEW)];
  // With its files, it goes live again, by the same rules as before.
  const expected = [...releases, stableOf(NEW)];
  for (const version of [OLD, NEW]) {
    assertPublished([...releases, stable(version)], NEW_TAG, expected, options);
  }
  const lower = "version 0.1.9 is lower than 0.1.10 in desktop-stable";
  assertRefused([...releases, stable(NEW)], OLD_TAG, [lower], options);

  for (const asset of [null, BROKEN_FILE]) {
    for (const [assets, names] of [
      [{ [MANIFEST]: asset }, "latest.json"],
      [{ [KEY_FILE]: asset }, "update-key.pub"],
      [{ [MANIFEST]: asset, [KEY_FILE]: asset }, "latest.json and no update-key.pub"],
    ]) {
      assertRefused([...releases, stable(OLD, assets)], NEW_TAG, [missing(names)], options);
    }
  }
});

const IMMUTABLE_RELEASE =
  'GitHub doesn\'t say that this release can be changed. Switch "immutable releases" off for' +
  " the repository and its organisation. This release stays as it is, so then release a new" +
  " version. Nothing was changed";
const IMMUTABLE_STABLE =
  "GitHub doesn't say that desktop-stable can be changed, so it can't get the new latest.json." +
  " Nothing was changed. See docs/desktop-release.md";

test("immutable_release_is_refused", () => {
  // Undefined is a field that isn't there.
  for (const isImmutable of [true, null, undefined, "false", 0]) {
    const release = releaseOf(NEW, { isImmutable });
    for (const rest of [
      // The first time, a first draft and a live one.
      [],
      [stableOf(OLD, { isDraft: true })],
      [stableOf(OLD)],
    ]) {
      const options = { makesImmutable: true };
      assertRefused([release, ...rest], NEW_TAG, [IMMUTABLE_RELEASE], options);
    }
  }
  // The setting is off again, and there is a new version.
  const releases = [releaseOf(OLD, { isImmutable: true }), releaseOf(NEW)];
  assertPublished(releases, NEW_TAG, [...releases, stableOf(NEW)]);
});

test("immutable_stable_is_refused", () => {
  for (const isImmutable of [true, null, undefined, "false", 0]) {
    for (const version of [OLD, NEW]) {
      for (const isDraft of [false, true]) {
        const stable = stableOf(version, { isImmutable, isDraft });
        assertRefused([releaseOf(NEW), stable], NEW_TAG, [IMMUTABLE_STABLE]);
      }
    }
  }
});

// Otherwise the two tests above would show nothing.
test("pretend_github_keeps_immutable_releases", () => {
  const releases = [releaseOf(OLD), stableOf(OLD, { isDraft: true })];
  const github = pretendGitHub(releases, { makesImmutable: true });
  // The setting was switched on after the desktop release, which is why this isn't refused.
  assert.deepEqual(run(github, OLD_TAG).problems, []);
  const stable = github.releases.at(-1);
  assert.equal(stable.isImmutable, true);

  const before = github.state();
  const call = (command, ...args) => [
    "release",
    command,
    STABLE,
    "--repo",
    "occupysaas/signxline",
    ...args,
  ];
  const texts = ["--prerelease", "--title", "x", "--notes-file", SCRIPT];
  for (const args of [
    call("upload", SCRIPT),
    call("delete-asset", MANIFEST, "--yes"),
    call("edit", "--draft=false", ...texts),
  ]) {
    assert.throws(() => github.gh(args), { message: "desktop-stable is immutable" });
  }
  assert.deepEqual(github.state(), before);

  // Even without the release and its tag, the name is lost.
  const used = pretendGitHub([releaseOf(NEW)], { usedTags: [STABLE] });
  assert.deepEqual(run(used, NEW_TAG).problems, [
    `${NEW_TAG}: desktop-stable was used by an immutable release`,
  ]);
  assert.deepEqual(used.state(), stateOf([releaseOf(NEW)]));
});

test("unreadable_version_in_stable_is_refused", () => {
  for (const text of ["[]", "{}", '{"version":"1"}', '{"version":10}']) {
    const stable = stableOf(OLD, { assets: { [MANIFEST]: whole(text) } });
    const problem = "latest.json in desktop-stable has no version";
    assertRefused([releaseOf(NEW), stable], NEW_TAG, [problem]);
  }
  const stable = stableOf(OLD, { assets: { [MANIFEST]: whole("x") } });
  const { problems } = run(pretendGitHub([releaseOf(NEW), stable]), NEW_TAG);
  assert.equal(problems.length, 1);
});

test("changed_file_is_refused", () => {
  const assertBad = (files, name) => {
    for (const rest of [[], [stableOf(OLD)]]) {
      const releases = [releaseOf(NEW, { files }), ...rest];
      const github = pretendGitHub(releases);
      const { problems } = run(github, NEW_TAG);
      assert.ok(problems.length > 0, name);
      assert.ok(problems.some((problem) => problem.includes(name)), `${name}: ${problems}`);
      assert.ok(problems.every((problem) => problem.startsWith(`${NEW_TAG}: `)));
      assert.deepEqual(github.state(), stateOf(releases));
    }
  };
  for (const name of FILES[NEW].keys()) {
    const files = withFile(FILES[NEW], name, (bytes) => {
      bytes[bytes.length >> 1] ^= 1;
      return bytes;
    });
    // A changed signature is a problem of its file.
    assertBad(files, name.replace(/\.sig$/, ""));
  }

  // Other files with their own good signatures, under the name of the installer.
  const { exe, deb } = releaseFiles(NEW);
  for (const [version, name, problem] of [
    [OLD, releaseFiles(OLD).exe, "signed for version 0.1.9, not 0.1.10"],
    [NEW, deb, "the content is not that of a program for Windows"],
  ]) {
    const files = new Map(FILES[NEW]);
    for (const end of ["", ".sig"]) {
      files.set(`${exe}${end}`, FILES[version].get(`${name}${end}`));
    }
    assertBad(files, `${exe}: ${problem}`);
  }

  for (const [from, to] of [
    [`"version": "${NEW}"`, '"version": "0.1.11"'],
    ["https://github.com/occupysaas/", "https://github.com/someone-else/"],
  ]) {
    const files = withFile(FILES[NEW], MANIFEST, (bytes) => {
      const text = bytes.toString();
      assert.ok(text.includes(from));
      return Buffer.from(text.replace(from, to));
    });
    assertBad(files, MANIFEST);
  }
});

test("missing_and_additional_files_are_refused", () => {
  for (const name of FILES[NEW].keys()) {
    const problem = `${name} is missing in the release`;
    const release = releaseOf(NEW);
    release.assets.delete(name);
    assertRefused([release, stableOf(OLD)], NEW_TAG, [problem]);
    release.assets.set(name, BROKEN_FILE);
    assertRefused([release, stableOf(OLD)], NEW_TAG, [problem]);
  }
  const more = releaseOf(NEW);
  more.assets.set("signxline-setup.exe", whole("MZ"));
  assertRefused([more], NEW_TAG, ["signxline-setup.exe must not be in the release"]);
});

test("not_a_prerelease_is_refused", () => {
  const problem = "the release is not a pre-release. Make it one, and start this again";
  for (const rest of [[], [stableOf(OLD)]]) {
    assertRefused([releaseOf(NEW, { isPrerelease: false }), ...rest], NEW_TAG, [problem]);
  }
});

test("release_must_be_published", () => {
  const problem = "there is no published release with this tag";
  assertRefused([], NEW_TAG, [problem]);
  assertRefused([SERVER, releaseOf(OLD), stableOf(OLD)], NEW_TAG, [problem]);
  assertRefused([releaseOf(NEW, { isDraft: true }), stableOf(OLD)], NEW_TAG, [problem]);
});

test("second_stable_is_refused", () => {
  const draft = stableOf(OLD, { isDraft: true });
  const problem =
    "there are 2 releases with the tag desktop-stable. Delete the wrong drafts by hand";
  for (const stables of [
    [draft, draft],
    [draft, stableOf(OLD)],
    [stableOf(OLD), draft],
  ]) {
    assertRefused([releaseOf(NEW), ...stables], NEW_TAG, [problem]);
  }
});

const noGitHub = () => assert.fail("GitHub must not be asked");

test("server_release_is_ignored", () => {
  for (const tag of ["v1.0.0", "1.0.0", STABLE, "desktop-1.0.0", "Desktop-v0.1.0", "x"]) {
    const { problems, done } = publish({ tag, pubkey: KEY, gh: noGitHub });
    assert.deepEqual(problems, []);
    assert.equal(done, `nothing to do: ${tag} is not a desktop release`);
  }
});

test("tag_without_a_version_and_empty_key_are_refused", () => {
  for (const tag of ["desktop-v", "desktop-v0.1", "desktop-v0.1.0-rc1", "desktop-v0.1.0/x"]) {
    const { problems } = publish({ tag, pubkey: KEY, gh: noGitHub });
    assert.deepEqual(problems, [`${tag}: not a version after desktop-v`]);
  }
  const { problems } = publish({ tag: NEW_TAG, pubkey: "", gh: noGitHub });
  assert.deepEqual(problems, [
    "the release configuration: not a public key: it has 0 lines instead of 2",
  ]);
});

// Failures

const DRAFT_AGAIN = "live one that was made a draft";

// Each with what is there before. `desktop-stable` is always the last one.
const SITUATIONS = {
  [DRAFT_AGAIN]: [releaseOf(OLD), releaseOf(NEW), stableOf(OLD, { isDraft: true })],
  "first release": [SERVER, releaseOf(NEW)],
  "newer version": [releaseOf(OLD), releaseOf(NEW), stableOf(OLD)],
  "same version": [releaseOf(NEW), stableOf(NEW, { notes: stableText(OLD) })],
  "first draft of an older version": [
    releaseOf(OLD),
    releaseOf(NEW),
    stableOf(OLD, { isDraft: true }),
  ],
  "first draft with broken files": [
    releaseOf(NEW),
    stableOf(NEW, {
      isDraft: true,
      assets: { [MANIFEST]: BROKEN_FILE, [KEY_FILE]: BROKEN_FILE },
    }),
  ],
};

test("can_be_repeated_after_any_step", () => {
  const gaps = {};
  for (const [situation, releases] of Object.entries(SITUATIONS)) {
    const options = situation === DRAFT_AGAIN ? { tags: [STABLE] } : {};
    const good = pretendGitHub(releases, options);
    assert.deepEqual(run(good, NEW_TAG).problems, [], situation);
    const end = good.state();
    const first = releases.at(-1);
    const isLive = first.tag === STABLE && (!first.isDraft || situation === DRAFT_AGAIN);
    gaps[situation] = 0;

    for (const [at, [, command]] of good.calls.entries()) {
      const isUpload = command === "upload";
      for (const how of isUpload ? ["before", "halfway", "after"] : ["before", "after"]) {
        const where = `${situation}: call ${at} (${command}) fails ${how}`;
        const github = pretendGitHub(releases, options);
        github.failAt(at, how);
        assert.deepEqual(run(github, NEW_TAG).problems, [`${NEW_TAG}: ${FAILURE}`], where);
        assert.equal(github.calls.length, at + 1, where);

        // The one place where the file is deleted and the new one isn't there yet.
        const isGap =
          isLive && (isUpload ? how !== "after" : command === "delete-asset" && how === "after");
        // What apps in use see now: the old version, the new one, or nothing in the gap.
        const stable = github.releases.find(({ tag }) => tag === STABLE);
        if (stable !== undefined && !stable.isDraft) {
          const manifest = stable.assets.get(MANIFEST);
          const isWhole = manifest?.state === "uploaded";
          assert.equal(isWhole, !isGap, where);
          const known = [OLD, NEW].map((version) => FILES[version].get(MANIFEST));
          assert.ok(!isWhole || known.some((bytes) => bytes.equals(manifest.bytes)), where);
          assert.equal(stable.assets.get(KEY_FILE).bytes.toString(), KEY, where);
        }

        github.failAt(null, null);
        if (isGap) {
          gaps[situation]++;
          const before = github.state();
          const { problems } = run(github, NEW_TAG);
          assert.deepEqual(problems, [`${NEW_TAG}: ${missing("latest.json")}`], where);
          assert.deepEqual(github.state(), before, where);
          // What the maintainer then does by hand.
          stable.assets.delete(MANIFEST);
          stable.assets.set(MANIFEST, first.assets.get(MANIFEST));
        }
        assert.deepEqual(run(github, NEW_TAG).problems, [], where);
        assert.deepEqual(github.state(), end, where);
      }
    }
  }
  // After deleting, before uploading, and halfway. Everything else repairs itself.
  assert.deepEqual(gaps, {
    [DRAFT_AGAIN]: 3,
    "first release": 0,
    "newer version": 3,
    "same version": 0,
    "first draft of an older version": 0,
    "first draft with broken files": 0,
  });
});

// The command

function runScript(script, args, values = {}) {
  const { GITHUB_REPOSITORY: _, ...env } = process.env;
  return spawnSync(process.execPath, [script, ...args], {
    encoding: "utf8",
    env: { ...env, ...values },
  });
}

test("command_ignores_other_tags_and_forks", () => {
  for (const values of [{}, { GITHUB_REPOSITORY: "someone/signxline" }]) {
    const other = runScript(SCRIPT, ["v1.0.0"], values);
    assert.equal(other.stderr, "");
    assert.equal(other.stdout, "nothing to do: v1.0.0 is not a desktop release\n");
    assert.equal(other.status, 0);
  }
  const fork = runScript(SCRIPT, [NEW_TAG], { GITHUB_REPOSITORY: "someone/signxline" });
  assert.equal(
    fork.stderr,
    "this is someone/signxline, but the app looks for updates in occupysaas/signxline\n",
  );
  assert.equal(fork.stdout, "");
  assert.equal(fork.status, 1);

  for (const args of [[], [""], [NEW_TAG, "x"], ["--tag", NEW_TAG]]) {
    const wrong = runScript(SCRIPT, args);
    assert.equal(wrong.stderr, "usage: node release/publish.mjs <tag>\n");
    assert.equal(wrong.stdout, "");
    assert.equal(wrong.status, 1);
  }
});

// With a program in the place of the real `gh`, and a copy of the scripts, because the real
// configuration may have no key yet.
const notOnWindows = { skip: process.platform === "win32" };

test("command_calls_gh", notOnWindows, (t) => {
  const dir = mkdtempSync(join(tmpdir(), "publish-command-"));
  t.after(() => rmSync(dir, { recursive: true }));
  mkdirSync(join(dir, "release"));
  for (const name of ["publish.mjs", "manifest.mjs", "verify.mjs", "lib"]) {
    cpSync(join(RELEASE, name), join(dir, "release", name), { recursive: true });
  }
  mkdirSync(join(dir, "src-tauri"));
  const config = { plugins: { updater: { pubkey: KEY } } };
  writeFileSync(join(dir, "src-tauri", "tauri.release.conf.json"), JSON.stringify(config));
  const bin = join(dir, "bin");
  mkdirSync(bin);
  const runWith = (line) => {
    const program = join(bin, "gh");
    writeFileSync(program, `#!/bin/sh\nprintf '%s\\n' "$@" > "${dir}/args"\n${line}\n`);
    chmodSync(program, 0o755);
    const values = { PATH: `${bin}:${process.env.PATH}` };
    return runScript(join(dir, "release", "publish.mjs"), [NEW_TAG], values);
  };

  const empty = runWith("exit 0");
  assert.equal(empty.stderr, `${NEW_TAG}: there is no published release with this tag\n`);
  assert.equal(empty.status, 1);
  assert.deepEqual(readFileSync(join(dir, "args"), "utf8").trimEnd().split("\n"), LIST);

  const failed = runWith("echo 'HTTP 502' >&2; exit 1");
  assert.equal(failed.stderr, `${NEW_TAG}: gh api --paginate: HTTP 502\n`);
  assert.equal(failed.stdout, "");
  assert.equal(failed.status, 1);
});

// The command line that signs

test("signer_has_the_same_version", () => {
  const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
  const app = JSON.parse(read("../package.json"));
  const own = JSON.parse(read("signer/package.json"));
  const name = "@tauri-apps/cli";
  const version = app.devDependencies[name];
  assert.match(version, /^\d+\.\d+\.\d+$/);
  // All of it, so there is no script either.
  assert.deepEqual(own, {
    name: "signxline-desktop-signer",
    private: true,
    version: "0.0.0",
    license: "Apache-2.0",
    devDependencies: { [name]: version },
  });

  // That package and its parts for each platform, as in the lock file of the app.
  const text = read("signer/package-lock.json");
  const { packages } = JSON.parse(text);
  const { "": root, ...others } = packages;
  assert.deepEqual(root.devDependencies, own.devDependencies);
  const appPackages = JSON.parse(read("../package-lock.json")).packages;
  const path = `node_modules/${name}`;
  const parts = Object.keys(appPackages[path].optionalDependencies);
  assert.ok(parts.length > 0);
  const paths = [path, ...parts.map((part) => `node_modules/${part}`)];
  assert.deepEqual(others, Object.fromEntries(paths.map((key) => [key, appPackages[key]])));
  assert.ok(Object.values(others).every((entry) => entry.version === version));
  assert.deepEqual(checkLockFile(text), { checked: paths.length, rejected: [] });
});
