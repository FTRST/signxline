// The parts of the update test that need no build. `node release/update-test.mjs` is the
// test itself.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";

import { checkConfigs, checkFolder, mergeConfigs } from "./check-config.mjs";
import { LOG, waitFor } from "./lib/app.mjs";
import { makeSigner } from "./lib/test-signer.mjs";
import { releaseFiles } from "./manifest.mjs";
import {
  CASES,
  checkNoInstallation,
  checkOffers,
  checkRegistry,
  describeMachine,
  filesOf,
  findProcesses,
  isUpdateOver,
  judgeInstalled,
  judgeLog,
  judgeRequests,
  makeManifest,
  makeOffers,
  MARKER,
  NEW,
  NOTICE_CASES,
  OLD,
  plainVersion,
  plistVersion,
  runCase,
  startServer,
  stopAfter,
  testConfig,
} from "./update-test.mjs";

const SCRIPT = fileURLToPath(new URL("update-test.mjs", import.meta.url));
const MANIFEST_SCRIPT = fileURLToPath(new URL("manifest.mjs", import.meta.url));
const SOURCE = new URL("../src-tauri/", import.meta.url);
const FIXED_CONFIG = "tauri.update-test.conf.json";

function readSource(name) {
  return readFileSync(new URL(name, SOURCE), "utf8");
}

function folder(t) {
  const dir = mkdtempSync(join(tmpdir(), "update-test-test-"));
  t.after(() => rmSync(dir, { recursive: true }));
  return dir;
}

// Made-up update files with real signatures.
const DATA = { [OLD]: Buffer.from("the old version"), [NEW]: Buffer.from("the new version") };
const SIGNED = (() => {
  const dir = mkdtempSync(join(tmpdir(), "update-test-signatures-"));
  try {
    const signer = makeSigner();
    const publicKey = signer.newKey("test");
    const otherKey = signer.newKey("other");
    const sign = (key, version, signedFor) => {
      const file = join(dir, "file");
      writeFileSync(file, DATA[version]);
      signer.sign(key, file, signedFor);
      const text = readFileSync(`${file}.sig`, "utf8");
      rmSync(`${file}.sig`);
      return text;
    };
    const signatures = {
      good: sign("test", NEW, NEW),
      old: sign("test", OLD, OLD),
      "no version": sign("test", NEW, null),
      "other key": sign("other", NEW, NEW),
    };
    return { keys: { publicKey, otherKey }, signatures };
  } finally {
    rmSync(dir, { recursive: true });
  }
})();

function offersFor(base, signatures = SIGNED.signatures) {
  return makeOffers({ kind: "exe", base, data: DATA, signatures });
}

// The configuration

test("fixed_configuration_is_that_of_a_release_over_http", () => {
  const fixed = JSON.parse(readSource(FIXED_CONFIG));
  const release = JSON.parse(readSource("tauri.release.conf.json"));
  const { pubkey: _, endpoints: __, ...updater } = release.plugins.updater;
  assert.deepEqual(fixed, {
    $schema: release.$schema,
    plugins: { updater: { dangerousInsecureTransportProtocol: true, ...updater } },
  });
  assert.equal(updater.requireSignedVersion, true);
  // Tauri doesn't read it by itself.
  assert.deepEqual(checkFolder([FIXED_CONFIG]), []);
});

test("release_with_the_fixed_configuration_is_refused", () => {
  const [base, packages, release, fixed] = [
    "tauri.conf.json",
    "tauri.package.conf.json",
    "tauri.release.conf.json",
    FIXED_CONFIG,
  ].map((name) => JSON.parse(readSource(name)));
  release.plugins.updater.pubkey = SIGNED.keys.publicKey;
  assert.deepEqual(checkConfigs([base, packages, release]), []);
  assert.deepEqual(checkConfigs([base, packages, release, fixed]), [
    'plugins.updater must not have "dangerousInsecureTransportProtocol"',
  ]);
});

test("rest_of_the_configuration_is_added", () => {
  const base = JSON.parse(readSource("tauri.conf.json"));
  const fixed = JSON.parse(readSource(FIXED_CONFIG));
  const own = testConfig({
    version: NEW,
    publicKey: SIGNED.keys.publicKey,
    base: "http://127.0.0.1:1234",
    data: "/a b/data",
  });
  const merged = mergeConfigs([base, fixed, own]);
  assert.deepEqual(merged, {
    ...base,
    version: NEW,
    app: { ...base.app, appDirectoriesOverride: "/a b/data" },
    plugins: {
      updater: {
        ...fixed.plugins.updater,
        pubkey: SIGNED.keys.publicKey,
        endpoints: ["http://127.0.0.1:1234/latest.json"],
      },
    },
  });
});

