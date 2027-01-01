import { audit, button, enrol, expect, test } from "./fixture";

test("an admin adds a brand and a sender can choose it in a visit", async ({ page, server }) => {
  const code = enrol(server);
  await page.goto(server.origin + "/console/login");
  await page.getByLabel("Email address").fill("admin@example.test");
  await page.getByLabel("Password").fill("change-me-now");
  await button(page, "Sign in").click();
  await page.getByLabel("Code").fill(code());
  await button(page, "Continue").click();
  await page.getByRole("link", { name: "Manage brands" }).click();
  await button(page, "New brand").click();
  await page.getByLabel("Brand name").fill("Harbour");
  await page.getByLabel("Header text", { exact: true }).fill("#1a4f8b");
  await expect(page.getByText(/Text will appear in white/)).toBeVisible();
  await page.getByLabel("Sending default").check();
  await audit(page);
  await button(page, "Save brand").click();
  await button(page, "Edit Harbour").click();
  await page.getByLabel("Add primary logo").setInputFiles({
    name: "logo.gif", mimeType: "image/gif", buffer: Buffer.from("R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==", "base64"),
  });
  await expect(page.getByRole("img", { name: "primary logo" })).toBeVisible();
  await audit(page);
  await page.getByLabel("Brand name").fill("Harbour 2");
  page.once("dialog", dialog => dialog.dismiss());
  await button(page, "Back to brands").click();
  await expect(page.getByLabel("Brand name")).toHaveValue("Harbour 2");
  page.once("dialog", dialog => dialog.accept());
  await button(page, "Back to brands").click();
  await expect(button(page, "Edit Harbour")).toBeVisible();
  await page.goto(server.origin + "/console/");
  await page.getByRole("link", { name: "Manage people" }).click();
  // A click while the list is read does nothing.
  await expect(page.getByRole("button", { name: /^Edit / }).first()).toBeVisible();
  await page.getByRole("link", { name: "Groups", exact: true }).click();
  await button(page, "Edit Everyone").click();
  await page.getByLabel("Harbour", { exact: true }).check();
  await audit(page);
  await button(page, "Save group").click();
  await expect(page.getByText("Group saved.")).toBeVisible();
  await button(page, "Edit Everyone").click();
  await expect(page.getByLabel("Harbour", { exact: true })).toBeChecked();
  const draft = await server.draft();
  await page.goto(await server.visit("console", draft));
  const choice = page.getByRole("combobox", { name: "Brand", exact: true });
  const saved = page.waitForResponse(r => r.request().method() === "PATCH");
  await choice.selectOption({ label: "Harbour" });
  expect((await saved).status()).toBe(200);
  await expect(page.getByText("Saved", { exact: true })).toBeVisible();
  await expect(page.getByRole("link", { name: "Manage brands" })).toHaveCount(0);
  await audit(page);
  await page.goto(await server.visit("console", draft));
  await expect(choice.locator("option:checked")).toHaveText("Harbour");
});
