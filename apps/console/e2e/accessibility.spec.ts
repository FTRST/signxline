import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { audit, banner, button, drawn, embedded, expect, journey, test } from "./fixture";

for (const [name, height] of [["phone", 640], ["1280 × 800 at 400%", 200]] as const) {
  test(`accessibility: reflow and focus on a ${name}`, async ({ page, server }) => {
    await page.setViewportSize({ width: 320, height });
    await page.goto(await server.visit("console", await server.draft()));
    await expect(button(page, "Add a person")).toBeVisible();
    await expect(page.locator(".sheet .field")).toBeVisible();
    await audit(page);
    await page.evaluate(() => {
      document.documentElement.dir = "rtl";
      document.documentElement.lang = "ar";
      document.querySelector("h1")!.textContent = "المغلفات المرسلة ".repeat(20);
      for (const el of document.querySelectorAll("main button:not(.field), main label > span, main h3, main h4")) {
        if (!el.children.length) el.textContent += " المغلفات المرسلة".repeat(4);
      }
    });
    await audit(page);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    const field = page.locator(".sheet .field").first();
    await field.click();
    const left = page.getByLabel("From the left", { exact: true });
    await left.fill("10");
    await left.press("Enter");
    await expect(page.locator("ol button").filter({ hasText: "0.14 in from the left" })).toBeVisible();
    await expect.poll(() => field.evaluate(el => {
      const sheet = el.closest(".sheet")!.getBoundingClientRect();
      return Math.round((el.getBoundingClientRect().left - sheet.left) * 612 / sheet.width);
    })).toBe(10);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    await page.keyboard.press("Tab");
    await expect(page.locator("input[name=y]")).toBeFocused();
    await expect.poll(() => page.evaluate(() => {
      const box = document.activeElement!.getBoundingClientRect();
      return box.top >= Math.max(0, document.querySelector("header")!.getBoundingClientRect().bottom)
        && box.bottom <= innerHeight;
    })).toBe(true);
    // A keyboard on the screen leaves less to see, but the page keeps its size.
    await page.evaluate(() => {
      const seen = Math.round(innerHeight * .6);
      scrollBy(0, document.activeElement!.getBoundingClientRect().bottom - innerHeight + 4);
      Object.defineProperty(visualViewport!, "height", { configurable: true, value: seen });
      visualViewport!.dispatchEvent(new Event("resize"));
    });
    await expect(page.locator("input[name=y]")).toBeFocused();
    await expect.poll(() => page.evaluate(() => {
      const box = document.activeElement!.getBoundingClientRect();
      return box.bottom <= visualViewport!.height && box.top >= document.querySelector("header")!.getBoundingClientRect().bottom;
    })).toBe(true);
  });
}