test("marker_is_that_of_the_app", () => {
  const markers = [...readSource("src/update.rs").matchAll(/^const MARKER: &str = "(.*)";\r?$/gm)];
  assert.deepEqual(markers.map((match) => match[1]), [MARKER]);
});

// The offers

test("manifest_is_that_of_a_release", (t) => {
  const dir = folder(t);
  const files = releaseFiles(NEW);
  // `manifest.mjs` looks at what each kind of file begins or ends with.
  const imageEnd = Buffer.alloc(512);
  imageEnd.write("koly");
  const contents = {
    dmg: imageEnd,
    app: Buffer.from([0x1f, 0x8b, 0x08]),
    exe: "MZ",
    deb: "!<arch>\ndebian-binary",
  };
  for (const [kind, name] of Object.entries(files)) {
    writeFileSync(join(dir, name), contents[kind]);
    writeFileSync(join(dir, `${name}.sig`), SIGNED.signatures.good);
  }
  const notes = join(dir, "notes.md");
  writeFileSync(notes, "x");
  const base = "https://example.com/a";
  const args = ["--version", NEW, "--notes", notes, "--base-url", base, "--dir", dir];
  const made = spawnSync(process.execPath, [MANIFEST_SCRIPT, ...args], { encoding: "utf8" });
  assert.equal(made.stderr, "");
  const release = JSON.parse(readFileSync(join(dir, "latest.json"), "utf8"));

  const targets = [];
  for (const kind of ["app", "exe", "deb"]) {
    const url = `${base}/${files[kind]}`;
    const text = makeManifest({ kind, url, signature: SIGNED.signatures.good });
    const { notes, pub_date } = JSON.parse(text);
    const platforms = Object.entries(release.platforms).filter(([, entry]) => entry.url === url);
    const expected = { ...release, notes, pub_date, platforms: Object.fromEntries(platforms) };
    // The order of the keys too.
    assert.equal(text, `${JSON.stringify(expected, null, 2)}\n`);
    targets.push(...platforms.map(([target]) => target));
  }
  assert.deepEqual(targets, Object.keys(release.platforms));
});

test("each_offer_is_bad_in_its_own_way", () => {
  const offers = offersFor("http://127.0.0.1:1234");
  assert.deepEqual(checkOffers(offers, SIGNED.keys), []);
  assert.deepEqual(Object.keys(offers), Object.keys(CASES));

  const setup = `/signxline_${NEW}_x64-setup.exe`;
  for (const [name, offer] of Object.entries(offers)) {
    const isOld = name === "old";
    assert.equal(offer.path, isOld ? `/signxline_${OLD}_x64-setup.exe` : setup);
    const manifest = JSON.parse(offer.manifest);
    // Every one is announced as the new version.
    assert.equal(manifest.version, NEW);
    assert.deepEqual(manifest.platforms, {
      "windows-x86_64": {
        signature: offer.signature,
        url: `http://127.0.0.1:1234${offer.path}`,
      },
    });
    const different = [...offer.data].filter((byte, index) => byte !== DATA[NEW][index]);
    if (isOld) {
      assert.deepEqual(offer.data, DATA[OLD]);
    } else {
      assert.equal(offer.data.length, DATA[NEW].length);
      assert.equal(different.length, name === "changed" ? 1 : 0);
    }
  }
});

