import { expect, test } from "vitest";

import Download from "./screens/Download.vue";
import { fill, mount, press, serve, visit } from "./test/server.ts";

test("the tap opens the link and a code unlocks the file names", async () => {
  visit("/signing/d/token");
  const calls = serve(
    { body: { step: "access_code" } },
    { body: { step: "ready", canCombine: true, subject: "Private", documents: [{ id: 4, name: "Report" }] } },
  );
  const page = mount(Download);
  expect(calls).toHaveLength(0);
  await press(page, "Open documents");
  expect(calls[0]?.body).toEqual({ token: "token" });
  expect(calls[0]?.headers.get("x-signxline-signing")).toBe("1");
  expect(page.textContent).not.toContain("Private");
  fill(page.querySelector("input")!, "right");
  await press(page, "Continue");
  expect(calls[1]?.body).toEqual({ code: "right" });
  expect(page.querySelector("h1")?.textContent).toBe("Private");
  expect(page.querySelector('a[href$="/4"]')?.textContent).toContain("Report");
  expect(page.querySelector('a[href$="/combined"]')).not.toBeNull();
});

test("an expired link has no download controls", async () => {
  visit("/signing/d/expired");
  serve({ status: 404, body: { error: "unknown_link" } });
  const page = mount(Download);
  await press(page, "Open documents");
  expect(page.querySelector("h1")?.textContent).toBe("This download link has ended");
  expect(page.querySelector("a, button, input")).toBeNull();
});

test("individual links only", async () => {
  visit("/signing/d/token");
  serve({ body: { step: "ready", canCombine: false, subject: "Lease", documents: [{ id: 1, name: "Lease" }] } });
  const page = mount(Download);
  await press(page, "Open documents");
  expect(page.querySelectorAll("a")).toHaveLength(1);
  expect(page.querySelector("a")?.getAttribute("href")).toBe("/signing/api/download/files/1");
});
