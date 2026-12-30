import { expect, test } from "vitest";

import Download from "./screens/Download.vue";
import { t } from "./strings.ts";
import { at, mount, openApp, opened, press, refused, serve, visit } from "./test/server.ts";

test("an unavailable envelope gives no reason", async () => {
  const { place } = await openApp("/s/t", refused(403, "unavailable"));
  expect(place.querySelector("h1")?.textContent).toBe(t("problem.unavailable.title"));
  expect(place.textContent).toContain(t("problem.unavailable.text"));
});

test("a refused download asks for no code", async () => {
  visit("/signing/d/token");
  serve(refused(403, "unavailable"));
  const place = mount(Download);
  await press(place, t("download.open"));
  expect(place.querySelector("h1")?.textContent).toBe(t("problem.unavailable.title"));
  expect(place.querySelector("input, button")).toBeNull();
});

test("help includes the operator’s address", async () => {
  const abuseUrl = "mailto:abuse@example.org";
  const { place } = await openApp("/s/t", opened({ ...at("overview"), abuseUrl }));
  await press(place, t("help"));
  expect(place.querySelector(`dialog a[href="${abuseUrl}"]`)?.textContent).toBe(t("help.abuse"));
});