test("broken_setup_is_not_taken_for_a_refusal", () => {
  const { signatures, keys } = SIGNED;
  const problems = (changes, otherKeys = {}) =>
    checkOffers(offersFor("http://a", { ...signatures, ...changes }), { ...keys, ...otherKeys });
  const good = "a good signature";

  // Signed for the wrong version, or with the wrong key.
  assert.deepEqual(problems({ good: signatures.old }), [
    `the offer "good" for ${NEW}: the file is not what was signed, expected ${good}`,
  ]);
  assert.deepEqual(problems({ good: signatures["no version"] }), [
    `the offer "good" for ${NEW}: signed without a version, expected ${good}`,
  ]);
  assert.deepEqual(problems({ "no version": signatures.good }), [
    `the offer "no version" for ${NEW}: ${good}, expected signed without a version`,
  ]);
  assert.deepEqual(problems({ "other key": signatures.good }), [
    `the offer "other key" for ${NEW}: ${good}, expected signed with another key`,
    `the offer "other key" for ${NEW}: signed with another key, expected ${good}`,
  ]);
  // Not a signature at all, which the app would refuse too.
  assert.equal(problems({ old: "x" }).length, 2);
  assert.deepEqual(problems({}, { otherKey: keys.publicKey }), [
    `the offer "other key" for ${NEW}: signed with another key, expected ${good}`,
  ]);

  const unchanged = offersFor("http://a");
  unchanged.changed = unchanged.good;
  assert.deepEqual(checkOffers(unchanged, keys), [
    `the offer "changed" for ${NEW}: ${good}, expected the file is not what was signed`,
  ]);
});

// The server

async function get(url, options) {
  const response = await fetch(url, options);
  return { status: response.status, body: Buffer.from(await response.arrayBuffer()) };
}

test("server_has_the_two_files_of_the_case", async (t) => {
  const server = await startServer();
  t.after(() => server.close());
  assert.match(server.base, /^http:\/\/127\.0\.0\.1:\d+$/);

  const offers = offersFor(server.base);
  for (const [name, offer] of Object.entries(offers)) {
    assert.deepEqual(server.serve(filesOf(offer)), []);
    const manifest = await get(`${server.base}/latest.json`);
    assert.equal(manifest.status, 200);
    assert.equal(manifest.body.toString(), offer.manifest, name);
    // At the address that the manifest gives, as the app does it.
    const { url } = JSON.parse(manifest.body).platforms["windows-x86_64"];
    const file = await get(url);
    assert.equal(file.status, 200);
    assert.deepEqual(file.body, offer.data, name);
    const requests = server.serve({});
    assert.deepEqual(requests, ["GET /latest.json", `GET ${offer.path}`]);
    assert.deepEqual(judgeRequests(requests, ["/latest.json", offer.path]), []);
  }
});

test("other_requests_are_refused_and_recorded", async (t) => {
  const server = await startServer();
  t.after(() => server.close());
  const { good, old } = offersFor(server.base);
  const paths = ["/latest.json", good.path];

  for (const [path, method] of [
    ["/", "GET"],
    ["/other", "GET"],
    ["/latest.json?version=1", "GET"],
    ["/constructor", "GET"],
    // Of another case.
    [old.path, "GET"],
    ["/latest.json", "POST"],
  ]) {
    server.serve(filesOf(good));
    for (const expected of paths) {
      assert.equal((await get(`${server.base}${expected}`)).status, 200);
    }
    const { status, body } = await get(`${server.base}${path}`, { method });
    assert.equal(status, 404, path);
    assert.equal(body.length, 0);
    assert.deepEqual(judgeRequests(server.serve({}), paths), [
      `unexpected request: ${method} ${path}`,
    ]);
  }

  // Between two cases there is nothing, and the next one is told.
  assert.equal((await get(`${server.base}/latest.json`)).status, 404);
  assert.deepEqual(server.serve(filesOf(good)), ["GET /latest.json"]);
});

test("each_path_must_be_asked_for_once", () => {
  const paths = ["/latest.json", "/file"];
  assert.deepEqual(judgeRequests(["GET /latest.json", "GET /file"], paths), []);
  assert.deepEqual(judgeRequests([], paths), [
    "the app never sent GET /latest.json",
    "the app never sent GET /file",
  ]);
  assert.deepEqual(judgeRequests(["GET /latest.json"], paths), ["the app never sent GET /file"]);
  // A second download.
  assert.deepEqual(judgeRequests(["GET /latest.json", "GET /file", "GET /file"], paths), [
    "unexpected request: GET /file",
  ]);
  // On Linux, the first one is one too many.
  assert.deepEqual(judgeRequests(["GET /latest.json", "GET /file"], ["/latest.json"]), [
    "unexpected request: GET /file",
  ]);
});

// The log

function line(level, text) {
  return `2026-12-04T12:00:00.000000Z ${level.padStart(5)} ${text}\n`;
}

const LIB = "signxline_desktop_lib";
const FAILED = `${LIB}::update: the update failed:`;
const AVAILABLE = line("INFO", `${LIB}::update: version 0.1.1 is available`);
const INSTALLING = line("INFO", `${LIB}::update: installing version 0.1.1`);
const READY = line("INFO", `${LIB}::commands: page ready`);

