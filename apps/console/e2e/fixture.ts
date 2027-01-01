import { createHmac, randomUUID } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { button, done, review, sign } from "../../signing-ui/e2e/helpers";
import { expect, test as base, type FrameLocator, type Locator, type Page } from "@playwright/test";
// The signing page's tests have the same server. It needs that folder's packages.
import { start, document as pdf } from "../../signing-ui/e2e/server.mjs";

export { expect, button };
export { audit } from "../../signing-ui/e2e/helpers";
export type App = Page | FrameLocator;
type Server = Awaited<ReturnType<typeof start>>;
const servers = new WeakMap<Page, Server>();

export const test = base.extend<{ page: Page }, { server: Server, login: string }>({
  login: ["password", { scope: "worker", option: true }],
  server: [async ({ login }, use) => {
    const server = await start(20, async ready => { await expect.poll(ready).toBe(true); }, login);
    try {
      await use(server);
    } finally {
      await server.close();
    }
  }, { scope: "worker" }],
  page: async ({ page, server }, use) => {
    servers.set(page, server);
    const problems: string[] = [];
    page.on("pageerror", error => problems.push(String(error)));
    await use(page);
    expect(problems).toEqual([]);
  },
});

export const banner = (app: App) => app.getByRole("group", { name: "Who you are here" });

/** Opens the link in a frame of another site. */
export async function framed(page: Page, parent: string, url: string) {
  await page.goto(parent);
  await page.evaluate(src => {
    const frame = document.createElement("iframe");
    frame.style.cssText = "position:fixed;inset:0;width:100%;height:100%;border:none";
    frame.src = src;
    document.body.append(frame);
  }, url);
  return page.frameLocator("iframe");
}

/** As `framed`, except in WebKit, which keeps no cookie for a site in a frame of
 * another: there the visit opens by itself. `at` is where it is. */
export async function embedded(page: Page, parent: string, url: string) {
  const alone = page.context().browser()!.browserType().name() === "webkit";
  if (alone) await page.goto(url);
  const app: App = alone ? page : await framed(page, parent, url);
  const at = () => alone ? page.mainFrame() : page.frames().find(f => f.parentFrame())!;
  return { app, at, alone };
}

/** Waits for a page's picture. It moves what is below it, so that a click there
 * can miss, and it notices the end of a visit. */
export async function drawn(app: App) {
  await expect.poll(() => app.locator(".sheet img").evaluateAll(all =>
    all.some(one => (one as HTMLImageElement).naturalWidth > 0))).toBe(true);
}

export function endVisit(server: Server, id: string, how: "revoked" | "sessionEnd") {
  // Age this visit past the 30-minute idle limit. Rust checks the exact boundary.
  const db = new DatabaseSync(join(server.cwd, "data/signxline.db"), { timeout: 60_000 });
  try {
    const sql = how === "revoked" ? "DELETE FROM console_visit WHERE target_id = ?"
      : "UPDATE console_visit SET started_at = started_at - 1860000, last_active_at = last_active_at - 1860000 WHERE target_id = ?";
    expect(db.prepare(sql).run(id).changes).toBe(1);
  } finally {
    db.close();
  }
}

export const admin = "5d3c1a7e-8b2f-4e6d-a1c9-3f7b2e8d4a02";
const other = "fb9e2d4c-3f1a-4c8e-9d2b-6a7f1e5c3b01";

export function enrol(server: Server) {
  writeFileSync(join(server.cwd, "second.yaml"), JSON.stringify({
    accounts: [{ id: other, name: "Second account" }],
    memberships: [{ account: other, user: admin, default: false, role: "admin" }],
  }));
  server.cli("seed", "second.yaml");
  // Each login needs a fresh factor, even in the same 30-second step.
  const uri = new URL(server.cli("user", "totp", "enable", "--user", admin).trim());
  const secret = uri.searchParams.get("secret")!;
  const bits = Array.from(secret, letter =>
    "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567".indexOf(letter).toString(2).padStart(5, "0")).join("");
  const key = Buffer.from(bits.match(/.{8}/g)!.map(byte => parseInt(byte, 2)));
  return () => {
    const counter = Buffer.alloc(8);
    counter.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 30000)));
    const hash = createHmac("sha1", key).update(counter).digest();
    return String((hash.readUInt32BE(hash[19] & 15) & 0x7fffffff) % 1000000).padStart(6, "0");
  };
}

