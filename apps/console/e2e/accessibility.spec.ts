import { audit, banner, button, expect, framed, test } from "./fixture";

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
    });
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
  });
}

test("accessibility: narrow embedded review", async ({ page, server }) => {
  await page.setViewportSize({ width: 320, height: 640 });
  const app = await framed(page, server.parent, await server.visit("sender", await server.draft()));
  await button(app, "Continue").click();
  await button(app, "Review before sending").click();
  await expect(button(app, "Send now")).toBeVisible();
  await button(app, "Send now").scrollIntoViewIfNeeded();
  await expect(banner(app).last()).toBeInViewport();
  const frame = page.frames().find(f => f.parentFrame())!;
  await audit(frame);
  expect(await frame.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
});
