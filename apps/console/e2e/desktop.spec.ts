import { audit, button, enrol, expect, test } from "./fixture";

test("the command that the page gives makes the key that it then shows", async ({ page, server }) => {
  const code = enrol(server);
  await page.goto(server.origin + "/console/login");
  await page.getByLabel("Email address").fill("admin@example.test");
  await page.getByLabel("Password").fill("change-me-now");
  await button(page, "Sign in").click();
  await page.getByLabel("Code").fill(code());
  await button(page, "Continue").click();
  const link = page.getByRole("link", { name: "Connect the desktop app", exact: true });
  await link.click();
  await page.setViewportSize({ width: 320, height: 800 });
  const command = page.getByLabel("Command for the server operator");
  await expect(command).toBeVisible();
  await audit(page);
  // As a shell would read it.
  const words = (await command.innerText()).replace(/\\\n/g, " ").match(/"[^"]*"|\S+/g)!
    .map(word => word.replace(/^"|"$/g, ""));
  expect(words.shift()).toBe("signxline");
  const made = server.cli(...words);
  await button(page, "Back to envelopes").click();
  await expect(link).toBeFocused();
  await link.click();
  await expect(page.getByText(server.origin, { exact: true })).toBeVisible();
  const key = page.getByRole("definition").last();
  await expect(key).toHaveText(/^[0-9a-f-]{36}$/);
  expect(String(made)).toContain(await key.innerText());
  await audit(page);
});
