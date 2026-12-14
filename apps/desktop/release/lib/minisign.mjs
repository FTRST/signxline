// Reads and checks the signatures that `tauri signer` makes. Tauri's command
// line can't check them itself.
//
// The format is minisign's, with all of its lines in base64 once more. It is
// read more strictly than the app does, so nothing passes here that the app
// could understand in another way.

import { createHash, createPublicKey, verify } from "node:crypto";

import { decodeUtf8 } from "./data.mjs";

// What comes before the 32 bytes of an Ed25519 key in the form that Node reads.
const SPKI_PREFIX = Buffer.from("302a300506032b6570032100", "hex");

const UNTRUSTED = "untrusted comment: ";
const TRUSTED = "trusted comment: ";

// Node ignores what isn't base64, so the bytes are encoded again to compare.
function decodeBase64(text) {
  const bytes = Buffer.from(text, "base64");
  return bytes.toString("base64") === text ? bytes : null;
}

function readLines(text, count) {
  const bytes = typeof text === "string" ? decodeBase64(text) : null;
  if (bytes === null) {
    throw new Error("it is not plain base64");
  }
  const decoded = decodeUtf8(bytes);
  if (decoded.includes("\r")) {
    throw new Error("it has a carriage return");
  }
  const lines = decoded.split("\n");
  if (lines.at(-1) === "") {
    lines.pop();
  }
  if (lines.length !== count) {
    throw new Error(`it has ${lines.length} lines instead of ${count}`);
  }
  return lines;
}

function readComment(lines, index, start) {
  if (!lines[index].startsWith(start)) {
    throw new Error(`line ${index + 1} doesn't start with "${start}"`);
  }
  return lines[index].slice(start.length);
}

function readBytes(lines, index, length) {
  const bytes = decodeBase64(lines[index]);
  if (bytes === null) {
    throw new Error(`line ${index + 1} is not plain base64`);
  }
  if (bytes.length !== length) {
    throw new Error(`line ${index + 1} has ${bytes.length} bytes instead of ${length}`);
  }
  return bytes;
}

function decode(what, read) {
  try {
    return read();
  } catch (error) {
    throw new Error(`not a ${what}: ${error.message}`);
  }
}

// Takes the text of a `.pub` file.
export function decodePublicKey(text) {
  return decode("public key", () => {
    const lines = readLines(text, 2);
    readComment(lines, 0, UNTRUSTED);
    const bytes = readBytes(lines, 1, 42);
    if (bytes.toString("latin1", 0, 2) !== "Ed") {
      throw new Error("the algorithm is not Ed");
    }
    const key = createPublicKey({
      key: Buffer.concat([SPKI_PREFIX, bytes.subarray(10)]),
      format: "der",
      type: "spki",
    });
    return { keyNumber: bytes.subarray(2, 10), key };
  });
}

// Takes the text of a `.sig` file. Nothing is verified yet.
export function decodeSignature(text) {
  return decode("signature", () => {
    const lines = readLines(text, 4);
    readComment(lines, 0, UNTRUSTED);
    const bytes = readBytes(lines, 1, 74);
    return {
      algorithm: bytes.toString("latin1", 0, 2),
      keyNumber: bytes.subarray(2, 10),
      signature: bytes.subarray(10),
      comment: readComment(lines, 2, TRUSTED),
      commentSignature: readBytes(lines, 3, 64),
    };
  });
}

// Takes a decoded key and signature. Throws unless the key's owner signed this
// file for this version.
export function verifySignature({ publicKey, signature, data, version }) {
  // The app still accepts the old one without a hash, but nothing makes it.
  if (signature.algorithm !== "ED") {
    throw new Error("the algorithm is not the one with a hash (ED)");
  }
  if (!signature.keyNumber.equals(publicKey.keyNumber)) {
    throw new Error("signed with another key");
  }
  const hash = createHash("blake2b512").update(data).digest();
  if (!verify(null, hash, publicKey.key, signature.signature)) {
    throw new Error("the file is not what was signed");
  }
  const signedComment = Buffer.concat([signature.signature, Buffer.from(signature.comment)]);
  if (!verify(null, signedComment, publicKey.key, signature.commentSignature)) {
    throw new Error("the comment is not what was signed");
  }

  // Without this, an old file could be offered under a new number. The app
  // takes the first version in the comment, so there must not be a second one.
  const start = "version:";
  const versions = signature.comment.split("\t").filter((field) => field.startsWith(start));
  if (versions.length === 0) {
    throw new Error("signed without a version");
  }
  if (versions.length > 1) {
    throw new Error("signed for more than one version");
  }
  const signed = versions[0].slice(start.length);
  if (signed !== version) {
    throw new Error(`signed for version ${signed}, not ${version}`);
  }
}
