import type { Locator } from "playwright-core";
import { test, expect, button, sign, done, audit, review } from "./fixtures";

test("read and sign with the keyboard", async ({ page, server }) => {
  async function tabTo(target: Locator) {
    await expect(target).toBeVisible();
    // Bound the number of focus stops, never the speed of tabbing.
    for (let step = 0; step < 30; step++) {
      if (await target.evaluate(el => el === document.activeElement)) break;
      await page.keyboard.press("Tab");
      await expect.poll(() => page.evaluate(() => {
        const el = document.activeElement!;
        const bar = document.querySelector(".bar");
        if (!bar || bar.contains(el) || el.closest("dialog") || el === document.body) return true;
        const r = el.getBoundingClientRect();
        const b = bar.getBoundingClientRect();
        return r.bottom <= b.top || r.top >= b.bottom;
      })).toBe(true);
    }
    await expect(target).toBeFocused();
  }
  async function enter(target: Locator) {
    await expect(target).toBeEnabled();
    await tabTo(target);
    await page.keyboard.press("Enter");
  }
  await page.goto(await (await server.send({ text: true })).mail());
  for (const name of ["I agree", "Continue"]) {
    await expect(button(page, name)).toBeVisible();
    await expect(page.locator("h1")).toBeFocused();
    await expect(page.locator(".only-read")).toHaveText(await page.locator("h1").innerText());
    await audit(page);
    await enter(button(page, name));
  }
  await expect(sign(page)).toBeVisible();
  await audit(page);
  await enter(button(page, "Text of this page"));
  await expect(page.locator("section .given")).toHaveText(/First clause\s+Second clause/);
  await audit(page);
  await tabTo(page.getByRole("textbox"));
  await page.keyboard.type("Accepted");
  await enter(sign(page));
  await tabTo(page.getByLabel("Your name"));
  await page.keyboard.type("Test Signer");
  await enter(button(page, "Adopt"));
  await enter(button(page, "Finish"));
  await done(page);
  await audit(page);
});

test("help and invalid link", async ({ page, server }) => {
  await page.goto(await (await server.send()).mail());
  await button(page, "Help").click();
  await expect(page.getByRole("dialog")).toBeVisible();
  await audit(page);
  await page.goto(server.origin + "/s/" + "a".repeat(43));
  await expect(page.locator("h1")).toHaveText("This link doesn’t work");
  await audit(page);
});

test("waiting for an earlier signer", async ({ page, server }) => {
  const envelope = await server.send({ firstOrder: 2 });
  await page.goto(await envelope.mail());
  await expect(button(page, "I agree")).toBeVisible();
  await envelope.addFirst();
  await page.reload();
  await expect(button(page, "Check again")).toBeVisible();
  await audit(page);
});

test("read-only view after withdrawal", async ({ page, server }) => {
  const envelope = await server.send({ embedded: true });
  await envelope.void();
  await page.goto(await envelope.view(false));
  await expect(button(page, "Close")).toBeVisible();
  await expect(page.locator(".picture img")).toBeVisible();
  await audit(page);
});

test("opening and returning screens", async ({ page, server }) => {
  const envelope = await server.send({ embedded: true });
  const view = await envelope.view(false);
  // Hold the first answer, so that the opening screen stays for the scan.
  let resume!: () => void;
  const gate = new Promise<void>(resolve => { resume = resolve; });
  await page.route(/\/signing\/api\/sessions$/, async route => {
    await gate;
    await route.fallback();
  }, { times: 1 });
  await page.goto(view);
  await expect(page.locator("h1")).toHaveText("Sign documents");
  await audit(page);
  resume();
  await expect(button(page, "I agree")).toBeVisible();
  // An answer without content leaves the browser on the page it has.
  await page.route(/\/done\?/, route => route.fulfill({ status: 204 }));
  await button(page, "Finish later").click();
  await expect(page.locator("h1")).toHaveText("One moment…");
  await audit(page);
});

