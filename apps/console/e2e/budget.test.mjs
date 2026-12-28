import test from "node:test";
import assert from "node:assert/strict";
import { counts, check, shipped, blank } from "./budget.mjs";

test("cancelled_bytes and repeated transfers", () => {
  const files = [["a.js", 100], ["a.js", 40]];
  assert.equal(shipped(files), 100);
  assert.equal(counts([{ type: "Script", finished: 100, received: 90 },
    { type: "Script", received: 40 }]).encoded, 140);
});

test("window, planned pixels, stale images and saves", () => {
  const result = counts([
    { path: "/pages", json: '{"pages":[{}]}' },
    { path: "/image", width: 512, received: 7 },
    { method: "PATCH", moving: true },
  ], [{ running: 2, retained: 3 }, { running: 1, retained: 4 }], [200, 6000]);
  assert.equal(result.records, 1);
  assert.equal(result.pixels, 7864320);
  assert.equal(result.pngBytes, 7);
  assert.equal(result.requests, 1);
  assert.equal(result.peak, 2);
  assert.equal(result.saves, 1);
  assert.throws(() => check("Tall1", result), /retained.*moving/);
  assert.throws(() => counts([{json:'{"documentBase64":"x"}'}]), /base64/i);
});

test("bounds include equality and report excess", () => {
  const list = { ...counts([]), encoded: 160*1024, calls: 2, rawJson: 98304 };
  check("List50", list);
  assert.throws(() => check("List50", {...list, calls:3}), /calls.*by 1/);
  assert.throws(() => check("Pages500", {...list, pixels:10000001, records:101}), /records.*pixels/);
});

test("blank document has one object per page and valid offsets", () => {
  const pdf = Buffer.from(blank(500,612,792),"base64").toString();
  assert.equal(pdf.match(/\/Type \/Page\b/g).length,500);
  assert.equal(pdf.indexOf("xref"), Number(pdf.split("startxref\n")[1].split("\n")[0]));
  for (const [i, match] of [...pdf.matchAll(/(\d{10}) 00000 n/g)].entries())
    assert.ok(pdf.slice(Number(match[1])).startsWith((i+1)+" 0 obj"));
});

test("jumps use the worst view but editing includes every asset and save", async () => {
  const { editing } = await import("./budget.mjs");
  const result = editing([
    { ...counts([]), requests: 3, peak: 2, encoded: 10 },
    { ...counts([]), requests: 2, retained: 3, encoded: 40, saves: 1 },
  ]);
  assert.equal(result.requests, 3);
  assert.equal(result.peak, 2);
  assert.equal(result.retained, 3);
  assert.equal(result.encoded, 50);
  check("Pages500", result, 1);
});