function started(version) {
  return (
    line("INFO", `${LIB}: signxline ${version} started`) +
    line("INFO", `${LIB}::update: signxline-update-test-mode ${version}`)
  );
}

function failed(reason) {
  return line("WARN", `${FAILED} ${reason}`);
}

function refusedLog(reason) {
  return started("0.1.0") + AVAILABLE + failed(reason) + READY + started("0.1.0") + READY;
}

// What the app logs for each reason. `update.rs` has a test for the same texts.
const REFUSALS = {
  changed: "BadSignature (Minisign; Minisign(InvalidSignature))",
  old:
    "BadSignature (SignedVersionMismatch; " +
    'SignedVersionMismatch { signed: "0.1.0", announced: "0.1.1" })',
  "no version": "BadSignature (MissingSignedVersion; MissingSignedVersion)",
  "other key": "BadSignature (Minisign; Minisign(UnexpectedKeyId))",
};

const LOGS = {
  good: started("0.1.0") + AVAILABLE + INSTALLING + started("0.1.1") + READY,
  ...Object.fromEntries(
    Object.entries(REFUSALS).map(([name, reason]) => [name, refusedLog(reason)]),
  ),
  notice: started("0.1.0") + AVAILABLE + READY + started("0.1.0") + READY,
};
const ALL_CASES = { ...CASES, ...NOTICE_CASES };

function missing(start, text, count = 0) {
  return `start ${start} must have this line once, not ${count} times: ${text}`;
}

function unexpected(start, text) {
  return `start ${start} has an unexpected line: ${text}`;
}

test("log_of_each_case_fits_only_that_case", () => {
  assert.deepEqual(Object.keys(LOGS), Object.keys(ALL_CASES));
  for (const [name, expected] of Object.entries(ALL_CASES)) {
    for (const [other, log] of Object.entries(LOGS)) {
      const problems = judgeLog(log, expected);
      assert.equal(problems.length === 0, name === other, `${name}, ${other}: ${problems}`);
    }
  }
  // The page may get ready before the app is replaced.
  const log = LOGS.good.replace(AVAILABLE, AVAILABLE + READY);
  assert.deepEqual(judgeLog(log, CASES.good), []);
});

test("another_error_is_found", () => {
  for (const [name, right] of Object.entries(REFUSALS)) {
    const others = Object.values(REFUSALS).filter((reason) => reason !== right);
    for (const wrong of [
      ...others,
      // Without the name that the plugin gives, as a normal build logs it.
      "BadSignature (Minisign)",
      "BadSignature (SignedVersionMismatch)",
      "BadSignature",
      "Offline (Reqwest, not connected; Reqwest(x))",
      right.replace("BadSignature", "Other"),
      `${right} `,
    ]) {
      // The version is right, so only the log can show it.
      assert.deepEqual(judgeLog(refusedLog(wrong), CASES[name]), [
        missing(1, `WARN ${FAILED} ${right}`),
        unexpected(1, `WARN ${FAILED} ${wrong}`),
      ]);
    }
  }
});

test("error_must_be_in_the_right_start", () => {
  const right = REFUSALS.changed;
  const warning = `WARN ${FAILED} ${right}`;

  // In an older part of the log, before this case.
  const old = started("0.1.0") + AVAILABLE + failed(right) + READY;
  assert.deepEqual(judgeLog(old + LOGS.notice, CASES.changed), [
    "starts of the app in the log: 3 instead of 2",
    unexpected(2, `INFO ${LIB}::update: version 0.1.1 is available`),
  ]);
  const rest = failed(right);
  assert.deepEqual(judgeLog(rest + LOGS.notice, CASES.changed), [
    `strange line in the log: ${rest.trimEnd()}`,
    missing(1, warning),
  ]);

  // In the second start.
  assert.deepEqual(judgeLog(LOGS.notice + failed(right), CASES.changed), [
    missing(1, warning),
    unexpected(2, warning),
  ]);

  // Twice.
  const twice = LOGS.changed.replace(failed(right), failed(right).repeat(2));
  assert.deepEqual(judgeLog(twice, CASES.changed), [missing(1, warning, 2)]);
});

