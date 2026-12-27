import { createApp, nextTick } from "vue";
import { afterEach, expect, it, vi } from "vitest";
import App from "./App.vue";

const root = document.createElement("div");
let app: ReturnType<typeof createApp>;
const reply = (data: unknown) => ({ ok: true, json: () => data });
const rows = reply({ rows: [{ id: "1", subject: "Private", owner: "Pat", status: "created" }] });

async function mount(account?: string) {
  vi.useFakeTimers();
  const identity = {
    account, name: "Pat", scope: "tab", csrf: "secret",
    rights: account ? ["list", "logout"] : ["logout"],
    expiresAt: new Date(Date.now() + 60000).toISOString(),
  };
  const fetch = vi.fn().mockResolvedValueOnce(reply(identity));
  if (account) fetch.mockResolvedValueOnce(rows);
  vi.stubGlobal("fetch", fetch);
  app = createApp(App);
  app.mount(root);
  await vi.advanceTimersByTimeAsync(0);
  return fetch;
}

afterEach(() => {
  app.unmount();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

it("session without memberships offers only logout", async () => {
  const fetch = await mount();
  expect(fetch).toHaveBeenCalledTimes(1);
  expect(root.querySelector("button")?.textContent).toBe("Sign out");
  fetch.mockResolvedValueOnce({ ok: true, status: 204 });
  root.querySelector("button")!.click();
  await vi.advanceTimersByTimeAsync(0);
  expect(fetch.mock.calls[1]).toEqual(["/console/api/logout", expect.objectContaining({
    method: "POST", body: "{}", headers: {
      "Content-Type": "application/json", "X-Console-Scope": "tab", "X-Console-CSRF": "secret",
    },
  })]);
  expect(root.querySelector("button")).toBeNull();
});

it.each(["visibilitychange", "pageshow"])("session rechecks on %s before displaying data", async event => {
  const fetch = await mount("42");
  expect(root.textContent).toContain("Private");
  let finish!: (value: unknown) => void;
  fetch.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  if (event === "pageshow") {
    window.dispatchEvent(Object.assign(new Event(event), { persisted: true }));
  } else document.dispatchEvent(new Event(event));
  await nextTick();
  expect(root.textContent).not.toContain("Private");
  expect(root.textContent).not.toContain("Pat");
  expect(fetch.mock.calls[2][0]).toBe("/console/api/session");
  finish({ ok: false, status: 401 });
  await vi.advanceTimersByTimeAsync(0);
  expect(root.textContent).toContain("Sign in");
  expect(fetch).toHaveBeenCalledTimes(3);
});

it("session clears at expiry", async () => {
  await mount("42");
  expect(root.textContent).toContain("Private");
  await vi.advanceTimersByTimeAsync(60000);
  expect(root.textContent).not.toContain("Private");
  expect(root.textContent).toContain("Sign in");
});

it("session clears a loaded list on logout and ignores a late list response", async () => {
  const fetch = await mount("42");
  expect(root.textContent).toContain("Private");
  let finish!: (value: unknown) => void;
  fetch.mockResolvedValueOnce(reply({
    account: "42", name: "Pat", scope: "tab", csrf: "secret", rights: ["list", "logout"],
    expiresAt: new Date(Date.now() + 60000).toISOString(),
  })).mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  document.dispatchEvent(new Event("visibilitychange"));
  await vi.advanceTimersByTimeAsync(0);
  expect(fetch.mock.calls[3][0]).toBe("/console/api/envelopes");
  fetch.mockResolvedValueOnce({ ok: true, status: 204 });
  root.querySelector("button")!.click();
  finish(rows);
  await vi.advanceTimersByTimeAsync(0);
  expect(fetch.mock.calls[4][1].headers["X-Console-Account"]).toBe("42");
  expect(root.textContent).not.toContain("Private");
  expect(root.textContent).not.toContain("Pat");
  expect(root.textContent).toContain("Signed out.");
});
