import { expect, test, vi } from "vitest";

import { t } from "./strings.ts";
import { ID, at, fill, held, openApp, opened, press, refused, settle, type Answer } from "./test/server.ts";

const LINK = "/s/token";
const text = { language: "en", company: "Example Homes", text: "The terms.", hash: "h1" };
const heading = (place: HTMLElement) => place.querySelector("main h1");
const buttons = (place: ParentNode) =>
  [...place.querySelectorAll("button")].map((button) => button.textContent?.trim());

const leaving = [t("later"), t("decline"), t("help")];

// What the page shows at each step: its heading, and its buttons.
test.each([
  ["held", t("held.title"), [t("waiting.again")]],
  ["waiting", t("waiting.title"), [t("waiting.again")]],
  ["access_code", t("code.title"), [t("continue")]],
  ["locked", t("locked.title"), [t("retry")]],
  ["disclosure", t("disclosure.title"), [t("disclosure.accept"), ...leaving]],
  ["overview", t("overview.title"), [t("continue"), ...leaving]],
  ["fields", t("pages.title"), [t("pages.finish"), ...leaving]],
  ["read_only", t("pages.title"), [t("close")]],
  ["done", t("done.title"), []],
  ["declined", t("declined.title"), []],
  ["voided", t("voided.title"), []],
] as const)("step `%s` shows its screen", async (step, title, shown) => {
  const more: Answer[] = step === "disclosure" ? [{ body: text }] : [];
  if (step === "fields" || step === "read_only") {
    more.push({ body: { documents: [], fields: [], values: {}, adopted: {}, revision: "r" } });
  }
  const { place, calls } = await openApp(LINK, opened(at(step)), ...more);
  expect(place.querySelectorAll("h1")).toHaveLength(1);
  expect(heading(place)?.textContent).toBe(title);
  expect(buttons(place)).toEqual(shown);
  expect(calls).toHaveLength(1 + more.length);
});

test("before the code nothing of the envelope is asked for or missing", async () => {
  const { place } = await openApp(LINK, opened({ step: "access_code", idleSeconds: 1200 }));
  expect(heading(place)?.textContent).toBe(t("code.title"));
});

test("focus moves to the heading at a new step, and it is announced", async () => {
  const { place } = await openApp(LINK, opened(at("overview")), { body: at("fields") });
  const said = () => place.querySelector(".only-read")?.textContent;
  expect(document.activeElement).toBe(heading(place));
  expect(said()).toBe(t("overview.title"));
  expect(document.title).toContain(t("overview.title"));
  const region = place.querySelector(".only-read");

  await press(place, t("continue"));
  expect(document.activeElement).toBe(heading(place));
  expect(said()).toBe(t("pages.title"));
  // Only a region that was there before is read.
  expect(place.querySelector(".only-read")).toBe(region);
});

test("markup is text", async () => {
  const bad = '<img src=x onerror="alert(1)"><b>x</b>';
  const sender = { name: bad, email: bad, company: bad };
  const envelope = { subject: bad, message: bad, documents: [{ id: 1, name: bad }] };
  const { place } = await openApp(
    LINK,
    opened(at("disclosure", { sender, envelope })),
    { body: { ...text, company: bad, text: bad } },
    { body: at("overview", { sender, envelope }) },
  );
  expect(place.textContent).toContain(bad);
  await press(place, t("disclosure.accept"));
  expect(heading(place)?.textContent).toBe(t("overview.title"));
  expect(place.textContent?.split(bad)).toHaveLength(6);
  await press(place, t("help"));
  expect(place.querySelector("img, main b, dialog b")).toBeNull();
});

test("an open dialog ends with its step", async () => {
  const { place, run, getState } = await openApp(LINK, opened(at("overview")), refused(401, "session_over")).then(
    async (app) => ({ ...app, getState: (await import("./api.ts")).getState }),
  );
  await press(place, t("decline"));
  expect(place.querySelector("dialog")).not.toBeNull();
  await run(getState);
  await settle();
  expect(place.querySelector("dialog")).toBeNull();
  expect(heading(place)?.textContent).toBe(t("over.title"));
  expect(document.activeElement).toBe(heading(place));
});

test("a reason that was typed is there again", async () => {
  const { place } = await openApp(LINK, opened(at("overview")));
  await press(place, t("decline"));
  const field = place.querySelector("textarea")!;
  field.value = "Too expensive";
  field.dispatchEvent(new Event("input"));
  await press(place, t("back"));
  expect(place.querySelector("dialog")).toBeNull();
  await press(place, t("decline"));
  expect(place.querySelector("textarea")?.value).toBe("Too expensive");
});

