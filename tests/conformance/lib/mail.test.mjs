import assert from "node:assert/strict";
import { test } from "node:test";
import { writeFileSync, renameSync } from "node:fs";
import { join } from "node:path";
import { folder } from "./fixture.mjs";
import { mailCount, snapshot, textCount, textSnapshot, waitForDownload, waitForInvitation, waitForText } from "./mail.mjs";

const to = "signer@example.test";
const url = "https://sign.example.test/s/abcdefghijk";
const mail = (link, who = to) => `To: Person <${who}>\r\nContent-Type: multipart/alternative; boundary="abc"\r\n\r\n--abc\r\nContent-Type: text/plain\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n${link}\r\n--abc--\r\n`;

test("only the finished new invitation for this address counts", async (t) => {
  const dir = folder(t);
  const put = (name, text) => writeFileSync(join(dir, name), text);
  put("old.eml", mail(url));
  const since = await snapshot(dir);
  put("other.eml", mail(url, "other@example.test"));
  put("done.eml", mail(url.replace("/s/", "/signing/d/")));
  put("new.part", mail(url + "wrong"));
  let waited = false;
  const result = await waitForInvitation(dir, since, to, async () => {
    assert.equal(waited, false);
    waited = true;
    put("new.part", mail(url.replace("abc", "ab=\r\nc")));
    renameSync(join(dir, "new.part"), join(dir, "new.eml"));
  });
  assert.equal(result, url);
  assert.ok(waited);
  put("extra.eml", mail(url));
  assert.equal(await mailCount(dir, since, to), 3);
  await assert.rejects(waitForInvitation(dir, since, to), /two invitations/);
});

test("activation reads only the new account invitation and keeps the fragment", async t => {
  const dir = folder(t);
  const link = "https://account-d.docusign.com/oauth/activate#" + "a".repeat(43);
  writeFileSync(join(dir, "sign.eml"), mail(url));
  writeFileSync(join(dir, "join.eml"), mail(link.replace("aaaa", "aa=\r\naa")));
  assert.equal(await waitForInvitation(dir, [], to, () => assert.fail("no activation link"), true), link);
});

test("the invitation names the brand company in plain text", async t => {
  const dir = folder(t);
  writeFileSync(join(dir, "new.eml"), mail("Sender (North=20Star) sent you a document.\n" + url));
  const read = company => waitForInvitation(dir, [], to, undefined, false, company);
  assert.equal(await read("North Star"), url);
  await assert.rejects(read("South"), /company/);
});

test("texts use only closed files for this number since the snapshot", async t => {
  const dir = folder(t);
  const number = "+14155550100";
  const put = (file, body, who = number) =>
    writeFileSync(join(dir, file), JSON.stringify({ kind: "text", to: who, body }));
  put("old.json", "old");
  const since = await textSnapshot(dir);
  put("other.json", "other", "+14155550101");
  put("new.part", "Your signxline code is 012345. Keep it private.");
  const code = await waitForText(dir, since, number, "code", () =>
    renameSync(join(dir, "new.part"), join(dir, "new.json")));
  assert.equal(code, "012345");
  await assert.rejects(waitForText(dir, since, number, "invitation"), /unexpected text/);
  const start = await textSnapshot(dir);
  const link = "https://sign.example.test/s/" + "a".repeat(43);
  put("invite.json", "Open them here: " + link);
  assert.equal(await waitForText(dir, start, number, "invitation"), link);
  const before = await textSnapshot(dir);
  const download = link.replace("/s/", "/signing/d/");
  put("done.json", "Your documents are complete. Download them here: " + download);
  assert.equal(await waitForText(dir, before, number, "completed"), download);
  assert.equal(await textCount(dir, start, number), 2);
  await assert.rejects(waitForText(dir, start, number, "invitation"), /extra text/);
  writeFileSync(join(dir, "done.eml"), mail(download));
  assert.equal(await waitForDownload(dir, [], to, () => assert.fail()), download);
});
