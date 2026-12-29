// A document made from HTML, read as text that fits a phone (Plan 2.4, spec §6).
import type { Page } from "playwright-core";
import { test, expect, button, done, review, audit } from "./fixtures";

const TEXTS = {
  en: ["Terms of sale", "The buyer pays on delivery.", "Item", "Chair", "City"],
  de: ["Kaufvertrag", "Der Käufer zahlt bei Lieferung.", "Gegenstand", "Stuhl", "Ort"],
  he: ["חוזה מכר", "הקונה משלם בעת המסירה.", "פריט", "כיסא", "עיר"],
};

function source(language: keyof typeof TEXTS) {
  const [title, clause, item, chair, city] = TEXTS[language];
  return `<html lang="${language}"><h1>${title}</h1><p>${clause} <b>1.</b></p>` +
    `<ul><li>${clause}</li></ul><table><tr><th>${item}</th><td>${chair}</td></tr></table>` +
    `<p>${city}: <input data-ds-type="text" name="city"></p><p><ds-signature></ds-signature></p>`;
}

const fits = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth <= innerWidth);

test("a document from HTML is signed to the end on a phone", async ({ page, server }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  const envelope = await server.send({ html: source("en") });
  await page.goto(await envelope.mail());
  await review(page);
  const text = page.locator("[data-reflow='1']");
  await expect(text.getByRole("heading", { name: "Terms of sale" })).toBeVisible();
  await expect(text.locator("table")).toContainText("Chair");
  await expect(page.locator(".sheet")).toHaveCount(0);
  expect(await fits(page)).toBe(true);
  await text.getByRole("textbox").fill("Lisbon");
  // The same value in the pages, and back in the text.
  await button(page, "Page view of Agreement").click();
  await expect(page.locator(".sheet").getByRole("textbox")).toHaveValue("Lisbon");
  await button(page, "Text view of Agreement").click();
  await expect(text.getByRole("textbox")).toHaveValue("Lisbon");
  await text.getByRole("button", { name: /^Sign / }).click();
  await page.getByLabel("Your name").fill("Test Signer");
  await button(page, "Adopt").click();
  await expect(button(page, "Finish")).toBeVisible();
  expect(await fits(page)).toBe(true);
  await button(page, "Finish").click();
  await done(page);
  await expect.poll(() => envelope.status()).toBe("completed");
});

for (const language of ["en", "de", "he"] as const) {
  test(`the text view at 320 pixels in ${language}, light and dark`, async ({ page, server }) => {
    await page.setViewportSize({ width: 320, height: 640 });
    await page.goto(await (await server.send({ html: source(language) })).mail());
    await review(page);
    const text = page.locator(`[data-reflow='1'] [lang='${language}']`);
    await expect(text.getByRole("heading", { name: TEXTS[language][0] })).toBeVisible();
    if (language === "he") await expect(text).toHaveAttribute("dir", "rtl");
    else await expect(text).not.toHaveAttribute("dir");
    for (const colorScheme of ["light", "dark"] as const) {
      await page.emulateMedia({ colorScheme });
      expect(await fits(page)).toBe(true);
      // The action bar sticks to the foot of the screen, and a field that scrolls under it is partly
      // covered, which axe counts against the field's size. Taller Hebrew lines put the signature
      // there at 640 pixels. At the end of the page nothing is under the bar.
      await page.evaluate(() => scrollTo(0, document.documentElement.scrollHeight));
      await audit(page);
    }
  });
}
