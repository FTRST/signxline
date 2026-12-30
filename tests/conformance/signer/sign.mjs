import { execFileSync } from "node:child_process";
import { mkdirSync, existsSync } from "node:fs";
import { chromium } from "playwright-core";
import { mailCount, snapshot, textCount, textSnapshot, waitForDownload, waitForInvitation, waitForText } from "./mail.mjs";

function trust() {
  for (const path of [".pki", ".local/share/pki"]) {
    const dir = `${process.env.HOME}/${path}/nssdb`;
    if (existsSync(dir + "/cert9.db")) continue;
    mkdirSync(dir, { recursive: true });
    const cert = (...args) => execFileSync("certutil", ["-d", "sql:" + dir, ...args]);
    cert("-N", "--empty-password");
    cert("-A", "-n", "conformance", "-t", "C,,", "-i", "/trust/ca.crt");
  }
}

async function templateFields(page, values, seen) {
  if (values) {
    seen.values = {};
    for (const name of Object.keys(values)) {
      if (name === "radio1") {
        const radio = page.locator('input[type="radio"]:checked:visible');
        seen.values[name] = (await radio.getAttribute("aria-label")).split(", ").at(-1);
        continue;
      }
      const field = page.getByLabel(new RegExp("^" + name + ", ")).filter({ visible: true });
      seen.values[name] = await field.evaluate(f => {
        if (f.type === "checkbox") return String(f.checked);
        if (f.tagName === "SELECT") return f.selectedOptions[0].text;
        return f.value ?? f.textContent;
      });
    }
  }
  for (const field of await page.locator("select:required:visible").all()) {
    if (await field.inputValue() === "-1") await field.selectOption({ index: 1 });
  }
  for (const field of await page.locator('input[type="radio"]:required:visible').all()) {
    if (await field.evaluate(f => f.validity.valueMissing)) await field.check();
  }
  // The number is optional and no example gives it. Typed here, it has to arrive.
  for (const field of await page.locator('input[inputmode="decimal"]:visible').all()) {
    if (!await field.inputValue()) await field.fill("10");
  }
}

const sms = "/data/sms";

async function provePhone(page, button, phone, opened) {
  const hidden = async () => {
    const text = await page.locator("body").innerText();
    if (/please sign|sample text for email body|lorem|conformance signer/i.test(text) ||
        text.includes(phone.to.slice(2)) || await page.locator("canvas, .document").count()) {
      throw new Error("unexpected phone screen");
    }
  };
  const challenge = async (state, step) => {
    if (state.step !== step || state.envelope || state.documents || state.sender || state.inPerson ||
        state.numbers?.[0] !== "••••" + phone.to.slice(-2)) throw new Error("unexpected phone challenge");
    await hidden();
  };
  await button("Text me").waitFor();
  await challenge((await (await opened).json()).state, "phone");
  const sent = page.waitForResponse(r => r.url().endsWith("/phone") && r.ok());
  await button("Text me").click();
  const field = page.locator("#phone-code");
  await field.waitFor();
  await challenge(await (await sent).json(), "phone_code");
  const code = await waitForText(sms, phone.since, phone.to, "code");
  const wrong = code === "000000" ? "000001" : "000000";
  await field.fill(wrong);
  await button("Continue").click();
  await page.getByRole("alert").filter({ hasText: "isn’t right" }).waitFor();
  await hidden();
  await field.fill(code);
  await button("Continue").click();
  return { code, wrong };
}

