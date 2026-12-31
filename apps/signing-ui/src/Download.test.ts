import { expect, test } from "vitest";

import Download from "./screens/Download.vue";
import { fill, mount, press, serve, settle, visit } from "./test/server.ts";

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

test("the download asks for its own phone code after the access code", async () => {
  visit("/signing/d/token");
  const phone = { numbers: ["••••01"], calls: true };
  const calls = serve(
    { body: { step: "access_code" } },
    { body: { step: "phone", ...phone } },
    { body: { step: "phone_code", ...phone, index: 0, way: "call" } },
    { status: 403, body: { error: "wrong_code" } },
    { body: { step: "ready", subject: "Lease", documents: [] } },
  );
  const page = mount(Download);
  await press(page, "Open documents");
  await fill(page.querySelector("input")!, "right");
  await press(page, "Continue");
  await press(page, "Call me");
  expect(calls[2].path).toBe("/signing/api/download/phone");
  expect(calls[2].body).toEqual({ index: 0, way: "call" });
  const field = page.querySelector("input")!;
  await fill(field, "123456");
  await press(page, "Continue");
  expect(document.activeElement).toBe(field);
  expect(field.getAttribute("aria-invalid")).toBe("true");
  await fill(field, "012345");
  await press(page, "Continue");
  expect(calls[4].path).toBe("/signing/api/download/phone-code");
  expect(calls[4].body).toEqual({ code: "012345" });
  expect(page.querySelector("h1")?.textContent).toBe("Lease");
});

test("a reload resumes the same download without asking for a second code", async () => {
  visit("/signing/d/token");
  const body = { step: "phone_code", numbers: ["••••00"], way: "text", index: 0 };
  const calls = serve({ body, headers: { "x-download-session": "opaque" } }, { body }, { status: 401 });
  const page = mount(Download);
  await press(page, "Open documents");
  expect(history.state).toEqual({ download: "opaque" });
  const resumed = mount(Download);
  await settle();
  expect(calls[1].method).toBe("GET");
  expect(calls[1].headers.get("x-download-session")).toBe("opaque");
  expect(resumed.querySelector("#phone-code")).not.toBeNull();
  const replaced = mount(Download);
  await settle();
  expect(replaced.textContent).toContain("Open documents");
  expect(history.state).toBeNull();
});

test("showing the download again checks a lock", async () => {
  visit("/signing/d/token");
  const calls = serve({ body: { step: "locked", lockSeconds: 900 } }, { body: { step: "access_code" } });
  const page = mount(Download);
  await press(page, "Open documents");
  expect.soft(page.textContent).toContain("Wait 15 minutes, then");
  window.dispatchEvent(new Event("pageshow"));
  await settle();
  expect(calls).toHaveLength(2);
  expect(page.querySelector("input")).not.toBeNull();
});
