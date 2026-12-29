import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { endVisit, banner, button, embedded, expect, test } from "./fixture";

for (const outcome of ["error", "sessionEnd", "revoked"] as const) {
  test(`returns: embedded visit ends on ${outcome}`, async ({ page, server }) => {
    const id = await server.draft();
    const { app, at, alone } = await embedded(page, server.parent, await server.visit("sender", id));
    await expect(button(app, "Add a person")).toBeVisible();
    // A page picture still loading would notice the end before the click does.
    await expect.poll(() => app.locator("img").evaluateAll(all =>
      all.some(one => (one as HTMLImageElement).naturalWidth > 0))).toBe(true);
    if (outcome === "error") {
      // The resource is denied while the visit itself still works.
      await page.route("**/api/envelopes/" + id, route => route.fulfill({ status: 401, json: {} }));
    } else {
      endVisit(server, id, outcome);
    }
    // The page may see by itself that the visit is over, before the button is reached.
    void button(app, "Refresh").click().catch(() => {});
    if (outcome === "revoked") {
      await expect(app.getByText(/This visit has ended/)).toBeVisible();
      await expect(banner(app)).toHaveCount(0);
    } else {
      await expect(app.locator("body")).toHaveText("Returned");
      expect(new URL(at().url()).searchParams.get("event")).toBe(outcome);
    }
    if (!alone) expect(page.url()).toBe(server.parent);
  });
}

test("returns: review keeps identity and gives focus back without a callback", async ({ page, server }) => {
  await page.goto(await server.visit("console", await server.draft(), false));
  await expect(button(page, "Return to application")).toHaveCount(0);
  const opener = button(page, "Review before sending");
  await opener.click();
  const review = page.locator("section").filter({ has: button(page, "Back to editing") }).last();
  await expect(review.getByRole("group", { name: "Who you are here" })).toContainText("Example App");
  await button(page, "Back to editing").click();
  await expect(opener).toBeFocused();
});

test("returns: a duplicate finish cannot replace the first exit", async ({ page, server }) => {
  const { app, at } = await embedded(page, server.parent, await server.visit("sender", await server.draft()));
  const finished = new Promise<number[]>(resolve => page.route("**/api/finish", async route => {
    const first = await route.fetch();
    const replay = await route.fetch();
    resolve([first.status(), replay.status()]);
    // The page may have seen by itself that the visit is over, and left.
    await route.fulfill({ response: first }).catch(() => {});
  }));
  await button(app, "Cancel").click();
  expect(await finished).toEqual([200, 401]);
  await expect(app.locator("body")).toHaveText("Returned");
  expect(at().url()).toContain("event=cancel");
});

test("returns: whoever comes back later is led on, but not forever", async ({ page, server }) => {
  await page.goto(await server.visit("sender", await server.draft()));
  await expect(button(page, "Cancel")).toBeVisible();
  const own = page.url();
  await button(page, "Cancel").click();
  await expect(page.locator("body")).toHaveText("Returned");
  await page.goto(own);
  await expect(page.locator("body")).toHaveText("Returned");
  expect(new URL(page.url()).searchParams.get("event")).toBe("cancel");

  const db = new DatabaseSync(join(server.cwd, "data/signxline.db"), { timeout: 60_000 });
  // The five minutes are over. Rust checks the exact boundary.
  expect(db.prepare("UPDATE console_exit SET deadline = deadline - 300000").run().changes).toBeGreaterThan(0);
  db.close();
  await page.goto(own);
  await expect(page.locator("main [role=status]")).toContainText("can't be opened here");
  expect(page.url()).toBe(own);
});
