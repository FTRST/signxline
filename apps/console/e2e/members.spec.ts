import { randomUUID } from "node:crypto";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { audit, button, enrol, expect, test } from "./fixture";

test("an administrator manages a membership, a group and shared access", async ({ page, server }) => {
  const code = enrol(server);
  const id = randomUUID();
  const suffix = id.slice(0, 8);
  const name = "Pat " + suffix;
  const group = "Support " + suffix;
  writeFileSync(join(server.cwd, "agent.yaml"), JSON.stringify({
    users: [{ id, name: "Agent " + suffix, email: id + "@example.test", password: "change-me-now" }],
    memberships: [{ account: "0b9e2d4c-3f1a-4c8e-9d2b-6a7f1e5c3b01", user: id, default: true, role: "sender" }],
  }));
  server.cli("seed", "agent.yaml");
  await server.call("POST", "/users/5d3c1a7e-8b2f-4e6d-a1c9-3f7b2e8d4a02/authorizations", {
    authorizations: [{ agentUser: { userId: id }, permission: "Edit" }],
  });
  await page.goto(server.origin + "/console/login");
  await page.getByLabel("Email address").fill("admin@example.test");
  await page.getByLabel("Password").fill("change-me-now");
  await button(page, "Sign in").click();
  await page.getByLabel("Code").fill(code());
  await button(page, "Continue").click();
  const link = (name: string) => page.getByRole("link", { name, exact: true });
  await link("Manage people").click();
  await page.setViewportSize({ width: 320, height: 800 });
  await button(page, "Invite").click();
  await page.getByLabel("Name", { exact: true }).fill(name);
  await page.getByLabel("Email address").fill(suffix + "@example.test");
  await page.getByLabel("Profile").selectOption({ label: "DS Viewer" });
  await audit(page);
  await button(page, "Send invitation").click();
  const edit = button(page, "Edit " + name);
  await expect(edit).toBeVisible();
  await link("Groups").click();
  await button(page, "New group").click();
  await page.getByLabel("Group name").fill(group);
  await audit(page);
  await button(page, "Save group").click();
  await expect(button(page, "Edit " + group)).toBeVisible();
  await link("People").click();
  await edit.click();
  await page.getByLabel("Profile").selectOption({ label: "DS Sender" });
  await page.getByLabel(group).check();
  await button(page, "Save member").click();
  const row = page.getByRole("listitem").filter({ has: edit });
  await expect(row).toContainText(group);
  await expect(row).toContainText("DS Sender");
  await edit.click();
  page.once("dialog", dialog => dialog.accept());
  await button(page, "Close").click();
  await expect(row).toContainText("Closed");
  await edit.click();
  await button(page, "Open again").click();
  await expect(row).toContainText("Invited");
  await link("Shared access").click();
  const grant = page.getByRole("listitem").filter({ hasText: "Agent " + suffix });
  await expect(grant).toContainText("edit envelopes");
  await audit(page);
  page.once("dialog", dialog => dialog.accept());
  await grant.getByRole("button", { name: "End" }).click();
  await expect(page.getByText("Shared access ended.")).toBeVisible();
  await expect(grant).toHaveCount(0);
  await page.goto(await server.visit("console", await server.draft()));
  await expect(link("Manage people")).toHaveCount(0);
});