export async function sign({ url, phone, accessCode, wrongCode, values = {}, expect }) {
  trust();
  const browser = await chromium.launch({ timeout: 300_000 });
  try {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    page.setDefaultTimeout(300_000);
    const button = name => page.getByRole("button", { name, exact: true });
    if (expect.returnUrl) {
      await page.route(new URL(expect.returnUrl).origin + "/**", route => route.fulfill({ contentType: "text/html", body: "Returned" }));
    }
    const content = expect.documents && page.waitForResponse(r => r.url().endsWith("/content") && r.ok());
    const opened = phone && page.waitForResponse(r => r.url().endsWith("/signing/api/sessions") && r.ok());
    await page.goto(url);
    const seen = {};
    if (phone) seen.phone = await provePhone(page, button, phone, opened);
    if (expect.hosted) {
      await button(`${expect.name} is here`).click();
      await button(`Yes, I’m ${expect.name}`).click();
    }
    if (accessCode) {
      const submit = async value => {
        await page.getByLabel("Access code", { exact: true }).fill(value);
        await button("Continue").click();
      };
      await submit(wrongCode);
      await page.getByRole("alert").filter({ hasText: "isn’t right" }).waitFor();
      await submit(accessCode);
    }
    await button("I agree").click();
    if (expect.documents) {
      await button("Continue").waitFor();
      const docs = page.locator("h2 + ul > li");
      if (await docs.count() !== 1) throw new Error("wrong document count");
    }
    await button("Continue").click();
    const fields = expect.reflow ? page.locator("[data-reflow='1']") : page;
    const empty = fields.getByRole("button", { name: /^(Sign|Initial) .*, empty$/ });
    await empty.first().waitFor();
    if (expect.reflow) await fields.getByRole("textbox").fill(expect.reflow);
    if (content) seen.documents = (await (await content).json()).documents.map(d => String(d.id));
    if (expect.template) await templateFields(page, expect.values, seen);
    if (expect.checked !== undefined) await page.getByRole("checkbox").setChecked(expect.checked);
    if (expect.salary) {
      // The examples call the field "Salary", and Java's "salary".
      const fields = await page.getByLabel(/^salary, /i).evaluateAll(found => found.map(f => f.value ?? f.textContent));
      if (fields.length !== 1) throw new Error("salary not shown");
      seen.salary = fields[0].trim();
    }
    for (const [label, value] of Object.entries(values)) await page.getByLabel(label).fill(value);
    const adopted = new Set();
    for (let left = await empty.count(); left > 0; left = await empty.count()) {
      const field = empty.first();
      const kind = (await field.getAttribute("aria-label")).split(" ")[0];
      await field.click();
      if (!adopted.has(kind)) {
        await page.getByLabel("Your name").fill(expect.name);
        await button("Adopt").click();
        adopted.add(kind);
      }
      // A second click on a signed field would open the dialog to change it.
      const end = Date.now() + 300_000;
      while (await empty.count() >= left) {
        if (Date.now() >= end) throw new Error("a field stays empty");
        await page.waitForTimeout(50);
      }
    }
    await button("Finish").click();
    if (expect.returnUrl) {
      // Some examples add a `state` of their own to the address.
      await page.waitForURL((at) => at.origin + at.pathname === expect.returnUrl
        && at.searchParams.getAll("event").join() === "signing_complete");
    } else {
      await page.getByRole("heading", { name: "There’s nothing left to do" }).waitFor();
    }
    return { finished: true, seen };
  } finally {
    await browser.close();
  }
}

async function inspect({ files }) {
  const { getDocument } = await import("pdfjs-dist/legacy/build/pdf.mjs");
  const { unzipSync } = await import("fflate");
  const results = {};
  for (const [id, base64] of Object.entries(files)) {
    const data = Uint8Array.from(Buffer.from(base64, "base64"));
    if (id === "archive") {
      const names = [];
      const parts = unzipSync(data, { filter: entry => (names.push(entry.name), true) });
      results.archive = names.map(name => ({ name, base64: Buffer.from(parts[name]).toString("base64") }));
      continue;
    }
    const task = getDocument({ data, verbosity: 0, isEvalSupported: false });
    const pdf = await task.promise;
    const pages = [];
    for (let n = 1; n <= pdf.numPages; n++) {
      const text = await (await pdf.getPage(n)).getTextContent();
      pages.push(text.items.map(item => item.str).join(" "));
    }
    results[id] = pages;
    await task.destroy();
  }
  return results;
}

// Neither browser diagnostics nor the input (links and codes) go to a log.
const mail = "/data/mail";
async function accountPage(visit) {
  trust();
  const browser = await chromium.launch({ timeout: 300_000 });
  try {
    // A context of its own may open more pages.
    const page = await (await browser.newContext()).newPage();
    page.setDefaultTimeout(300_000);
    return await visit(page);
  } finally {
    await browser.close();
  }
}

