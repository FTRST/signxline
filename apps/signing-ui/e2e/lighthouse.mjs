// Measures when a page can be used on a slow phone (Plan 1.5 spec §1.1).
//
//   node e2e/lighthouse.mjs [<url>]
//
// Without an address, it serves and measures the sample page in `dist-sample`, then the
// same agreement read as text (`?text`, Plan 2.4).
// It prints times and judges nothing: they depend on the CPU, the RAM and the load of the
// machine. Exit code 0, or 1 if no run could be measured.
//
// The page sets the mark `usable` (`performance.mark`) once the fields of its first page
// are there and that page's image has loaded, after the next paint.
//
// The browser is the one of playwright-core (`npx playwright-core install chromium`),
// or the one that SIGNING_UI_CHROMIUM names.

import { existsSync, readFileSync, realpathSync } from "node:fs";
import { createServer } from "node:http";
import { cpus, loadavg, totalmem } from "node:os";
import { extname, join, normalize } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

import lighthouse from "lighthouse";
import { chromium } from "playwright-core";

// For hardware like production's.
export const TARGET = 5000;
const RUNS = 3;

// Fast 3G. The browser delays whole requests and knows no connections, so Lighthouse
// has factors that stand for the round trips of a connection and for its overhead:
// 3.75 and 0.9 (`throttling` in its constants).
const RTT = 150;
const DOWN = 1600;
const UP = 750;

export const SETTINGS = {
  onlyAudits: [
    "interactive",
    "largest-contentful-paint",
    "user-timings",
  ],
  formFactor: "mobile",
  // From the load event. Lighthouse stops when the page is quiet for 5 s, but one open
  // request counts as quiet. A page whose fields or image come later than this has no
  // mark.
  pauseAfterLoadMs: 15_000,
  screenEmulation: { mobile: true, width: 390, height: 844, deviceScaleFactor: 3, disabled: false },
  // Really slowed down, not calculated from a fast load.
  throttlingMethod: "devtools",
  throttling: {
    cpuSlowdownMultiplier: 4,
    rttMs: RTT,
    throughputKbps: DOWN,
    requestLatencyMs: RTT * 3.75,
    downloadThroughputKbps: DOWN * 0.9,
    uploadThroughputKbps: UP * 0.9,
  },
};

// What a report says, in ms. `ready` is when the page can be used: the later of
// `interactive`, which may already be the time of "Loading…", and the page's own mark
// `usable`. Without one of them there is a `problem` and no `ready`.
export function read(report) {
  const finite = (time) => (Number.isFinite(time) ? time : undefined);
  const audit = (id) => finite(report.audits?.[id]?.numericValue);
  const marks = report.audits?.["user-timings"]?.details?.items ?? [];
  const mark = (name) => finite(marks.find((item) => item.name === name)?.startTime);
  const run = {
    interactive: audit("interactive"),
    fields: mark("fields"),
    largest: audit("largest-contentful-paint"),
  };
  const usable = mark("usable");
  if (report.runtimeError) {
    const { code, message } = report.runtimeError;
    return { ...run, problem: `the page failed: ${code} ${message}` };
  }
  if (run.interactive === undefined) {
    const reason = report.audits?.interactive?.errorMessage ?? "it is missing";
    return { ...run, problem: `Lighthouse gave no time for \`interactive\`: ${reason}` };
  }
  if (usable === undefined) {
    return { ...run, problem: `no mark \`usable\` within ${SETTINGS.pauseAfterLoadMs / 1000} s of the load event` };
  }
  return { ...run, ready: Math.max(run.interactive, usable) };
}

export function median(times) {
  const sorted = times.toSorted((a, b) => a - b);
  const middle = sorted.length / 2;
  return (sorted[Math.ceil(middle) - 1] + sorted[Math.floor(middle)]) / 2;
}

const valid = (runs) => runs.filter((run) => run.ready !== undefined);

// A slow page is no failure: the time depends on the machine.
export function failed(runs) {
  return valid(runs).length === 0;
}

export function summary(runs) {
  const ms = (time) => (time === undefined ? "not measured" : `${Math.round(time)} ms`);
  const others = ({ interactive, fields, largest }) =>
    `interactive ${ms(interactive)}, fields ${ms(fields)}, largest paint ${ms(largest)}`;
  const lines = runs.map((run, index) => {
    const head = run.ready === undefined ? `not measured: ${run.problem}` : `ready ${ms(run.ready)}`;
    return `run ${index + 1}: ${head} (${others(run)}${run.load ? `, load ${run.load}` : ""})`;
  });
  const good = valid(runs);
  if (good.length === 0) {
    return [...lines, "nothing could be measured"].join("\n");
  }
  const of = (key) => {
    const times = good.map((run) => run[key]).filter((time) => time !== undefined);
    return times.length > 0 ? median(times) : undefined;
  };
  lines.push(
    `ready after ${ms(of("ready"))}, the median of ${good.length} valid runs of ${runs.length}`,
    `medians: ${others({ interactive: of("interactive"), fields: of("fields"), largest: of("largest") })}`,
    `the target, on hardware like production's, is ${TARGET} ms; this judges nothing`,
  );
  const times = good.map((run) => run.ready);
  if (Math.max(...times) / Math.min(...times) > 1.2) {
    lines.push("The runs differ by more than 20 %: this machine is busy. Repeat this later.");
  }
  return lines.join("\n");
}