export async function journey(page: Page, mode: "touch" | "keyboard" | "mouse", signedIn = false): Promise<void> {
  const server = servers.get(page)!;
  async function tabTo(target: Locator) {
    await expect(target).toBeVisible();
    await expect(target).toBeEnabled();
    // Bound the number of controls, not the time it takes to reach them.
    for (let n = 0; n < 150; n++) {
      // Back for what lies behind: past the last control some browsers leave the page.
      const way = await target.evaluate(el => {
        const now = document.activeElement;
        if (now === el) return;
        return now && now !== document.body && now.compareDocumentPosition(el) & Node.DOCUMENT_POSITION_PRECEDING ? "Shift+Tab" : "Tab";
      });
      if (!way) return;
      await page.keyboard.press(way);
    }
    await expect(target).toBeFocused();
  }
  async function activate(target: Locator) {
    if (mode === "touch") return target.tap();
    if (mode === "mouse") return target.click();
    await tabTo(target);
    const space = await target.evaluate(el => el.matches("input[type=checkbox], input[type=file]"));
    await page.keyboard.press(space ? "Space" : "Enter");
  }
  const press = (name: string) => activate(button(page, name));
  async function enter(target: Locator, value: string | (() => string)) {
    if (mode === "keyboard") await tabTo(target);
    // Firefox can put the focus back into the field that a page focuses by itself.
    else for (let n = 0; n < 5; n++) {
      await activate(target);
      if (await target.evaluate(el => el === document.activeElement)) break;
    }
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.type(typeof value === "string" ? value : value());
  }

  if (!signedIn) {
    const code = enrol(server);
    await page.goto(server.origin + "/console/login");
    // The page focuses this field by itself, in Firefox sometimes late.
    await expect(page.getByLabel("Email address")).toBeFocused();
    await enter(page.getByLabel("Email address"), "admin@example.test");
    await enter(page.getByLabel("Password"), "change-me-now");
    await press("Sign in");
    await enter(page.getByLabel("Code"), code);
    await press("Continue");
  }
  await press("New");
  const file = page.waitForEvent("filechooser");
  await activate(page.getByLabel("First file"));
  await (await file).setFiles({ name: "lease.pdf", mimeType: "application/pdf", buffer: Buffer.from(pdf(), "base64") });
  await press("Create draft");
  await expect(button(page, "Open draft")).toBeVisible();
  const id = await page.locator('[role=status] bdi:visible').innerText();
  await press("Open draft");
  const subject = "Agreement " + randomUUID();
  await enter(page.locator('[name=subject]'), subject);
  await page.keyboard.press("Tab");
  const saved = page.getByText("Saved", { exact: true });
  await expect(saved).toBeVisible();
  const people = ["Ari Lane", "Jo Lee"].map(name => ({ name, email: randomUUID() + "@example.test" }));
  for (const person of people) {
    await press("Add a person");
    await enter(page.locator('[name=name]'), person.name);
    await enter(page.locator('[name=email]'), person.email);
    await activate(page.locator("fieldset").filter({ has: page.locator('[name=email]') }).getByRole("button", { name: "Apply" }));
    await expect(button(page, "Change " + person.name)).toBeEnabled();
  }
  const fields = page.getByRole("region", { name: "Fields in this file" }).locator("ol button");
  for (const [index, person] of people.entries()) {
    const owner = page.locator("select[name=for]");
    if (mode === "keyboard") {
      await tabTo(owner);
      await page.keyboard.press(index ? "End" : "Home");
    } else await owner.selectOption({ label: person.name });
    await expect(owner.locator("option:checked")).toHaveText(person.name);
    await press("Add in the middle of the page");
    await expect(fields.filter({ hasText: person.name })).toBeEnabled();
    if (!index) {
      await enter(page.locator('input[name=x]'), "10");
      await page.keyboard.press("Enter");
      await expect(fields.filter({ hasText: "0.14 in from the left" })).toBeVisible();
    }
    await expect(saved).toBeVisible();
  }
  await page.reload();
  await press(subject);
  await expect(fields.filter({ hasText: "Signature" })).toHaveCount(2);
  await drawn(page);
  await press("Review before sending");
  await expect(button(page, "Send now")).toBeVisible();
  for (const check of await page.getByLabel("I have checked this").all()) await activate(check);
  await press("Send now");
  await expect(page.locator("dd:visible").filter({ hasText: /^Sent$/ })).toBeVisible();
  if (signedIn) return;
  for (const person of people) {
    await page.goto(await server.mail(person.email));
    await review(page, activate);
    await activate(sign(page));
    await enter(page.getByLabel("Your name"), person.name);
    await press("Adopt");
    await press("Finish");
    await done(page);
  }
  await server.mail(people[0].email, true);
  await page.goto(server.origin + "/console/");
  await press(subject);
  await expect(page.getByText("Completion finished")).toBeVisible();
  for (const person of people) await expect(page.locator("section p").filter({ hasText: person.name + " · Done" })).toBeVisible();
  for (const kind of ["combined", "certificate"]) {
    const download = page.waitForEvent("download");
    await press(kind + ".pdf · Signed");
    const saved = join(server.cwd, kind + ".pdf");
    await (await download).saveAs(saved);
    const bytes = readFileSync(saved);
    expect(bytes.equals(await server.download(id, kind))).toBe(true);
  }
  await press("Back to envelopes");
  const accounts = page.getByLabel("Switch account");
  if (mode === "keyboard") {
    await tabTo(accounts);
    const index = await accounts.locator("option").evaluateAll((options, id) => options.findIndex(o => o.getAttribute("value") === id), other);
    expect(index).toBeGreaterThanOrEqual(0);
    await page.keyboard.press(index ? "End" : "Home");
  } else await accounts.selectOption(other);
  await expect(page.locator("header bdi").last()).toHaveText(other);
  await expect(page.getByText("No envelopes on this page.")).toBeVisible();
  await page.context().setOffline(true);
  await press("Refresh");
  await expect(page.getByText("Could not load envelopes.", { exact: false })).toBeVisible();
  await page.context().setOffline(false);
  await press("Retry");
  await expect(page.getByText("No envelopes on this page.")).toBeVisible();
  await press("Sign out");
  await expect(page.getByText("Signed out.", { exact: false })).toBeVisible();
  expect((await page.request.get(server.origin + "/console/api/session")).status()).toBe(401);
}
