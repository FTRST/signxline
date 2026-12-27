import { createApp, nextTick } from "vue";
import { expect, it, vi } from "vitest";
import App from "./App.vue";

it("first_list discovers the account before requesting its envelopes", async () => {
  vi.useFakeTimers();
  const account = {
    account: "42", scope: "tab", name: "Pat", csrf: "secret", rights: ["list", "logout"],
    expiresAt: new Date(Date.now() + 3600000).toISOString(),
  };
  const row = { id: "1", subject: "<Lease>\u202e", status: "created", nextPeople: [], changedAt: "2027-01-15T08:00:00Z", owner: "Pat" };
  const fetch = vi.fn()
    .mockResolvedValueOnce({ ok: true, json: () => account })
    .mockResolvedValueOnce({ ok: true, json: () => ({ total: 1, rows: [row] }) });
  vi.stubGlobal("fetch", fetch);
  const root = document.createElement("div");
  const app = createApp(App);
  try {
    app.mount(root);
    // Drain the mocked fetch promises before Vue updates the DOM.
    await vi.advanceTimersByTimeAsync(0);
    await nextTick();
    expect(fetch.mock.calls.map(([url]) => url)).toEqual([
      "/console/api/session", "/console/api/envelopes?offset=0",
    ]);
    expect(fetch.mock.calls[1]![1].headers).toEqual({
      "X-Console-Account": "42", "X-Console-Scope": "tab",
    });
    expect(root.querySelector("header")?.textContent).toContain("42");
    expect(root.querySelector("h2")?.textContent).toBe("<Lease>U+202E");
  } finally {
    app.unmount();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});
