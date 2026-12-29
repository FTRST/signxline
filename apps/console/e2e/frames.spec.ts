import { banner, button, drawn, expect, framed, test, type App } from "./fixture";

const shows = async (app: App, scope: string) => {
  for (const text of ["localhost:", "Example Admin", "Example Co", "0b9e2d4c-3f1a-4c8e-9d2b-6a7f1e5c3b01", "Example App", scope]) {
    await expect(banner(app).first()).toContainText(text);
  }
};

for (const frame of [false, true]) {
  test(`frames: a sender's visit goes its way ${frame ? "in a frame" : "at the top"}`, async ({ page, server, browserName }) => {
    const url = await server.visit("sender", await server.draft());
    if (!frame) await page.goto(url);
    const app = frame ? await framed(page, server.parent, url) : page;
    if (frame && browserName === "webkit") {
      // It keeps no cookie for a site in a frame of another, so the page says what helps.
      await expect(app.getByText("ask for a fresh link")).toContainText("in a tab of its own");
      return;
    }
    await shows(app, "Preparing and sending one envelope");
    await expect(app.getByRole("heading", { name: "People", exact: true })).toBeVisible();
    await button(app, "Continue").click();
    await expect(button(app, "Continue")).toHaveCount(0);
    await drawn(app);
    await button(app, "Review before sending").click();
    const send = button(app, "Send now");
    await expect(send).toBeVisible();
    await expect(banner(app)).toHaveCount(2);
    await send.scrollIntoViewIfNeeded();
    await expect(banner(app).first()).toBeInViewport();
    for (const box of await app.getByLabel("I have checked this").all()) await box.check();
    await send.click();
    await expect(app.locator("body")).toHaveText("Returned");
    const at = frame ? page.frames().find(f => f.parentFrame())! : page;
    const back = new URL(at.url());
    expect(back.origin + "/").toBe(server.parent);
    expect(back.searchParams.get("state")).toBe("keep");
    expect(back.searchParams.get("event")).toBe("send");
    if (frame) expect(page.url()).toBe(server.parent);
  });
}

for (const [name, event] of [["Save and leave", "save"], ["Cancel", "cancel"]]) {
  test(`frames: ${name} leads back and leaves nothing open`, async ({ page, server }) => {
    await page.goto(await server.visit("sender", await server.draft()));
    await button(page, "Continue").click();
    await expect(button(page, "Back")).toBeVisible();
    await button(page, "Back").click();
    await expect(button(page, "Continue")).toBeVisible();
    const own = page.url();
    await button(page, name).click();
    await expect(page.locator("body")).toHaveText("Returned");
    expect(new URL(page.url()).searchParams.get("event")).toBe(event);
    const answer = await page.context().request.get(own + "api/session", { ignoreHTTPSErrors: true });
    expect(answer.status()).toBe(401);
  });
}

test("frames: without the cookie the page explains itself and asks once", async ({ page, server }) => {
  // The browser drops the cookie that comes with the link.
  await page.route("**/console/open/*", async route => {
    const answer = await route.fetch({ maxRedirects: 0 });
    const { "set-cookie": cookie, location } = answer.headers();
    expect(cookie).toContain("SameSite=None");
    await page.context().clearCookies();
    // A made-up answer can't redirect.
    await route.fulfill({ contentType: "text/html", body: `<script>location.replace(${JSON.stringify(location)})</script>` });
  });
  let asked = 0;
  page.on("request", request => { if (request.url().endsWith("/api/session")) asked++; });
  const app = await framed(page, server.parent, await server.visit("edit", await server.draft()));
  await expect(app.getByText("ask for a fresh link")).toContainText("in a tab of its own");
  await expect(banner(app)).toHaveCount(0);
  expect(asked).toBe(1);
});

test("frames: a whole account is never shown in one", async ({ page, server }) => {
  const url = await server.visit("console");
  const shell = page.waitForResponse(r => new URL(r.url()).pathname.startsWith("/console/visit/"));
  const asked: string[] = [];
  page.on("request", request => { if (request.url().includes("/console/assets/")) asked.push(request.url()); });
  await framed(page, server.parent, url);
  expect((await shell).headers()["content-security-policy"]).toContain("frame-ancestors 'none'");
  // The browser drops the page and so doesn't load what it needs.
  await page.waitForTimeout(500);
  expect(asked).toEqual([]);
});

test("frames: an account's visit begins where it was asked to, and returns only if it can", async ({ page, server }) => {
  await page.goto(await server.visit("console"));
  await shows(page, "Everything in this account");
  await expect(button(page, "New")).toBeVisible();
  await button(page, "Return to application").click();
  await expect(page.locator("body")).toHaveText("Returned");
  expect(page.url()).toBe(server.parent + "done?state=keep");

  const draft = await server.draft();
  await page.goto(await server.visit("console", draft));
  await button(page, "Back to envelopes").click();
  await expect(page.locator("body")).toHaveText("Returned");

  await page.goto(await server.visit("console", draft, false));
  await expect(page.getByRole("heading", { name: "People", exact: true })).toBeVisible();
  await expect(button(page, "Return to application")).toHaveCount(0);
  await button(page, "Back to envelopes").click();
  await expect(button(page, "New")).toBeVisible();
});

test("frames: a second tab follows the first", async ({ page, server }) => {
  await page.goto(await server.visit("sender", await server.draft()));
  await expect(button(page, "Continue")).toBeVisible();
  const other = await page.context().newPage();
  await other.goto(page.url());
  await expect(button(other, "Continue")).toBeVisible();
  await button(page, "Cancel").click();
  await expect(page.locator("body")).toHaveText("Returned");
  await expect(other.locator("body")).toHaveText("Returned");
  expect(new URL(other.url()).searchParams.get("event")).toBe("cancel");
});