test("second_start_is_needed", () => {
  const one = "starts of the app in the log: 1 instead of 2";
  const good = started("0.1.0") + AVAILABLE + INSTALLING;
  assert.deepEqual(judgeLog(good, CASES.good), [one]);
  const changed = started("0.1.0") + AVAILABLE + failed(REFUSALS.changed) + READY;
  assert.deepEqual(judgeLog(changed, CASES.changed), [one]);
  assert.deepEqual(judgeLog("", CASES.good), ["starts of the app in the log: 0 instead of 2"]);
  assert.deepEqual(judgeLog(LOGS.good + started("0.1.1") + READY, CASES.good), [
    "starts of the app in the log: 3 instead of 2",
  ]);

  // It must get as far as the page.
  const ready = "INFO signxline_desktop_lib::commands: page ready";
  assert.deepEqual(judgeLog(changed + started("0.1.0"), CASES.changed), [missing(2, ready)]);
  assert.deepEqual(judgeLog(good + started("0.1.1"), CASES.good), [missing(2, ready)]);
});

test("version_of_each_start_must_be_right", () => {
  // The old app came back after the installation.
  const back = started("0.1.0") + AVAILABLE + INSTALLING + started("0.1.0") + READY;
  assert.deepEqual(judgeLog(back, CASES.good), ["start 2 is version 0.1.0 instead of 0.1.1"]);
  // A refused update is there anyway.
  const changed = started("0.1.0") + AVAILABLE + failed(REFUSALS.changed) + READY;
  assert.deepEqual(judgeLog(changed + started("0.1.1") + READY, CASES.changed), [
    "start 2 is version 0.1.1 instead of 0.1.0",
  ]);
  // Not a build for this test, so it proves nothing.
  const marker = line("INFO", `${LIB}::update: ${MARKER} 0.1.0`);
  assert.deepEqual(judgeLog(LOGS.changed.replace(marker, ""), CASES.changed), [
    missing(1, `INFO ${LIB}::update: ${MARKER} 0.1.0`),
  ]);
});

test("other_warnings_and_steps_are_found", () => {
  for (const [level, text] of [
    ["WARN", `${LIB}::update: the last update didn't finish`],
    ["WARN", "other_crate: x"],
    ["ERROR", `${LIB}::commands: page error: x`],
    ["INFO", `${LIB}::update: installing version 0.1.2`],
  ]) {
    for (const [name, expected] of Object.entries(ALL_CASES)) {
      // At the end, so in the second start, and before that one.
      const added = line(level, text);
      const log = LOGS[name];
      const problem = unexpected(2, `${level} ${text}`);
      assert.deepEqual(judgeLog(log + added, expected), [problem], name);
      const first = judgeLog(log.replace(AVAILABLE, AVAILABLE + added), expected);
      assert.deepEqual(first, [unexpected(1, `${level} ${text}`)], name);
    }
  }
  // Other information is no problem.
  const other = line("INFO", `${LIB}::commands: something new`);
  assert.deepEqual(judgeLog(LOGS.good + other, CASES.good), []);

  // Installed, although the app says that it refused the file.
  const both = LOGS.changed.replace(AVAILABLE, AVAILABLE + INSTALLING);
  assert.deepEqual(judgeLog(both, CASES.changed), [
    unexpected(1, "INFO signxline_desktop_lib::update: installing version 0.1.1"),
  ]);
  // A text of the page can't look like a line of the app.
  const start = line("INFO", `${LIB}: signxline 0.1.1 started`).trimEnd();
  const fake = `${LIB}::commands: page error: ${start}`;
  const first = started("0.1.0") + AVAILABLE + INSTALLING;
  assert.deepEqual(judgeLog(first + line("ERROR", fake), CASES.good), [
    "starts of the app in the log: 1 instead of 2",
    unexpected(1, `ERROR ${fake}`),
  ]);
  assert.deepEqual(judgeLog(`${LOGS.good}panic\n`, CASES.good), [
    "strange line in the log: panic",
  ]);
});