test("accessibility: narrow embedded review", async ({ page, server }) => {
  await page.setViewportSize({ width: 320, height: 640 });
  const { app, at } = await embedded(page, server.parent, await server.visit("sender", await server.draft()));
  await button(app, "Continue").click();
  await expect(button(app, "Continue")).toHaveCount(0);
  await drawn(app);
  await button(app, "Review before sending").click();
  await expect(button(app, "Send now")).toBeVisible();
  await button(app, "Send now").scrollIntoViewIfNeeded();
  await expect(banner(app).first()).toBeInViewport();
  const frame = at();
  await audit(frame);
  await frame.evaluate(() => scrollTo(0, document.documentElement.scrollHeight));
  await expect(banner(app).first()).toBeInViewport();
  expect(await frame.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
});

test("accessibility: hostile names are shown as text", async ({ page, server }) => {
  await page.setViewportSize({ width: 320, height: 640 });
  const id = await server.draft();
  // Whatever is in the database, not only what a new draft may have.
  const db = new DatabaseSync(join(server.cwd, "data/signxline.db"), { timeout: 60_000 });
  const name = "<img src=x onerror=alert(1)>\u202e\r\n" + "W".repeat(60);
  db.prepare("UPDATE envelope SET email_subject = ? WHERE id = ?").run(name, id);
  db.prepare("UPDATE document SET name = ? WHERE envelope_id = ?").run(name, id);
  db.close();
  await page.goto(await server.visit("console", id));
  await expect(button(page, "Add a person")).toBeVisible();
  await expect(page.getByText("<img src=x onerror=alert(1)>U+202EU+000DU+000A", { exact: false }).first()).toBeVisible();
  await expect(page.locator("img[src=x]")).toHaveCount(0);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await drawn(page);
  await button(page, "Review before sending").click();
  await expect(button(page, "Back to editing")).toBeInViewport();
});

test("accessibility: accepting an account invitation", async ({ page, server }) => {
  const account = "0b9e2d4c-3f1a-4c8e-9d2b-6a7f1e5c3b01";
  const email = `guest-${crypto.randomUUID()}@example.test`;
  const result = await server.call("POST", "/users", {
    newUsers: [{ email, userName: "Guest", activationAccessCode: "Orchard" }],
  });
  const link = new URL(server.cli("user", "activate", "--account", account,
    "--user", result.newUsers[0].userId).trim());
  await page.goto(server.origin + link.pathname + link.hash);
  const code = page.getByLabel("Access code");
  await expect(code).toBeFocused();
  await audit(page);
  await code.fill("Wrong");
  await page.getByLabel("Choose a password").fill("SpringDays3!");
  await button(page, "Accept invitation").click();
  await expect(page.getByRole("alert")).toBeVisible();
  await expect(code).toBeFocused();
  await audit(page);
  await code.fill("Orchard");
  await page.getByLabel("Choose a password").fill("SpringDays3!");
  await button(page, "Accept invitation").click();
  await expect(page.getByText(/You have joined/)).toBeVisible();
  await audit(page);
});

for (const login of ["password", "both", "provider"]) {
  test.describe(login, () => {
    const variant = test.extend({ login: [login, { scope: "worker" }] });
    variant("accessibility: sign-in choices and invitation", async ({ page, server }) => {
      await page.goto(server.origin + "/console/login");
      const provider = page.getByRole("link", { name: "Continue with Example & Co" });
      await expect(provider).toHaveCount(login === "password" ? 0 : 1);
      await expect(page.getByLabel("Password")).toHaveCount(login === "provider" ? 0 : 1);
      if (login !== "password") {
        if (login === "both") await expect(page.getByLabel("Email address")).toBeFocused();
        await page.keyboard.press(login === "both" ? "Shift+Tab" : "Tab");
        await expect(provider).toBeFocused();
        await expect(provider).toHaveCSS("outline-style", "solid");
      }
      await audit(page);
      if (login === "password") return;
      const email = `guest-${crypto.randomUUID()}@example.test`;
      const result = await server.call("POST", "/users", {
        newUsers: [{ email, userName: "Guest", activationAccessCode: "Orchard" }],
      });
      const link = new URL(server.cli("user", "activate", "--account",
        "0b9e2d4c-3f1a-4c8e-9d2b-6a7f1e5c3b01", "--user", result.newUsers[0].userId).trim());
      await page.goto(server.origin + link.pathname + link.hash);
      await expect(page.getByRole("link", { name: /Sign in with Example & Co/ })).toBeVisible();
      await expect(page.getByLabel("Choose a password")).toHaveCount(login === "both" ? 1 : 0);
      await audit(page);
    });
  });
}

const signup = test.extend({ login: ["signup", { scope: "worker" }] });
signup("accessibility: sign up and create the first envelope", async ({ page, server }) => {
  const email = `owner-${crypto.randomUUID()}@example.test`;
  await page.goto(server.origin + "/console/login");
  await page.getByRole("link", { name: "Create an account" }).click();
  await expect(page.getByLabel("Email address")).toBeFocused();
  await audit(page);
  await page.getByLabel("Email address").fill(email);
  await button(page, "Continue").click();
  await expect(page.getByText(/Check your email/)).toBeVisible();
  await audit(page);
  await page.goto(await server.mail(email));
  await expect(page.getByLabel("Account name")).toBeFocused();
  expect(new URL(page.url()).hash).toBe("");
  await audit(page);
  await page.getByLabel("Account name").fill("Orchard");
  await page.getByLabel("Your name").fill("Ada Lane");
  await page.getByLabel("Choose a password").fill("SpringDays3!");
  await page.getByLabel("I agree to the terms").check();
  await button(page, "Create account").click();
  await expect(page.getByText(/Your account is ready/)).toBeVisible();
  await audit(page);
  await page.getByRole("link", { name: "Sign in" }).click();
  await page.getByLabel("Email address").fill(email);
  await page.getByLabel("Password").fill("SpringDays3!");
  await button(page, "Sign in").click();
  await journey(page, "mouse", true);
  await audit(page);
});

test("accessibility: text delivery and phone numbers", async ({ page, server }) => {
  await page.goto(await server.visit("console", await server.draft()));
  await button(page, "Add a person").click();
  await page.locator("[name=name]").fill("Jo");
  await page.getByLabel("Send the invitation by").selectOption("text");
  await page.getByLabel("Country code", { exact: true }).fill("+1");
  await page.getByLabel("Phone number", { exact: true }).fill("4155550100");
  await page.locator("select[name=check]").selectOption("call");
  await page.getByLabel("Number 1", { exact: true }).fill("+14155550101");
  await button(page, "Add a number").click();
  await expect(page.locator("#check-1")).toBeFocused();
  await audit(page);
  await button(page, "Remove number 2").click();
  await expect(page.locator("#check-0")).toBeFocused();
  await button(page, "Apply").click();
  await expect(button(page, "Change Jo")).toBeVisible();
});
