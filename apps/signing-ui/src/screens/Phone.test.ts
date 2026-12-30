import { expect, test, vi } from "vitest";
import { t } from "../strings.ts";
import { at, fill, held, openApp, opened, press, refused, settle, SESSION } from "../test/server.ts";

const choose = { numbers: ["••••00", "••••01"], calls: true, idleSeconds: 1200, step: "phone" as const };
const enter = { ...choose, step: "phone_code", index: 1, way: "text" } as const;

test("the access code comes first and a second press still leads to the hold", async () => {
  const slow = held();
  const { place, calls } = await openApp("/s/t", opened(at("access_code")), { body: choose }, { body: enter }, slow.answer);
  await fill(place.querySelector("input")!, "right");
  await press(place, t("continue"));
  expect(calls).toHaveLength(2);
  const group = place.querySelectorAll("label")[1];
  expect(group.textContent).toContain("••••01");
  group.querySelector("input")!.click();
  await press(place, t("phone.text"));
  expect(calls[2].path).toBe(SESSION + "/phone");
  expect(calls[2].body).toEqual({ index: 1, way: "text" });
  const field = place.querySelector("input")!;
  expect(field.inputMode).toBe("numeric");
  expect(field.autocomplete).toBe("one-time-code");
  await fill(field, "001234");
  await press(place, t("continue"));
  await press(place, t("continue"));
  expect(calls).toHaveLength(4);
  expect(calls[3].path).toBe(SESSION + "/phone-code");
  expect(calls[3].body).toEqual({ code: "001234" });
  await slow.give({ body: at("held") });
  expect(document.activeElement).toBe(place.querySelector("h1"));
  expect(place.querySelector("h1")?.textContent).toBe(t("held.title"));
  expect(place.querySelector('[role="alert"]')).toBeNull();
});

test("wrong codes stay at their field and only six digits go to the server", async () => {
  const { place, calls } = await openApp("/s/t", opened(enter), refused(403, "wrong_code"));
  const field = place.querySelector("input")!;
  for (const value of ["", "12A456", "1234567", "123456"]) {
    await fill(field, value);
    await press(place, t("continue"));
    expect(document.activeElement).toBe(field);
    expect(field.getAttribute("aria-describedby")).toContain("phone-wrong");
    expect(place.querySelector("#phone-wrong")?.textContent).toBe(t(value === "123456" ? "code.wrong" : "phone.invalid"));
  }
  expect(calls).toHaveLength(2);
});

test("the last choice survives a reload and can be changed", async () => {
  const { place, calls } = await openApp("/s/t", opened(enter), { body: enter },
    { body: { ...enter, way: "call" } }, { body: enter });
  await press(place, t("phone.again"));
  await press(place, t("phone.instead"));
  await press(place, t("phone.other"));
  expect(document.activeElement).toBe(place.querySelector("h1"));
  await press(place, t("phone.text"));
  expect(calls.slice(1).map(c => c.body)).toEqual([
    { index: 1, way: "text" }, { index: 1, way: "call" }, { index: 0, way: "text" },
  ]);
});

test("refusal leaves text choices when calls are unavailable", async () => {
  const { place } = await openApp("/s/t", opened({ ...choose, refused: true, calls: false }));
  expect(place.textContent).toContain(t("phone.refused"));
  expect(place.textContent).not.toContain(t("phone.call"));
  expect(place.querySelectorAll("fieldset label")).toHaveLength(2);
});

test("no provider names the sender", async () => {
  const { place } = await openApp("/s/t", opened({ ...choose, unavailable: true, senderName: "Sam" }));
  expect(place.textContent).toContain(t("phone.unavailable", { name: "Sam" }));
  expect(place.querySelector("main button")).toBeNull();
});

test("one live region gives the resend time then the lock time", async () => {
  const retryAt = new Date(Date.now() + 86400000).toISOString();
  const lockedUntil = "2099-01-01T01:15:00Z";
  const { place, calls } = await openApp("/s/t", opened({ ...enter, retryAt, retrySeconds: 30 }), { body: at("locked", { lockedUntil }) });
  const region = place.querySelector('main [role="status"]')!;
  expect(region.querySelector("time")?.dateTime).toBe(retryAt);
  await press(place, t("phone.again"));
  expect(calls).toHaveLength(1);
  await fill(place.querySelector("input")!, "123456");
  await press(place, t("continue"));
  expect(region.querySelector("time")?.dateTime).toBe(lockedUntil);
});

test("a code that expired returns to the choices with an explanation", async () => {
  const { place } = await openApp("/s/t", opened(enter), { body: choose });
  await fill(place.querySelector("input")!, "123456");
  await press(place, t("continue"));
  expect(place.querySelector('[role="alert"]')?.textContent).toBe(t("phone.expired"));
  expect(document.activeElement).toBe(place.querySelector("h1"));
});

test("another tab has already used the right code", async () => {
  const { place, calls } = await openApp("/s/t", opened(enter), refused(409, "wrong_step"), { body: at("overview") });
  await fill(place.querySelector("input")!, "123456");
  await press(place, t("continue"));
  expect(calls[2].method).toBe("GET");
  expect(place.querySelector("h1")?.textContent).toBe(t("overview.title"));
});

test.each([
  ["phone", -7200000], ["locked", -7200000],
  ["phone", 7200000], ["locked", 7200000],
] as const)("a %s wait ignores a device offset of %i", async (step, offset) => {
  vi.useFakeTimers();
  try {
    const end = new Date(Date.now() + 30000 - offset).toISOString();
    const page = step === "phone" ? { ...choose, retryAt: end, retrySeconds: 30 }
      : { ...choose, step, lockedUntil: end, lockSeconds: 30 };
    const { place } = await openApp("/s/t", opened(page));
    const region = place.querySelector('main [role="status"]')!;
    const button = place.querySelector("main button")!;
    expect(button.getAttribute("aria-disabled")).toBe("true");
    await vi.advanceTimersByTimeAsync(29999);
    expect(button.getAttribute("aria-disabled")).toBe("true");
    await vi.advanceTimersByTimeAsync(1);
    expect(button.getAttribute("aria-disabled")).toBe("false");
    expect(region.textContent).toContain(step === "phone" ? "You can ask for another code now." : "You can try again now.");
    expect(region.querySelector("time")).toBeNull();
  } finally {
    vi.useRealTimers();
  }
});

test("returning to the page checks the wait once and keeps the code", async () => {
  const { place, calls } = await openApp("/s/t", opened({ ...enter, retrySeconds: 30 }), refused(500, "fault"), { body: enter });
  const field = place.querySelector("input")!;
  field.focus();
  await fill(field, "123");
  const before = place.textContent;
  window.dispatchEvent(new Event("pageshow"));
  document.dispatchEvent(new Event("visibilitychange"));
  await settle();
  expect(calls).toHaveLength(2);
  expect(place.textContent).toBe(before);
  document.dispatchEvent(new Event("visibilitychange"));
  await settle();
  expect(calls).toHaveLength(3);
  expect(document.activeElement).toBe(field);
  expect(field.value).toBe("123");
  expect(place.textContent).toContain(t("phone.ready"));
});

test.each([[1, "1 second"], [30, "30 seconds"], [60, "1 minute"], [899, "15 minutes"]] as const)(
  "the resend message describes a wait of %i seconds", async (retrySeconds, duration) => {
    const { place } = await openApp("/s/t", opened({ ...enter, retrySeconds }));
    expect(place.textContent).toContain(`Wait ${duration}, then`);
  },
);
