import { readdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

// The log driver renames .part to .eml only after closing it. A snapshot
// avoids relying on the host and the server seeing the same millisecond.
export async function snapshot(folder) {
  return (await readdir(folder)).filter(name => name.endsWith(".eml"));
}

function recipient(headers) {
  const address = /^To:\s*(.*)$/im.exec(headers.replace(/\r?\n[ \t]+/g, " "))?.[1];
  return /<([^>]+)>/.exec(address)?.[1] ?? address;
}

function mailLink(text, to, kind, company) {
  const [headers, ...body] = text.replaceAll("\r\n", "\n").split("\n\n");
  if (recipient(headers) !== to) return;
  const boundary = /boundary="?([^"\s;]+)/i.exec(headers)?.[1];
  if (!boundary || !body.join("\n\n").includes(`--${boundary}--`)) return;
  for (const part of body.join("\n\n").split(`--${boundary}`)) {
    const [type, ...lines] = part.split("\n\n");
    if (!/^Content-Type: text\/plain/im.test(type)) continue;
    const raw = lines.join("\n\n");
    const plain = /encoding: base64/i.test(type) ? Buffer.from(raw, "base64").toString()
      : raw.replace(/=\n/g, "").replace(/=([a-f0-9]{2})/gi, (_, hex) => String.fromCharCode(parseInt(hex, 16)));
    if (kind === "activation") return plain.match(/https:\/\/account-d\.docusign\.com\/oauth\/activate#[\w-]{43}(?![\w-])/)?.[0];
    if (kind === "download") return plain.match(/https:\/\/sign\.example\.test\/signing\/d\/[\w-]{43}(?![\w-])/)?.[0];
    const link = plain.match(/https:\/\/sign\.example\.test\/s\/[\w-]+/)?.[0];
    if (link && company && !plain.includes(`(${company})`)) throw new Error("wrong company in invitation");
    return link;
  }
}

export async function mailCount(folder, since, to) {
  let count = 0;
  for (const name of await snapshot(folder)) {
    if (since.includes(name)) continue;
    const text = await readFile(join(folder, name), "utf8");
    if (recipient(text.split(/\r?\n\r?\n/)[0]) === to) count++;
  }
  return count;
}

export function waitForInvitation(folder, since, to, pause, activation = false, company) {
  return waitForMail(folder, since, to, activation ? "activation" : "invitation", pause, company);
}

export function waitForDownload(folder, since, to, pause) {
  return waitForMail(folder, since, to, "download", pause);
}

async function waitForMail(folder, since, to, kind, pause = () => sleep(250), company) {
  const end = Date.now() + 300_000;
  for (;;) {
    let found;
    for (const name of await snapshot(folder)) {
      if (since.includes(name)) continue;
      const link = mailLink(await readFile(join(folder, name), "utf8"), to, kind, company);
      if (!link) continue;
      if (found) throw new Error("two invitations for the signer");
      found = link;
    }
    if (found) return found;
    if (Date.now() >= end) throw new Error("no invitation for the signer");
    await pause();
  }
}

// The SMS driver publishes a closed JSON file for each text or call.
export async function textSnapshot(folder) {
  return (await readdir(folder)).filter(name => name.endsWith(".json"));
}

async function textsTo(folder, since, to) {
  const messages = [];
  for (const name of await textSnapshot(folder)) {
    if (since.includes(name)) continue;
    const message = JSON.parse(await readFile(join(folder, name), "utf8"));
    if (message.to !== to) continue;
    if (message.kind !== "text") throw new Error("expected a text");
    messages.push(message.body);
  }
  return messages;
}

export async function textCount(folder, since, to) {
  return (await textsTo(folder, since, to)).length;
}

export async function waitForText(folder, since, to, kind, pause = () => sleep(250)) {
  const end = Date.now() + 300_000;
  for (;;) {
    const messages = await textsTo(folder, since, to);
    if (messages.length > 1) throw new Error("extra text");
    if (messages.length) {
      const pattern = {
        code: /Your signxline code is (\d{6})\./,
        invitation: /Open them here: (https:\/\/sign\.example\.test\/s\/[\w-]{43})$/,
        completed: /are complete\. Download them here: (https:\/\/sign\.example\.test\/signing\/d\/[\w-]{43})$/,
      }[kind];
      const value = pattern.exec(messages[0])?.[1];
      if (!value) throw new Error("unexpected text");
      return value;
    }
    if (Date.now() >= end) throw new Error("missing text");
    await pause();
  }
}
