import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash, generateKeyPairSync, randomBytes, sign } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { decodePublicKey, decodeSignature, verifySignature } from "./lib/minisign.mjs";
import { makeSigner } from "./lib/test-signer.mjs";
import { verifyFile } from "./verify.mjs";

const SCRIPT = fileURLToPath(new URL("verify.mjs", import.meta.url));
const VERSION = "0.2.0";
const OLD = "0.1.0";
const DATA = "the new version of the app";

const signer = makeSigner();
const PUBLIC_KEY = signer.newKey("test");
signer.newKey("other");

function folder(t) {
  const dir = mkdtempSync(join(tmpdir(), "verify-"));
  t.after(() => rmSync(dir, { recursive: true }));
  return dir;
}

// A new file with its signature. Returns the path.
function signedFile(dir, { name = "a.bin", key = "test", version = VERSION } = {}) {
  const file = join(dir, name);
  writeFileSync(file, DATA);
  signer.sign(key, file, version);
  return file;
}

function run(...args) {
  return spawnSync(process.execPath, [SCRIPT, ...args], { encoding: "utf8" });
}

function runFor(...files) {
  return run("--pubkey", PUBLIC_KEY, "--version", VERSION, ...files);
}

function verifyWithKey(file) {
  verifyFile(file, { publicKey: decodePublicKey(PUBLIC_KEY), version: VERSION });
}

// The function and the command refuse the file, with exactly this message.
function assertRefused(file, message) {
  assert.throws(() => verifyWithKey(file), { message });
  const result = runFor(file);
  assert.equal(result.stderr, `${file}: ${message}\n`);
  assert.equal(result.stdout, "");
  assert.equal(result.status, 1);
}

function encode(text) {
  return Buffer.from(text).toString("base64");
}

function decode(text) {
  return Buffer.from(text, "base64").toString("utf8");
}

// Changes the decoded lines of a signature file.
function changeSignature(file, change) {
  const lines = decode(readFileSync(`${file}.sig`, "utf8")).split("\n");
  change(lines);
  writeFileSync(`${file}.sig`, encode(lines.join("\n")));
}

test("real_signature_is_accepted", (t) => {
  const file = signedFile(folder(t));
  verifyWithKey(file);
  const result = runFor(file);
  assert.equal(result.stderr, "");
  assert.equal(result.stdout, `ok: ${file}\n`);
  assert.equal(result.status, 0);

  // The changes in the tests below go through this, so it must not break the
  // signature itself.
  changeSignature(file, () => {});
  verifyWithKey(file);
});

test("changed_file_is_refused", (t) => {
  const file = signedFile(folder(t));
  const bytes = readFileSync(file);
  bytes[0] ^= 1;
  writeFileSync(file, bytes);
  assertRefused(file, "the file is not what was signed");
});

test("another_key_is_refused", (t) => {
  const file = signedFile(folder(t), { key: "other" });
  assertRefused(file, "signed with another key");
});

test("changed_comment_is_refused", (t) => {
  const file = signedFile(folder(t), { version: OLD });
  changeSignature(file, (lines) => {
    assert.ok(lines[2].includes(`version:${OLD}`), lines[2]);
    lines[2] = lines[2].replace(`version:${OLD}`, `version:${VERSION}`);
  });
  assertRefused(file, "the comment is not what was signed");
});

test("algorithm_without_a_hash_is_refused", (t) => {
  const file = signedFile(folder(t));
  changeSignature(file, (lines) => {
    const bytes = Buffer.from(lines[1], "base64");
    assert.equal(bytes.toString("latin1", 0, 2), "ED");
    bytes.write("Ed", 0, "latin1");
    lines[1] = bytes.toString("base64");
  });
  assertRefused(file, "the algorithm is not the one with a hash (ED)");
});

test("missing_version_is_refused", (t) => {
  const file = signedFile(folder(t), { version: null });
  assertRefused(file, "signed without a version");
});

test("another_version_is_refused", (t) => {
  const file = signedFile(folder(t), { version: OLD });
  assertRefused(file, `signed for version ${OLD}, not ${VERSION}`);
});

// The real command line can't make such a signature, so this one is made by hand.
test("more_than_one_version_is_refused", () => {
  const pair = generateKeyPairSync("ed25519");
  const keyNumber = randomBytes(8);
  const key = pair.publicKey.export({ format: "der", type: "spki" }).subarray(-32);
  const keyLine = Buffer.concat([Buffer.from("Ed"), keyNumber, key]).toString("base64");
  const publicKey = decodePublicKey(encode(`untrusted comment: test\n${keyLine}\n`));

  const verifyComment = (comment) => {
    const hash = createHash("blake2b512").update(DATA).digest();
    const signature = sign(null, hash, pair.privateKey);
    const signed = Buffer.concat([signature, Buffer.from(comment)]);
    const lines = [
      "untrusted comment: test",
      Buffer.concat([Buffer.from("ED"), keyNumber, signature]).toString("base64"),
      `trusted comment: ${comment}`,
      sign(null, signed, pair.privateKey).toString("base64"),
    ];
    const text = encode(`${lines.join("\n")}\n`);
    verifySignature({ publicKey, signature: decodeSignature(text), data: DATA, version: VERSION });
  };

  verifyComment(`timestamp:1\tfile:a.bin\tversion:${VERSION}`);
  for (const second of [OLD, VERSION, ""]) {
    assert.throws(() => verifyComment(`version:${VERSION}\tfile:a.bin\tversion:${second}`), {
      message: "signed for more than one version",
    });
  }
  // Only a whole field counts, and the text must be the same.
  assert.throws(() => verifyComment(`file:version:${VERSION}`), {
    message: "signed without a version",
  });
  assert.throws(() => verifyComment(`version:v${VERSION}`), {
    message: `signed for version v${VERSION}, not ${VERSION}`,
  });
});