async function identity(page, { mode, email, password, url, redirect }) {
  const step = name => console.error("identity: " + name);
  const oauth = "https://account-d.docusign.com";
  const provider = "https://login.example.test";
  let invitation;
  if (mode === "invite") {
    step("read invitation mail");
    invitation = await waitForInvitation(mail, [], email, undefined, true);
    await page.goto(invitation, { waitUntil: "commit" });
    const opened = page.context().waitForEvent("page");
    opened.catch(() => {});
    await page.getByRole("link", { name: "Sign in with zeroauthy" }).click();
    page = await opened;
    page.setDefaultTimeout(300_000);
  } else {
    await page.goto(url ?? oauth + "/console/login");
  }
  step("check password option and choose provider");
  const link = page.getByRole("link", { name: "Continue with zeroauthy" });
  await link.waitFor();
  if (await page.locator('input[name="password"]').count() !== Number(mode === "sdk")) throw new Error();
  const authorize = page.waitForRequest(r => r.url().startsWith(provider + "/authorize?"));
  authorize.catch(() => {});
  await link.click();
  const params = new URL((await authorize).url()).searchParams;
  if (params.get("code_challenge_method") !== "S256" || !params.get("code_challenge") ||
      params.get("redirect_uri") !== oauth + "/oauth/oidc/callback") throw new Error();
  step("enter provider credentials");
  const username = page.locator("#username");
  await username.waitFor();
  if (new URL(page.url()).origin !== provider) throw new Error();
  await username.fill(email);
  const field = page.locator("#password");
  if (!await field.isVisible()) await username.press("Enter");
  await field.waitFor();
  if (new URL(page.url()).origin !== provider) throw new Error();
  await field.fill(password);
  const callback = page.waitForResponse(r => r.url().startsWith(oauth + "/oauth/oidc/callback?"));
  callback.catch(() => {});
  await field.press("Enter");
  step("check provider callback");
  const response = await callback;
  if (!new URL(response.url()).searchParams.has("code")) throw new Error();
  if (mode === "deny") {
    if (response.status() !== 403) throw new Error();
    await page.getByText("This login has no user here.", { exact: false }).waitFor();
    return { refused: true };
  }
  if (response.status() >= 400) throw new Error();
  if (mode === "invite") {
    step("reopen invitation in signed in session");
    await page.waitForLoadState("domcontentloaded");
    const review = await page.context().newPage();
    review.setDefaultTimeout(300_000);
    await review.goto(invitation, { waitUntil: "commit" });
    await review.getByRole("button", { name: "Accept invitation" }).click();
    await review.getByText("You have joined the account.", { exact: false }).waitFor();
    return { joined: true };
  }
  step("allow access and collect authorization code");
  const returned = page.waitForRequest(r => r.url().startsWith(redirect + "?"));
  returned.catch(() => {});
  await page.getByRole("button", { name: "Allow", exact: true }).click();
  const result = new URL((await returned).url()).searchParams;
  return { code: result.get("code"), state: result.get("state") };
}

const actions = {
  identity: request => accountPage(page => identity(page, request)),
  async activate({ since, email, password, accessCode }) {
    const link = await waitForInvitation(mail, since, email, undefined, true);
    return accountPage(async page => {
      await page.goto(link, { waitUntil: "commit" });
      await page.getByLabel("Access code").fill(accessCode);
      await page.getByLabel("Choose a password").fill(password);
      await page.getByRole("button", { name: "Accept invitation" }).click();
      await page.getByText("You have joined the account.", { exact: false }).waitFor();
      return { joined: true };
    });
  },
  login: ({ url, redirect, email, password }) => accountPage(async page => {
    // Nothing answers at the return address, and a route doesn't see redirects.
    const returned = page.waitForRequest(r => r.url().startsWith(redirect + "?"));
    returned.catch(() => {});
    await page.goto(url);
    await page.locator("#email").fill(email);
    await page.locator("#password").fill(password);
    await page.getByRole("button", { name: "Sign in" }).click();
    await page.getByRole("button", { name: "Allow", exact: true }).click();
    const params = new URL((await returned).url()).searchParams;
    return { code: params.get("code"), state: params.get("state") };
  }),
  count: ({ since, to }) => mailCount(mail, since, to),
  textCount: ({ since, to }) => textCount(sms, since, to),
  download: ({ since, to }) => waitForDownload(mail, since, to),
  textSnapshot: () => textSnapshot(sms),
  text: ({ since, to, kind }) => waitForText(sms, since, to, kind),
  snapshot: () => snapshot(mail),
  invitation: ({ since, to, company }) => waitForInvitation(mail, since, to, undefined, false, company),
  closed: ({ url }) => accountPage(async page => {
    await page.goto(url);
    await page.getByRole("heading", { name: "There’s nothing left to do", exact: true }).waitFor();
    return { refused: true };
  }),
  sign, inspect,
};
try {
  let input = "";
  for await (const part of process.stdin) input += part;
  const request = JSON.parse(input);
  console.log(JSON.stringify(await actions[request.action](request)));
} catch (error) {
  const safe = ["wrong company in invitation", "two invitations for the signer", "no invitation for the signer", "salary not shown", "wrong document count"];
  console.log(JSON.stringify({ error: safe.includes(error.message) ? error.message : "signer operation failed" }));
  process.exitCode = 1;
}
