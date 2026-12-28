import { expect, test as base, type FrameLocator, type Page } from "@playwright/test";
// The signing page's tests have the same server. It needs that folder's packages.
import { start } from "../../signing-ui/e2e/server.mjs";

export { expect };
export type App = Page | FrameLocator;
type Server = Awaited<ReturnType<typeof start>>;

export const test = base.extend<{ page: Page }, { server: Server }>({
  server: [async ({}, use) => {
    const server = await start(20, async ready => { await expect.poll(ready).toBe(true); });
    try {
      await use(server);
    } finally {
      await server.close();
    }
  }, { scope: "worker" }],
  page: async ({ page }, use) => {
    const problems: string[] = [];
    page.on("pageerror", error => problems.push(String(error)));
    await use(page);
    expect(problems).toEqual([]);
  },
});

export const button = (app: App, name: string) => app.getByRole("button", { name, exact: true });
export const banner = (app: App) => app.getByRole("group", { name: "Who you are here" });

/** Opens the link in a frame of another site. */
export async function framed(page: Page, parent: string, url: string) {
  await page.goto(parent);
  await page.evaluate(src => {
    const frame = document.createElement("iframe");
    frame.style.cssText = "position:fixed;inset:0;width:100%;height:100%;border:none";
    frame.src = src;
    document.body.append(frame);
  }, url);
  return page.frameLocator("iframe");
}
