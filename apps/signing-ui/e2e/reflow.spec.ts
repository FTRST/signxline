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
    // The text view's own box: the page's words inside it carry lang="en" too (review finding 10).
    const text = page.locator(`[data-reflow='1'] .text[lang='${language}']`);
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

// PR #124 review, findings 5 and 9: the text view keeps what the PDF shows of a list's levels
// and of a <pre>'s columns, and a wide table can be scrolled with the keyboard.
test("lists keep their levels, <pre> its spaces, and a wide table scrolls by keyboard", async ({ page, server }) => {
  await page.setViewportSize({ width: 320, height: 640 });
  const cells = Array.from({ length: 12 }, (_, i) => `<td>Column${i}</td>`).join("");
  const html = "<h1>Terms</h1><ul><li>Obligation<ul><li>Exception</li></ul></li><li>Second</li></ul>" +
    "<pre>Item     Debit     Credit\nRent               500</pre>" +
    `<table><tr>${cells}</tr></table><p><ds-signature></ds-signature></p>`;
  await page.goto(await (await server.send({ html })).mail());
  await review(page);
  const text = page.locator("[data-reflow='1']");
  const outer = text.locator("ul").first();
  const inner = outer.locator("ul");
  await expect(inner).toContainText("Exception");
  const style = (el: typeof outer, name: string) => el.evaluate((e, n) => getComputedStyle(e).getPropertyValue(n), name);
  expect(await style(outer, "list-style-type")).toBe("disc");
  expect(await style(inner, "list-style-type")).toBe("circle");
  // The exception sits further in than the obligation it belongs to.
  const x = async (el: ReturnType<typeof text.locator>) => (await el.boundingBox())!.x;
  expect(await x(inner.locator("li"))).toBeGreaterThan(await x(outer.locator("> li").first()));
  // Both are announced as list items.
  await expect(text.getByRole("listitem")).toHaveCount(3);
  // The columns of the <pre> line up as sent.
  const pre = text.getByText(/^Item/);
  expect(await pre.evaluate(e => (e as HTMLElement).innerText)).toContain("Item     Debit     Credit");
  const box = text.locator(".table");
  await expect(box).toHaveAttribute("tabindex", "0");
  await expect(box).toHaveAttribute("role", "region");
  await box.focus();
  await page.keyboard.press("ArrowRight");
  await expect.poll(() => box.evaluate(e => e.scrollLeft)).toBeGreaterThan(0);
  await page.evaluate(() => scrollTo(0, document.documentElement.scrollHeight));
  await audit(page);
});

test("Finish stays where it is while the signature's image loads", async ({ page, server }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(await (await server.send({ html: source("en") })).mail());
  await review(page);
  const text = page.locator("[data-reflow='1']");
  await text.getByRole("textbox").fill("Lisbon");
  let release = () => {};
  const held = new Promise<void>(resolve => { release = resolve; });
  await page.route(/\/signatures\/[0-9a-f-]{36}$/, async route => {
    await held;
    await route.fallback();
  });
  await text.getByRole("button", { name: /^Sign / }).click();
  await page.getByLabel("Your name").fill("Test Signer");
  await button(page, "Adopt").click();
  const image = text.locator("img");
  await expect(image).toBeAttached();
  await expect(page.getByRole("status").filter({ hasText: "Saved" })).toBeVisible();
  const loaded = () => image.evaluate((e: HTMLImageElement) => e.naturalWidth > 0);
  const place = () => button(page, "Finish").boundingBox();
  expect(await loaded()).toBe(false);
  const before = await place();
  release();
  await expect.poll(loaded).toBe(true);
  expect(await place()).toEqual(before);
});

// #116: a drop-down and a radio group of an HTML source are chosen with the keyboard in the text
// view, the pages show the same choice, and the envelope's form data holds it once finished.
test("a drop-down and a radio group of an HTML source answer the keyboard", async ({ page, server }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  const radio = (value: string) =>
    `<p><input type="radio" data-ds-type="radioGroup" name="pay" value="${value}"> by ${value}</p>`;
  const html = "<h1>Order</h1><p>Colour: <select data-ds-type=\"list\" name=\"colour\">" +
    "<option value=\"r\">Red</option><option value=\"g\">Green</option></select></p>" +
    radio("Card") + radio("Bank") + "<p><ds-signature></ds-signature></p>";
  const envelope = await server.send({ html });
  await page.goto(await envelope.mail());
  await review(page);
  const text = page.locator("[data-reflow='1']");
  const list = text.getByRole("combobox");
  await list.focus();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  await expect(list).toHaveValue("1");
  const radios = text.getByRole("radio");
  await expect(radios).toHaveCount(2);
  await radios.first().focus();
  await page.keyboard.press("Space");
  await expect(radios.first()).toBeChecked();
  // The arrow moves to the next radio of the group, in the next line, and chooses it.
  await page.keyboard.press("ArrowDown");
  await expect(radios.last()).toBeChecked();
  await expect(radios.last()).toBeFocused();
  await expect(radios.first()).not.toBeChecked();
  await page.keyboard.press("Tab");
  await expect(page.getByRole("status").filter({ hasText: "Saved" })).toBeVisible();
  // The pages show the same choices.
  await button(page, "Page view of Agreement").click();
  const sheet = page.locator(".sheet");
  await expect(sheet.getByRole("combobox")).toHaveValue("1");
  await expect(sheet.getByRole("radio").last()).toBeChecked();
  await button(page, "Text view of Agreement").click();
  await expect(list).toHaveValue("1");
  await text.getByRole("button", { name: /^Sign / }).click();
  await page.getByLabel("Your name").fill("Test Signer");
  await button(page, "Adopt").click();
  await button(page, "Finish").click();
  await done(page);
  await expect.poll(() => envelope.status()).toBe("completed");
  const items = await envelope.formData();
  const item = (name: string) => items.find((i: { name: string }) => i.name === name);
  expect(item("colour")).toMatchObject({ listSelectedValue: "g" });
  expect(item("pay")).toMatchObject({ value: "Bank" });
});