test("end_of_the_update_is_found", () => {
  const first = started("0.1.0") + AVAILABLE;
  const failure = failed(REFUSALS.changed);
  for (const [name, log, isOver] of [
    ["good", "", false],
    ["good", started("0.1.0"), false],
    ["good", started("0.1.0") + READY, false],
    ["good", first + READY, false],
    ["good", first + READY + INSTALLING, false],
    // The new app has only just started.
    ["good", first + READY + INSTALLING + started("0.1.1"), false],
    ["good", first + INSTALLING + started("0.1.1") + READY.trimEnd(), false],
    ["good", LOGS.good, true],
    // Nothing more will come.
    ["good", first + failure + READY, true],
    ["changed", first + failure, false],
    ["changed", first + failure + READY, true],
    ["changed", first + READY + failure, true],
    ["changed", first + READY + failure.trimEnd(), false],
    // Installed all the same.
    ["changed", LOGS.good, true],
    ["notice", started("0.1.0") + READY, false],
    ["notice", first, false],
    ["notice", first + READY, true],
  ]) {
    assert.equal(isUpdateOver(log, ALL_CASES[name]), isOver, `${name}: ${log}`);
  }
});

// What is installed

test("installed_version_is_judged", () => {
  const before = { version: OLD, hash: "a" };
  const updated = { version: NEW, hash: "b" };
  assert.deepEqual(judgeInstalled(before, updated, CASES.good), []);
  assert.deepEqual(judgeInstalled(before, before, CASES.good), [
    "version 0.1.0 is installed instead of 0.1.1",
    "the old executable is still there",
  ]);
  for (const name of ["changed", "old", "no version", "other key"]) {
    assert.deepEqual(judgeInstalled(before, before, CASES[name]), []);
    assert.deepEqual(judgeInstalled(before, updated, CASES[name]), [
      "version 0.1.1 is installed instead of 0.1.0",
      "the executable has changed",
    ]);
  }
  // On Linux, the version can't be read.
  const unknown = { version: null, hash: "a" };
  assert.deepEqual(judgeInstalled(unknown, unknown, NOTICE_CASES.notice), []);
  assert.deepEqual(judgeInstalled(unknown, { version: null, hash: "b" }, NOTICE_CASES.notice), [
    "the executable has changed",
  ]);
});

test("versions_are_read", () => {
  assert.equal(plainVersion("0.1.1\r\n"), "0.1.1");
  for (const text of ["", "\r\n", "0.1", "0.1.1.0", "v0.1.1", "0.1.0\n0.1.1"]) {
    assert.throws(() => plainVersion(text), { message: `not a version: ${text.trim()}` });
  }

  const plist = (...entries) =>
    `<?xml version="1.0" encoding="UTF-8"?>\n<plist version="1.0">\n<dict>\n${entries
      .map(([key, value]) => `\t<key>${key}</key>\n\t<string>${value}</string>\n`)
      .join("")}</dict>\n</plist>\n`;
  const short = ["CFBundleShortVersionString", "0.1.1"];
  const others = [
    ["CFBundleExecutable", "signxline-desktop"],
    ["CFBundleVersion", "9.9.9"],
  ];
  assert.equal(plistVersion(plist(others[0], short, others[1])), "0.1.1");
  for (const [text, message] of [
    [plist(...others), "Info.plist has 0 versions instead of one"],
    [plist(short, short), "Info.plist has 2 versions instead of one"],
    // The other form of such a file isn't text.
    ["bplist00", "Info.plist has 0 versions instead of one"],
    [plist(["CFBundleShortVersionString", "x"]), "not a version: x"],
  ]) {
    assert.throws(() => plistVersion(text), { message });
  }
});

// What is ended and removed

test("only_processes_of_the_test_are_found", () => {
  const root = "/private/tmp/update-test-abc";
  const macos = [
    "    1 /sbin/launchd",
    `  123 ${root}/app/signxline.app/Contents/MacOS/signxline-desktop`,
    "  124 /tmp/update-test-abc/app/signxline.app/Contents/MacOS/signxline-desktop",
    "  200 /Applications/signxline.app/Contents/MacOS/signxline-desktop",
    "  201 /private/tmp/update-test-abcd/app/signxline-desktop",
    `  202 /usr/bin/tail ${root}/home/data/logs/signxline.log`,
    "  203 signxline-desktop",
    "  204 (ps)",
    "",
  ].join("\n");
  const folders = [root, "/tmp/update-test-abc"];
  assert.deepEqual(findProcesses(macos, folders, "darwin"), [123, 124]);
  assert.deepEqual(findProcesses("", folders, "darwin"), []);

  const local = "C:\\Users\\A b\\AppData\\Local";
  const windows = [
    "4 C:\\Windows\\System32\\x.exe",
    `10 ${local}\\signxline\\signxline-desktop.exe`,
    `11 ${local.toLowerCase()}\\SIGNXLINE\\uninstall.exe`,
    `12 ${local}\\Temp\\update-test-abc\\home\\temp\\~nsu.tmp\\Un_A.exe`,
    `13 ${local}\\signxline-other\\signxline-desktop.exe`,
    "14 D:\\signxline\\target\\release\\signxline-desktop.exe",
    "",
  ].join("\r\n");
  const own = [`${local}\\signxline`, `${local}\\Temp\\update-test-abc`];
  assert.deepEqual(findProcesses(windows, own, "win32"), [10, 11, 12]);
});

