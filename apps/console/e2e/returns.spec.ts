import { endVisit, banner, button, expect, framed, test } from "./fixture";

for (const outcome of ["error", "sessionEnd", "revoked"] as const) {
  test(`returns: embedded visit ends on ${outcome}`, async ({ page, server }) => {
    const id = await server.draft();
    const app = await framed(page, server.parent, await server.visit("sender", id));
    await expect(button(app, "Add a person")).toBeVisible();
    if (outcome === "error") {
      // The resource is denied while the visit itself still works.
      await page.route("**/api/envelopes/" + id, route => route.fulfill({ status: 401, json: {} }));
    } else {
      endVisit(server, id, outcome);
    }
    await button(app, "Refresh").click();
    if (outcome === "revoked") {
      await expect(app.getByText(/This visit has ended/)).toBeVisible();
      await expect(banner(app)).toHaveCount(0);
    } else {
      await expect(app.locator("body")).toHaveText("Returned");
      expect(new URL(page.frames().find(f => f.parentFrame())!.url()).searchParams.get("event")).toBe(outcome);
    }
    expect(page.url()).toBe(server.parent);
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
  const app = await framed(page, server.parent, await server.visit("sender", await server.draft()));
  const finished = page.waitForResponse("**/api/finish");
  await page.route("**/api/finish", async route => {
    const first = await route.fetch();
    expect(first.ok()).toBe(true);
    const replay = await route.fetch();
    expect(replay.status()).toBe(401);
    await route.fulfill({ response: first });
  });
  await button(app, "Cancel").click();
  expect((await finished).ok()).toBe(true);
  await expect(app.locator("body")).toHaveText("Returned");
  expect(page.frames().find(f => f.parentFrame())!.url()).toContain("event=cancel");
});
