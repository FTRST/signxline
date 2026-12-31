import { test, expect, button, sign, done } from "./fixtures";

// A trace would keep the code typed into the field.
test.use({ trace: "off" });

test("an access code, a call and a signature", async ({ page, server }) => {
  const envelope = await server.send({ phone: true, accessCode: "Sample123" });
  await page.goto(await envelope.mail());
  await page.getByLabel("Access code", { exact: true }).fill("Sample123");
  await button(page, "Continue").click();
  await expect(button(page, "Call me").last()).toBeVisible();
  await page.reload();
  await page.getByRole("radio").last().check();
  await button(page, "Call me").click();
  await expect(page.getByLabel("Six-digit code")).toBeVisible();
  await page.reload();
  await page.getByLabel("Six-digit code").fill(await envelope.callCode());
  await button(page, "Continue").click();
  await button(page, "I agree").click();
  await button(page, "Continue").click();
  await sign(page).click();
  await page.getByLabel("Your name").fill("Test Signer");
  await button(page, "Adopt").click();
  await button(page, "Finish").click();
  await done(page);
});
