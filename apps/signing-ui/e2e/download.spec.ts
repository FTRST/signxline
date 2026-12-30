import { test, expect, button, sign, done, audit } from "./fixtures";

test.use({ viewport: { width: 390, height: 844 } });

test("a completed copy by email, using the keyboard", async ({ page, server }) => {
  const envelope = await server.send({ accessCode: "Sample123" });
  await page.goto(await envelope.mail());
  await page.getByLabel("Access code", { exact: true }).fill("Sample123");
  for (const name of ["Continue", "I agree", "Continue"]) await button(page, name).press("Enter");
  await sign(page).press("Enter");
  await page.getByLabel("Your name").fill("Test Signer");
  // Unlike click, press does not wait for the preview to enable the button.
  await expect(button(page, "Adopt")).toBeEnabled();
  await button(page, "Adopt").press("Enter");
  await button(page, "Finish").press("Enter");
  await done(page);
  await expect(page.getByRole("link", { name: "Download my copy" })).toBeVisible();

  await page.goto(await envelope.mail(1, true));
  await audit(page);
  await page.keyboard.press("Tab");
  await expect(button(page, "Open documents")).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("heading", { name: "Enter your access code" })).toBeFocused();
  await expect(page.getByText("Test agreement")).toHaveCount(0);
  await audit(page);
  await page.keyboard.press("Tab");
  await page.keyboard.type("Sample123");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("heading", { name: "Test agreement" })).toBeFocused();
  await audit(page);
  await page.keyboard.press("Tab");
  await expect(page.getByRole("link", { name: "All documents with the certificate" })).toBeFocused();
  const file = page.waitForEvent("download");
  await page.keyboard.press("Enter");
  expect((await file).suggestedFilename()).toBe("combined-with-certificate.pdf");
});