test("existing_installation_is_not_touched", (t) => {
  const dir = folder(t);
  const path = join(dir, "signxline");
  checkNoInstallation(path);
  const refused = {
    message: `${path} is already there, and this test would replace and remove it`,
  };

  // An empty folder too, because someone made it.
  mkdirSync(path);
  assert.throws(() => checkNoInstallation(path), refused);
  writeFileSync(join(path, "file"), "x");
  assert.throws(() => checkNoInstallation(path), refused);
  assert.equal(readFileSync(join(path, "file"), "utf8"), "x");

  rmSync(path, { recursive: true });
  writeFileSync(path, "");
  assert.throws(() => checkNoInstallation(path), refused);

  rmSync(path);
  // Windows lets only some users make links.
  if (process.platform !== "win32") {
    symlinkSync(join(dir, "missing"), path);
    assert.ok(!existsSync(path));
    assert.throws(() => checkNoInstallation(path), refused);
  }
});

test("installation_in_another_folder_is_not_touched", () => {
  const folder = "C:\\Users\\a\\AppData\\Local\\signxline";
  const check = (isInstalled, previous) =>
    checkRegistry({ isInstalled, hasKey: previous !== null, folder: previous }, folder);
  // Left by an earlier installation in the same place.
  for (const previous of [null, "", folder, `${folder}\\`, folder.toUpperCase()]) {
    check(false, previous);
    assert.throws(() => check(true, previous), {
      message: "signxline is installed, and this test would replace and remove it",
    });
  }
  // The installer would go there, and not where this test looks.
  for (const previous of ["D:\\signxline", `${folder}2`, "C:\\Users\\a\\AppData\\Local"]) {
    assert.throws(() => check(false, previous), {
      message: `the installer would use ${previous}, and this test needs ${folder}`,
    });
  }
});

test("limit_stops_the_test_and_says_why", async () => {
  const calls = [];
  const { signal } = new AbortController();
  const stop = stopAfter(signal, 6, () => calls.push(stop.aborted));
  // This wait also keeps the process alive, which the limit doesn't.
  while (!stop.aborted) {
    await sleep(1);
  }
  assert.equal(stop.reason, "the limit of 0.0001 min");
  // Once, and before anything is ended.
  assert.deepEqual(calls, [false]);
  assert.equal(signal.aborted, false);
});

test("signal_stops_the_test_before_the_limit", async () => {
  const calls = [];
  const signals = new AbortController();
  const stop = stopAfter(signals.signal, 20, () => calls.push("limit"));
  assert.equal(stop.aborted, false);
  signals.abort("SIGINT");
  assert.equal(stop.aborted, true);
  await sleep(100);
  assert.equal(stop.reason, "SIGINT");
  assert.deepEqual(calls, []);
});

