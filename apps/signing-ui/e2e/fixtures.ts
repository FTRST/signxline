import { expect, test as base } from "@playwright/test";
export { audit, button, done, review, sign } from "./helpers";
import { start } from "./server.mjs";

export { expect };
type Server = Awaited<ReturnType<typeof start>>;
export const test = base.extend<{ idle: number; server: Server }, { serve: (minutes: number) => Promise<Server> }>({
  idle: [20, { option: true }],
  serve: [async ({}, use) => {
    let current: Server | undefined;
    let minutes: number;
    try {
      await use(async idle => {
        if (current && minutes === idle) return current;
        await current?.close();
        current = undefined;
        minutes = idle;
        current = await start(idle, async ready => { await expect.poll(ready).toBe(true); });
        return current;
      });
    } finally {
      await current?.close();
    }
  }, { scope: "worker" }],
  server: async ({ serve, idle }, use) => use(await serve(idle)),
  page: async ({ page, server }, use) => {
    const problems: string[] = [];
    await page.exposeFunction("reportPolicy", (directive: string) => problems.push(directive));
    await page.addInitScript(() => {
      document.addEventListener("securitypolicyviolation", event => {
        (window as Window & typeof globalThis & { reportPolicy: (name: string) => void })
          .reportPolicy(event.violatedDirective);
      });
    });
    let started = false;
    let returned = false;
    // Redirect hops do not all go through Playwright's route handler.
    page.on("request", request => {
      if (request.redirectedFrom() && new URL(request.url()).origin !== server.origin) {
        problems.push("unexpected cross-origin redirect");
      }
    });
    await page.route("**/*", async route => {
      const request = route.request();
      const url = new URL(request.url());
      if (!returned && url.origin === server.origin) {
        started = true;
      } else if (!started && request.isNavigationRequest() && url.href === server.parent) {
        // The outer document loads before the signer enters the frame.
      } else if (started && !returned && request.isNavigationRequest() && url.href.startsWith(server.parent + "done?")) {
        returned = true;
      } else {
        problems.push("unexpected request to " + url.origin);
        return route.abort();
      }
      await route.continue();
    });
    await use(page);
    expect(problems).toEqual([]);
  },
});
