import { admin, audit, button, enrol, expect, test } from "./fixture";

test("an operator limits an account, suspends it and lifts that", async ({ page, server }) => {
  const code = enrol(server);
  server.cli("operator", "add", "--user", admin);
  await page.goto(server.origin + "/console/login");
  await page.getByLabel("Email address").fill("admin@example.test");
  await page.getByLabel("Password").fill("change-me-now");
  await button(page, "Sign in").click();
  await page.getByLabel("Code").fill(code());
  await button(page, "Continue").click();
  const link = page.getByRole("link", { name: "All accounts", exact: true });
  await link.click();
  await page.setViewportSize({ width: 320, height: 800 });
  await page.getByLabel("Name or whole account ID").fill("SECOND");
  await button(page, "Search").click();
  await expect(page.getByText("1 in total")).toBeVisible();
  await audit(page);
  await page.getByRole("link", { name: "Second account" }).click();
  await expect(page.getByRole("heading", { name: "Second account" })).toBeVisible();
  await audit(page);

  await button(page, "Change limits").click();
  await page.getByLabel("Users: kind of limit").selectOption("limit");
  await page.getByLabel("Users: at most").fill("7");
  await audit(page);
  await button(page, "Save limits").click();
  await expect(page.getByText("Limits changed.")).toBeVisible();
  await expect(page.getByRole("definition").filter({ hasText: /^7$/ })).toBeVisible();

  await button(page, "Suspend account").click();
  await page.getByLabel(/^Everything, for fraud/).check();
  await page.getByLabel("Reason").fill("Fraud report");
  await audit(page);
  await button(page, "Suspend account").click();
  await expect(page.getByText("Everything is stopped")).toBeVisible();
  await audit(page);
  page.once("dialog", dialog => dialog.accept());
  await button(page, "Lift suspension").click();
  await expect(page.getByText("Suspension lifted.")).toBeVisible();
  await button(page, "Back to all accounts").click();
  await button(page, "Back to envelopes").click();
  await expect(link).toBeFocused();
});