test("stopped_case_keeps_its_problems_and_the_log", async () => {
  const dir = mkdtempSync(join(tmpdir(), "update-test-"));
  try {
    const stop = new AbortController();
    const data = join(dir, "data");
    const platform = {
      kind: "exe",
      executable: join(dir, "app"),
      env: process.env,
      folders: [join(dir, "app")],
      listProcesses: () => "",
      install() {
        mkdirSync(join(data, "logs"), { recursive: true });
        writeFileSync(join(data, "logs", LOG), "a line\n");
        stop.abort("the limit of 30 min");
        throw new Error("the installer takes too long");
      },
    };
    const home = join(dir, "home");
    const server = { serve: () => ["GET /latest.json"] };
    const folders = { home, temp: join(home, "temp"), data };
    const result = await runCase(
      { ...folders, platform, offers: {}, server, stop: stop.signal },
      { offer: "good" },
    );
    assert.deepEqual(result, {
      problems: ["stopped", "the installer takes too long"],
      log: "a line\n",
      requests: ["GET /latest.json"],
    });
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

// Runs a case with a shell script as the app. It writes a line to the log and then runs
// `then`. The case is stopped when `isReady` says so, which gets the process of the app.
async function stopStartedCase(t, expected, then, isReady) {
  const dir = folder(t);
  const data = join(dir, "data");
  const logs = join(data, "logs");
  const started = join(dir, "started");
  const executable = join(dir, "app");
  const stop = new AbortController();
  let reads = 0;
  const platform = {
    kind: "deb",
    executable,
    env: { ...process.env, LOGS: logs, LOG: join(logs, LOG), STARTED: started },
    install() {
      const lines = [
        "#!/bin/sh",
        `# ${MARKER}`,
        'mkdir -p "$LOGS"',
        'echo "a line" > "$LOG"',
        'echo "$$" > "$STARTED"',
        then,
      ];
      writeFileSync(executable, `${lines.join("\n")}\n`, { mode: 0o755 });
    },
    readVersion() {
      reads += 1;
      return OLD;
    },
  };
  const home = join(dir, "home");
  const offers = { good: { path: "/file", data: "", signature: "", manifest: "" } };
  const server = { serve: () => [] };
  const folders = { home, temp: join(home, "temp"), data };
  const running = runCase({ ...folders, platform, offers, server, stop: stop.signal }, expected);
  let isOver = false;
  const noteEnd = () => {
    isOver = true;
  };
  running.then(noteEnd, noteEnd);
  const readPid = () => {
    const text = existsSync(started) ? readFileSync(started, "utf8") : "";
    return text.endsWith("\n") ? Number(text) : null;
  };
  // Only a broken test waits that long.
  const isInTime = await waitFor(
    () => isOver || (readPid() !== null && isReady(readPid())),
    60_000,
  );
  const isStopped = isInTime && !isOver;
  stop.abort("the limit of 30 min");
  const result = await running;
  assert.ok(isStopped, `the app wasn't ready before the case ended: ${JSON.stringify(result)}`);
  return { ...result, reads };
}

function isRunning(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    // Any other error says nothing about its end.
    return error.code !== "ESRCH";
  }
}

const notOnWindows = { skip: process.platform === "win32" };

test("stop_after_the_start_is_no_fault_of_the_app", notOnWindows, async (t) => {
  for (const expected of [CASES.good, { ...CASES.changed, offer: "good" }]) {
    const result = await stopStartedCase(t, expected, "exec sleep 600", isRunning);
    // The version was read before the start, and not again.
    assert.deepEqual(result, { problems: ["stopped"], log: "a line\n", requests: [], reads: 1 });
  }
});

test("app_that_ended_before_the_stop_is_reported", notOnWindows, async (t) => {
  const isGone = (pid) => !isRunning(pid);
  const others = { log: "a line\n", requests: [], reads: 1 };
  const good = await stopStartedCase(t, CASES.good, "exit 3", isGone);
  assert.deepEqual(good, { problems: ["stopped", "the old app ended with exit code 3"], ...others });
  const refused = { ...CASES.changed, offer: "good" };
  const bad = await stopStartedCase(t, refused, "exit 0", isGone);
  const problems = ["stopped", "the app ended by itself, with exit code 0"];
  assert.deepEqual(bad, { problems, ...others });
});

test("machine_is_described", () => {
  const [memory, builds, temporary, titles, ...processes] = describeMachine();
  assert.match(memory, /^\d+\.\d GiB of \d+\.\d GiB of the memory are free$/);
  assert.match(builds, /^\d+\.\d GiB of the disk with the builds are free$/);
  assert.match(temporary, /^\d+\.\d GiB of the disk with the temporary folder are free$/);
  assert.match(titles, process.platform === "win32" ? /^ID, CPU seconds/ : /^ *PID +PPID /);
  // This one is there, without its arguments.
  const own = processes.filter((line) => line.trim().startsWith(`${process.pid} `));
  assert.equal(own.length, 1);
  assert.doesNotMatch(own[0], /test\.mjs/);
});

test("wrong_arguments_are_refused", () => {
  const result = spawnSync(process.execPath, [SCRIPT, "x"], { encoding: "utf8" });
  assert.equal(result.stderr, "usage: node release/update-test.mjs\n");
  assert.equal(result.stdout, "");
  assert.equal(result.status, 1);
});
