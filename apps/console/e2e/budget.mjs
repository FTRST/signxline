import { readFileSync, readdirSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { sizes } from "../../signing-ui/e2e/budget.mjs";

export function shipped(files) {
  const unique = new Map();
  for (const [name, size] of files) if (!unique.has(name)) unique.set(name, size);
  return [...unique.values()].reduce((sum, size) => sum + size, 0);
}

function assets() {
  const files = sizes("dist").map(([name]) => [name, readFileSync("dist/" + name + ".gz").length]);
  for (const name of readdirSync("dist/assets")) {
    if (!/\.(m?js|css|gz)$/.test(name))
      files.push([name, readFileSync("dist/assets/" + name + ".gz").length]);
  }
  return shipped([...files, ["index.html", readFileSync("dist/index.html").length]]);
}

export function counts(log, samples = [], [w, h] = [612, 792]) {
  const result = { encoded: 0, rawJson: 0, calls: 0, pngBytes: 0, requests: 0,
    records: 0, pixels: 0, peak: 0, retained: 0, saves: 0, moving: 0 };
  for (const { running, retained } of samples) {
    result.peak = Math.max(result.peak, running);
    result.retained = Math.max(result.retained, retained);
  }
  for (const row of log) {
    const bytes = row.finished ?? row.received ?? 0;
    if (["Document", "Script", "Stylesheet"].includes(row.type)) result.encoded += bytes;
    if (row.type === "Fetch" || row.type === "XHR") result.calls++;
    if (row.json) {
      result.rawJson += Buffer.byteLength(row.json);
      if (/base64/i.test(row.json)) throw Error("base64 in JSON");
      if (row.path.endsWith("/pages"))
        result.records = Math.max(result.records, JSON.parse(row.json).pages.length);
    }
    if (row.path?.endsWith("/image")) {
      result.requests++;
      result.pngBytes += bytes;
      result.pixels += row.width * Math.max(1, Math.round(h * row.width / w));
    }
    if (row.method === "PATCH") {
      result.saves++;
      if (row.moving) result.moving++;
    }
  }
  return result;
}

export function check(name, result, changes = 0) {
  const limits = { encoded: 320 * 1024, shipped: 1048576, records: 100, requests: 3,
    pngBytes: 1048576, pixels: 10000000, peak: 2, retained: 3, moving: 0 };
  if (name === "List50") Object.assign(limits, { encoded: 160 * 1024, calls: 2, rawJson: 98304 });
  const failures = [];
  for (const [key, limit] of Object.entries(limits))
    if (result[key] > limit) failures.push(key + " exceeds " + limit + " by " + (result[key] - limit));
  if (result.saves !== changes) failures.push("saves expected " + changes + ", got " + result.saves);
  if (failures.length) throw Error(name + " " + failures.join(", "));
}

export function blank(n, width, height) {
  const kids = Array.from({ length: n }, (_, i) => (i + 3) + " 0 R");
  const objects = ["<< /Type /Catalog /Pages 2 0 R >>",
    `<< /Type /Pages /Count ${n} /Kids [${kids.join(" ")}] >>`,
    ...kids.map(() => `<< /Type /Page /Parent 2 0 R /MediaBox [0 0 ${width} ${height}] /Resources << >> >>`)];
  let pdf = "%PDF-1.4\n";
  const offsets = objects.map((body, i) => {
    const offset = String(pdf.length).padStart(10, "0");
    pdf += `${i + 1} 0 obj\n${body}\nendobj\n`;
    return offset + " 00000 n \n";
  });
  const size = objects.length + 1;
  pdf += `xref\n0 ${size}\n0000000000 65535 f \n${offsets.join("")}trailer\n<< /Size ${size} /Root 1 0 R >>\nstartxref\n${pdf.length}\n%%EOF\n`;
  return Buffer.from(pdf).toString("base64");
}

async function draft(server, n, documentBase64, page = 1) {
  const made = await server.call("POST", "/envelopes", {
    status: "created", emailSubject: ("Draft " + n).padEnd(40, "a"),
    documents: [{ documentId: "1", name: "Blank", fileExtension: "pdf", documentBase64 }],
    recipients: { signers: [{ recipientId: "1", routingOrder: "1",
      name: ("Signer " + n).padEnd(24, "b"), email: "signer@example.test",
      tabs: { signHereTabs: [{ documentId: "1", pageNumber: String(page), xPosition: "72", yPosition: "210" }] },
    }] },
  });
  return made.envelopeId;
}

async function record(page) {
  const client = await page.context().newCDPSession(page);
  const log = [];
  const active = new Map();
  const bodies = [];
  await client.send("Network.enable");
  client.on("Network.requestWillBeSent", ({ requestId, request, type }) => {
    const url = new URL(request.url);
    const row = { path: url.pathname, method: request.method, type, received: 0,
      width: Number(url.searchParams.get("width")), moving: log.moving };
    log.push(row);
    active.set(requestId, row);
  });
  client.on("Network.responseReceived", ({ requestId, response, type }) => {
    Object.assign(active.get(requestId), { headers: response.encodedDataLength, type, mime: response.mimeType });
  });
  client.on("Network.dataReceived", ({ requestId, encodedDataLength }) => {
    active.get(requestId).received += encodedDataLength;
  });
  client.on("Network.loadingFailed", ({ requestId }) => active.delete(requestId));
  client.on("Network.loadingFinished", ({ requestId, encodedDataLength }) => {
    const row = active.get(requestId);
    active.delete(requestId);
    // Finished totals include headers. For cancellations only the chunks survive.
    row.finished = Math.max(row.received, encodedDataLength - (row.headers ?? 0));
    if (row.mime?.includes("json")) {
      bodies.push(client.send("Network.getResponseBody", { requestId }).then(({ body, base64Encoded }) => {
        row.json = base64Encoded ? Buffer.from(body, "base64").toString() : body;
      }));
    }
  });
  await page.addInitScript(() => {
    window.samples = [];
    window.addEventListener("console-images", event => window.samples.push(event.detail));
  });
  return { log, async drain(pictures = false) {
    await page.waitForFunction(needed => {
      const last = window.samples.at(-1);
      return last ? !last.running : !needed;
    }, pictures);
    // Two frames without a request: whatever a picture's arrival starts has started.
    let quiet = 0;
    while (quiet < 2) {
      await page.evaluate(() => new Promise(done => requestAnimationFrame(() => setTimeout(done))));
      quiet = active.size ? 0 : quiet + 1;
    }
    await Promise.all(bodies);
    return page.evaluate(() => window.samples.splice(0));
  } };
}

export async function measure(page, fixture) {
  const { name, url } = fixture;
  const { log, drain } = await record(page);
  await page.goto(url);
  if (name === "List50") {
    await page.locator("h2 button").nth(49).waitFor();
    const result = counts(log, await drain());
    const rows = JSON.parse(log.find(row => row.path.endsWith("/envelopes")).json).rows;
    if (new Set(rows.map(row => row.changedAt)).size !== 50) throw Error("List50 change times");
    return result;
  }

  const tall = name === "Tall1";
  const image = number => page.locator('img[alt^="Page ' + number + ' of "]');
  const refusal = page.getByText("This page is too long or too narrow", { exact: false });
  await (tall ? image(1).or(refusal) : image(1)).waitFor();
  const opening = counts(log, await drain(!tall), tall ? [200, 6000] : undefined);
  if (tall) {
    const drawn = await image(1).evaluateAll(all => all.some(one => one.naturalWidth > 0));
    if (!drawn && !await refusal.isVisible()) throw Error("Tall1 has neither a picture nor an explanation");
    return opening;
  }

  const steps = [opening];
  for (const number of [250, 400, 250]) {
    const start = log.length;
    const input = page.locator('input[name="page"]');
    await input.fill(String(number));
    await input.blur();
    await image(number).waitFor();
    steps.push(counts(log.slice(start), await drain(true)));
  }
  // Answers that come after the next jump count for what is under way and kept.
  const free = [];
  await page.route("**/image?*", route => new Promise(go => free.push(go)).then(() => route.continue()).catch(() => {}));
  for (const number of [400, 100, 250]) {
    const seen = free.length;
    const input = page.locator('input[name="page"]');
    await input.fill(String(number));
    await input.blur();
    while (free.length === seen) await page.waitForTimeout(20);
  }
  await page.unroute("**/image?*");
  for (const go of free) go();
  await image(250).waitFor();
  const { peak, retained } = counts([], await drain(true));
  steps.push({ ...counts([]), peak, retained });

  const beforeDrag = log.length;
  const field = page.locator(".sheet button.field").first();
  await field.scrollIntoViewIfNeeded();
  const box = await field.boundingBox();
  const x = box.x + box.width / 2;
  const y = box.y + box.height / 2;
  await page.mouse.move(x, y);
  log.moving = true;
  await page.mouse.down();
  await page.mouse.move(x + 45, y + 30, { steps: 12 });
  await drain();
  log.moving = false;
  const saved = page.waitForResponse(r => r.request().method() === "PATCH" && r.ok());
  await page.mouse.up();
  await (await saved).finished();
  steps.push(counts(log.slice(beforeDrag), await drain()));
  return editing(steps);
}

export function editing(steps) {
  const total = counts([]);
  for (const step of steps) {
    for (const key of ["encoded", "calls", "rawJson", "saves", "moving"]) total[key] += step[key];
    for (const key of ["requests", "pngBytes", "records", "pixels", "peak", "retained"])
      total[key] = Math.max(total[key], step[key]);
  }
  return total;
}

async function main() {
  const { chromium, expect } = await import("@playwright/test");
  const { start } = await import("../../signing-ui/e2e/server.mjs");
  const browser = await chromium.launch();
  try {
    const server = await start(20, ready => expect.poll(ready, { timeout: 180000 }).toBe(true));
    try {
      const small = blank(1, 612, 792);
      for (let i = 1; i <= 50; i++) await draft(server, i, small);
      for (const name of ["List50", "Pages500", "Tall1"]) {
        const id = name === "List50" ? undefined : name === "Pages500"
          ? await draft(server, 51, blank(500, 612, 792), 250)
          : await draft(server, 52, blank(1, 200, 6000));
        const page = await browser.newPage({ viewport: { width: 1280, height: 800 },
          deviceScaleFactor: 1, ignoreHTTPSErrors: true });
        page.setDefaultTimeout(180000);
        const result = await measure(page, { name, url: await server.visit("console", id, false) });
        result.shipped = assets();
        console.log(name, JSON.stringify(result));
        try {
          check(name, result, name === "Pages500" ? 1 : 0);
        } catch (error) {
          console.error(error.message);
          process.exitCode = 1;
        }
        await page.close();
      }
    } finally {
      await server.close();
    }
  } finally {
    await browser.close();
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) await main();