test("finishing later that fails says so and stays", async () => {
  const { place } = await openApp(LINK, opened(at("overview")), "offline", { body: at("overview") });
  await press(place, t("later"));
  expect(place.querySelector('[role="alert"]')?.textContent).toBe(t("error.offline"));
  expect(heading(place)?.textContent).toBe(t("overview.title"));
  await press(place, t("later"));
  expect(heading(place)?.textContent).toBe(t("later.title"));
  expect(place.querySelector('[role="alert"]')).toBeNull();
});

test("while the page is sent away, it says so", async () => {
  const { place, replace } = await openApp(`/signing/s/${ID}`, refused(401, "session_over", { redirect: "https://app.example/" }));
  expect(heading(place)?.textContent).toBe(t("leaving.title"));
  expect(replace).toHaveBeenCalledOnce();
});

test("waiting for an answer is told, by regions that were there before", async () => {
  const slow = held();
  const { place } = await openApp(LINK, opened(at("overview")), slow.answer);
  const region = place.querySelector('header [role="status"]');
  expect(region?.textContent).toBe("");
  await press(place, t("continue"));
  expect(region?.textContent).toBe(t("wait"));
  expect(place.querySelector("header [role='status']")).toBe(region);
  expect(place.querySelector("main .main")?.getAttribute("aria-disabled")).toBe("true");
  await slow.give("offline");
  expect(region?.textContent).toBe("");
  expect(place.querySelector("main .main")?.getAttribute("aria-disabled")).toBe("false");
});

test("behind a dialog the page is silent, so the dialog tells it", async () => {
  const slow = held();
  const { place } = await openApp(LINK, opened(at("overview")), slow.answer);
  await press(place, t("decline"));
  const region = place.querySelector('dialog [role="status"]');
  expect(region?.textContent).toBe("");
  await fill(place.querySelector("textarea")!, "No");
  await press(place, t("decline.send"));
  expect(region?.textContent).toBe(t("wait"));
});

test("an error of Finish later doesn't stay at the next step", async () => {
  const { place } = await openApp(LINK, opened(at("overview")), "offline", { body: at("fields") });
  await press(place, t("later"));
  expect(place.querySelector(".others .error")).not.toBeNull();
  await press(place, t("continue"));
  expect(place.querySelector(".others .error")).toBeNull();
});

test.each([true, false])("a timeout link only after expiry (%s)", async (expired) => {
  const pair = { background: "#123", text: "#fff" };
  const brand = { name: "<b>Farm</b>", logo: false, header: pair, button: pair };
  const timeoutPage = "https://farm.example/time";
  const { place, run, replace } = await openApp(LINK, opened({ ...at("overview"), brand, timeoutPage }), refused(401, "session_over"));
  expect(place.querySelector(".top")?.textContent).toContain(brand.name);
  expect(place.querySelector(".top b")).toBeNull();
  expect(document.documentElement.style.getPropertyValue("--header-bg")).toBe("#123");
  expect(place.querySelector('a[href="https://farm.example/time"]')).toBeNull();
  if (expired) vi.spyOn(Date, "now").mockReturnValue(Date.now() + 1201000);
  try {
    await run((await import("./api.ts")).getState);
    expect(!!place.querySelector('a[href="https://farm.example/time"]')).toBe(expired);
  } finally {
    vi.restoreAllMocks();
  }
  expect(replace).not.toHaveBeenCalled();
});

test("the close link appears on the last screen", async () => {
  const pair = { background: "#123", text: "#fff" };
  const closeButton = { text: "<Return>", address: "https://farm.example/" };
  const brand = { name: "Farm", logo: false, header: pair, button: pair, links: { closeButton } };
  const { place, run } = await openApp(LINK, opened(at("overview", { brand })));
  const link = () => place.querySelector('a[href="https://farm.example/"]');
  expect(link()).toBeNull();
  await run(async () => at("done", { brand }));
  expect(link()?.textContent).toBe("<Return>");
});

test("a waiting member can retry without entering the code again", async () => {
  const { place, calls } = await openApp(LINK, opened(at("held")), { body: at("held") }, { body: at("overview") });
  await press(place, t("waiting.again"));
  expect(place.querySelector('[role="alert"]')?.textContent).toBe(t("held.still"));
  await press(place, t("waiting.again"));
  expect(heading(place)?.textContent).toBe(t("overview.title"));
  expect(calls).toHaveLength(3);
});