const TYPES = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript",
  ".css": "text/css",
  ".json": "application/json",
  ".png": "image/png",
};

// The headers and the gzipped files are those of the server's own (`assets.rs`).
const POLICY =
  "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' blob: data:; " +
  "font-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

async function serveSample() {
  const folder = fileURLToPath(new URL("../dist-sample/", import.meta.url));
  const server = createServer((request, response) => {
    const path = new URL(request.url, "http://localhost").pathname;
    const name = path === "/" ? "index.html" : normalize(path.replace(/^\/signing\//, "/"));
    const file = join(folder, name);
    if (!existsSync(file) || !(extname(file) in TYPES)) {
      response.writeHead(404).end();
      return;
    }
    const gzip = existsSync(`${file}.gz`);
    response.writeHead(200, {
      "content-type": TYPES[extname(file)],
      "content-security-policy": POLICY,
      "cache-control": path === "/" ? "no-store" : "public, max-age=31536000, immutable",
      ...(gzip && { "content-encoding": "gzip" }),
    });
    response.end(readFileSync(gzip ? `${file}.gz` : file));
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  return { url: `http://127.0.0.1:${server.address().port}/`, close: () => server.close() };
}

function launch(port) {
  return chromium.launch({
    executablePath: process.env.SIGNING_UI_CHROMIUM || undefined,
    args: port ? [`--remote-debugging-port=${port}`] : [],
  });
}

// Shows that the sample is what it should be, so that no empty page is measured.
// The text sample has no image, and its words are in the page.
async function checkSample(url, text = false) {
  const browser = await launch();
  try {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    const problems = [];
    page.on("console", (message) => message.type() === "error" && problems.push(message.text()));
    page.on("pageerror", (error) => problems.push(error.message));
    page.on("request", (request) => {
      if (!request.url().startsWith(`${new URL(url).origin}/`) && !request.url().startsWith("data:")) {
        problems.push(`a request to ${request.url()}`);
      }
    });
    await page.goto(url, { waitUntil: "networkidle" });
    const [width, fields, heading] = await page.evaluate(() => [
      document.querySelector("img")?.naturalWidth,
      document.querySelectorAll("input").length,
      document.querySelector("[lang] h3")?.textContent,
    ]);
    const right = text ? width === undefined && heading === "Sample agreement" : width === 960;
    if (!right || fields !== 50) {
      problems.push(`an image ${width} px wide, the heading ${heading} and ${fields} fields`);
    }
    if (problems.length > 0) {
      throw new Error(`the sample page is not right: ${problems.join("; ")}`);
    }
    console.log(`Chromium ${browser.version()}; ${text ? "the text view" : "one image of 960 px"}, 50 fields`);
  } finally {
    await browser.close();
  }
}

function freePort() {
  return new Promise((resolve) => {
    const server = createServer().listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
}

async function measure(url, port) {
  const result = await lighthouse(url, { port, output: "json", logLevel: "error" }, {
    extends: "lighthouse:default",
    settings: SETTINGS,
  });
  return result.lhr;
}

// One run. It has a new browser, so its cache is empty, and that browser is closed before
// the next run, also when this one is lost: then `lost` rejects.
export async function attempt(url, lost, { start = launch, look = measure } = {}) {
  let browser;
  try {
    const port = await freePort();
    browser = await start(port);
    return read(await Promise.race([look(url, port), lost]));
  } catch (error) {
    return { problem: error?.message || String(error) };
  } finally {
    // One that is gone may refuse.
    await browser?.close().catch(() => {});
  }
}

async function main([given]) {
  const sample = given ? undefined : await serveSample();
  const url = given ?? sample.url;
  // Lighthouse can lose the browser outside of what it awaits. Then the run is lost,
  // not the runs before it. Before the first run, nothing can go on.
  let lose = (error) => {
    console.error(error);
    process.exit(1);
  };
  process.on("uncaughtException", (error) => lose(error));
  try {
    const pages = sample
      ? [["The sample page", url, false], ["The same agreement, read as text", `${url}?text`, true]]
      : [[url, url]];
    for (const [, address, text] of sample ? pages : []) {
      await checkSample(address, text);
    }
    console.log(
      `${cpus()[0]?.model ?? "unknown CPU"}, ${cpus().length} cores, ` +
        `${(totalmem() / 2 ** 30).toFixed(0)} GiB of RAM`,
    );
    let code = 0;
    for (const [name, address] of pages) {
      const runs = [];
      while (runs.length < RUNS) {
        const lost = new Promise((_, reject) => {
          lose = reject;
        });
        runs.push({ ...(await attempt(address, lost)), load: loadavg()[0].toFixed(1) });
      }
      console.log(`${name}:\n${summary(runs)}`);
      if (failed(runs)) code = 1;
    }
    return code;
  } finally {
    sample?.close();
  }
}

// Only when started directly, not when a test imports it.
if (process.argv[1] && import.meta.url === pathToFileURL(realpathSync(process.argv[1])).href) {
  process.exitCode = await main(process.argv.slice(2));
}