test("a guest signs on the device of a host", async ({ page, server }) => {
  const envelope = await server.send({ hosted: true, accessCode: "Guest 7" });
  await page.goto(await envelope.view(false));
  await expect(page.locator("h1")).toHaveText("Is Test Signer with you?");
  await audit(page);
  const before = page.url();
  await button(page, "Test Signer is here").click();
  await page.getByRole("textbox").fill("Guest 7");
  await audit(page);
  await button(page, "Continue").click();
  await expect(page.locator("h1")).toHaveText("Are you Test Signer?");
  await expect(page.locator("h1")).toBeFocused();
  expect(page.url()).not.toBe(before);
  await audit(page);
  // The guest's session outlives a reload, and the host's doesn't come back.
  await page.reload();
  await button(page, "Yes, I’m Test Signer").click();
  await review(page);
  await expect(sign(page)).toBeVisible();
});

for (const width of [320, 390, 768, 1280]) {
  for (const colorScheme of ["light", "dark"] as const) {
    test(`brand and phone at ${width} in ${colorScheme} mode`, async ({ page, server }) => {
      await page.setViewportSize({ width, height: 844 });
      await page.emulateMedia({ colorScheme });
      const { brands } = await server.call("POST", "/brands", {
        brandName: `Farm ${width} ${colorScheme}`, brandCompany: "<Farm>", isOverridingCompanyName: true,
        colors: [
          { name: "headerBackground", value: "#123" }, { name: "headerText", value: "#fff" },
          { name: "buttonPrimaryBackground", value: "#fed" }, { name: "buttonPrimaryText", value: "#111" },
        ],
        links: [{ linkType: "aboutDocusign", showLink: true, linkText: "About us", urlOrMailTo: "https://farm.example/" }],
      });
      const { brandId } = brands[0];
      const logo = Buffer.from("R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==", "base64");
      await server.call("PUT", `/brands/${brandId}/logos/primary`, logo);
      await page.goto(await (await server.send({ brandId, text: true })).mail());
      await expect(page.locator(".top img")).toHaveJSProperty("naturalWidth", 1);
      await expect(page.locator(".top")).toContainText("<Farm>");
      await expect(page.locator(".top")).toHaveCSS("background-color", "rgb(17, 34, 51)");
      await expect(button(page, "I agree")).toHaveCSS("background-color", "rgb(255, 238, 221)");
      await expect(page.getByRole("link", { name: "About us" })).toBeVisible();
      await audit(page);

      await page.goto(await (await server.send({ brandId, phone: true })).mail());
      await expect(page.locator(".top img")).toHaveJSProperty("naturalWidth", 1);
      await expect(button(page, "Text me")).toHaveCSS("background-color", "rgb(255, 238, 221)");
      await expect(page.getByRole("link", { name: "About us" })).toHaveCount(0);
      await audit(page);
      await button(page, "Text me").click();
      await expect(page.getByLabel("Six-digit code")).toBeVisible();
      await expect(page.locator(".top img")).toHaveJSProperty("naturalWidth", 1);
      await audit(page);
    });
  }
}

for (const width of [320, 390, 768, 1280]) {
  for (const colorScheme of ["light", "dark"] as const) {
    test(`held at ${width} in ${colorScheme} mode`, async ({ page, server }) => {
      await page.setViewportSize({ width, height: 844 });
      await page.emulateMedia({ colorScheme });
      await page.route(/\/signing\/api\/sessions$/, route => route.fulfill({
        json: { id: "00000000-0000-4000-8000-000000000001", state: { step: "held", idleSeconds: 1200 } },
      }));
      await page.goto(await (await server.send({ text: true })).mail());
      await expect(button(page, "Check again")).toBeVisible();
      await audit(page);
    });
  }
}

test("Help stays where it is while the disclosure loads", async ({ page, server }) => {
  let release = () => {};
  const held = new Promise<void>(resolve => { release = resolve; });
  await page.route(/\/disclosure$/, async route => {
    await held;
    await route.fallback();
  }, { times: 1 });
  await page.goto(await (await server.send()).mail());
  const place = () => button(page, "Help").boundingBox();
  await expect(button(page, "Help")).toBeVisible();
  const before = await place();
  release();
  await expect(button(page, "I agree")).toBeVisible();
  expect(await place()).toEqual(before);
});