test("missing_files_are_refused", (t) => {
  const dir = folder(t);
  const noSignature = signedFile(dir, { name: "a.bin" });
  rmSync(`${noSignature}.sig`);
  const noFile = signedFile(dir, { name: "b.bin" });
  rmSync(noFile);
  for (const [file, missing] of [
    [noSignature, `${noSignature}.sig`],
    [noFile, noFile],
  ]) {
    assert.throws(() => verifyWithKey(file), { code: "ENOENT", path: missing });
    const result = runFor(file);
    assert.ok(result.stderr.startsWith(`${file}: ENOENT`), result.stderr);
    assert.equal(result.status, 1);
  }
});

test("signature_must_have_the_exact_form", (t) => {
  const file = signedFile(folder(t));
  const good = readFileSync(`${file}.sig`, "utf8");
  const lines = decode(good).trimEnd().split("\n");
  const changed = (index, line) => encode(lines.with(index, line).join("\n"));
  const short = Buffer.from(lines[1], "base64").subarray(1).toString("base64");

  decodeSignature(good);
  decodeSignature(encode(lines.join("\n")));
  decodeSignature(encode(`${lines.join("\n")}\n`));
  for (const [text, reason] of [
    [`${good}\n`, "it is not plain base64"],
    [` ${good}`, "it is not plain base64"],
    [lines.join("\n"), "it is not plain base64"],
    ["", "it has 0 lines instead of 4"],
    [encode(lines.slice(0, 3).join("\n")), "it has 3 lines instead of 4"],
    [encode(`${lines.join("\n")}\n\n`), "it has 5 lines instead of 4"],
    [encode(lines.join("\r\n")), "it has a carriage return"],
    [Buffer.from([0xff]).toString("base64"), "not valid UTF-8"],
    [changed(0, "comment: x"), `line 1 doesn't start with "untrusted comment: "`],
    [changed(1, `${lines[1]} `), "line 2 is not plain base64"],
    [changed(1, short), "line 2 has 73 bytes instead of 74"],
    [changed(2, "untrusted comment: x"), `line 3 doesn't start with "trusted comment: "`],
    [changed(3, lines[1]), "line 4 has 74 bytes instead of 64"],
  ]) {
    assert.throws(() => decodeSignature(text), { message: `not a signature: ${reason}` });
  }

  // As a file too.
  writeFileSync(`${file}.sig`, `${good}\n`);
  assertRefused(file, "not a signature: it is not plain base64");
});

test("public_key_must_have_the_exact_form", () => {
  const lines = decode(PUBLIC_KEY).trimEnd().split("\n");
  const bytes = Buffer.from(lines[1], "base64");
  const withBytes = (changed) => encode(`${lines[0]}\n${changed.toString("base64")}\n`);

  decodePublicKey(withBytes(bytes));
  for (const [text, reason] of [
    ["", "it has 0 lines instead of 2"],
    [undefined, "it is not plain base64"],
    [`${PUBLIC_KEY}\n`, "it is not plain base64"],
    // The second line alone, as minisign's own tool takes it.
    [lines[1], "not valid UTF-8"],
    [encode(`x\n${lines[1]}`), `line 1 doesn't start with "untrusted comment: "`],
    [withBytes(bytes.subarray(0, 41)), "line 2 has 41 bytes instead of 42"],
    [withBytes(Buffer.concat([Buffer.from("ED"), bytes.subarray(2)])), "the algorithm is not Ed"],
  ]) {
    assert.throws(() => decodePublicKey(text), { message: `not a public key: ${reason}` });
  }
});

test("one_bad_file_does_not_hide_another", (t) => {
  const dir = folder(t);
  const first = signedFile(dir, { name: "a.bin", version: OLD });
  const middle = signedFile(dir, { name: "b.bin" });
  const last = signedFile(dir, { name: "c.bin", key: "other" });
  const result = runFor(first, middle, last);
  assert.equal(
    result.stderr,
    `${first}: signed for version ${OLD}, not ${VERSION}\n${last}: signed with another key\n`,
  );
  assert.equal(result.stdout, `ok: ${middle}\n`);
  assert.equal(result.status, 1);
});

test("wrong_arguments_are_refused", (t) => {
  const file = signedFile(folder(t));
  const key = ["--pubkey", PUBLIC_KEY];
  const version = ["--version", VERSION];
  for (const args of [
    [],
    [...key, ...version],
    [...key, file],
    [...version, file],
    [...key, ...version, "--version", OLD, file],
    [...key, ...version, "--other", file],
  ]) {
    const result = run(...args);
    assert.match(result.stderr, /^usage: /);
    assert.equal(result.stdout, "");
    assert.equal(result.status, 1);
  }

  const bad = run("--pubkey", "", "--version", `v${VERSION}`, file);
  assert.equal(
    bad.stderr,
    "--pubkey: not a public key: it has 0 lines instead of 2\n" +
      `--version: not a version: v${VERSION}\n`,
  );
  assert.equal(bad.stdout, "");
  assert.equal(bad.status, 1);
});
