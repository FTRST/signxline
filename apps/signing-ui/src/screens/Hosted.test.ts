import { expect, test } from "vitest";

import { t } from "../strings.ts";
import { ID, SESSION, at, openApp, opened, press, refused, sender } from "../test/server.ts";

const inPerson = { hostName: "Hedda Host", guestName: "Gus Guest" };
const who = { host: "Hedda Host", guest: "Gus Guest", sender: sender.name };
const OTHER = ID.replace(/1$/, "2");
const host = { step: "host_presence", idleSeconds: 1200, sender, inPerson } as const;
const guest = { ...host, step: "guest_identity" } as const;
const title = (place: HTMLElement) => place.querySelector("h1")?.textContent;

test("the device goes to the guest, with a session of their own", async () => {
  const { place, calls } = await openApp(
    "/s/t",
    { status: 201, body: { id: ID, secret: "host", state: host } },
    { status: 201, body: { id: OTHER, secret: "guest", state: guest } },
    { body: at("overview", { inPerson }) },
  );
  expect(title(place)).toBe(t("host.title", who));
  await press(place, t("host.done", who));
  expect(title(place)).toBe(t("guest.title", who));
  expect(window.location.pathname).toBe(`/signing/s/${OTHER}`);
  expect(sessionStorage.getItem(SESSION)).toBeNull();
  await press(place, t("guest.yes", who));
  expect(calls.slice(1).map(({ path, headers }) => [path, headers.get("authorization")])).toEqual([
    [`${SESSION}/handoff`, "Bearer host"],
    [`${SESSION.replace(ID, OTHER)}/confirm`, "Bearer guest"],
  ]);
  expect(title(place)).toBe(t("overview.title"));
});

test("the host can come back later", async () => {
  const { place } = await openApp("/s/t", opened(host), { body: { step: "later", idleSeconds: 1200 } });
  await press(place, t("host.not_now"));
  expect(place.textContent).toContain(t("later.host"));
});

test("someone else gives the device back", async () => {
  const { place, calls } = await openApp("/s/t", opened(guest), { body: { step: "returned", idleSeconds: 1200 } });
  await press(place, t("guest.no"));
  expect(calls[1].path).toBe(`${SESSION}/later`);
  expect(title(place)).toBe(t("returned.title"));
  expect(place.textContent).not.toContain("Gus");
});

test("a lost connection is said, and nothing is handed over", async () => {
  const { place } = await openApp("/s/t", opened(host), "offline");
  await press(place, t("host.done", who));
  expect(place.querySelector('[role="alert"]')?.textContent).toBe(t("error.offline"));
  expect(title(place)).toBe(t("host.title", who));
});

test("another handover was faster", async () => {
  const { place } = await openApp("/s/t", opened(host), refused(401, "session_over"));
  await press(place, t("host.done", who));
  expect(title(place)).toBe(t("over.title"));
});

test("at the end the guest is told whose device it is", async () => {
  const { place } = await openApp("/s/t", opened(at("done", { inPerson })));
  expect(place.textContent).toContain(t("returned.to", who));
});
