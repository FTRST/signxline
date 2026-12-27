import { createApp } from "vue";
import { expect, it, vi } from "vitest";
import App from "./App.vue";

it.each([false, true])("switching replaces the list with dirty=%s", async dirty => {
  vi.useFakeTimers();
  const identity = (account: string) => ({
    account, scope: "scope"+account, csrf: "csrf"+account, rights: ["list","switch"],
    accounts: ["42","43"].map(id => ({ id, name: id })),
    expiresAt: new Date(Date.now()+60000).toISOString(),
  });
  const list = (subject: string) => ({ total: 1, rows: [{ id: "1", subject, nextPeople: [], changedAt: "2027-01-15T08:00:00Z", owner: "Pat", status: "created" }] });
  const fetch = vi.fn();
  for (const value of [identity("42"), list("Old"), identity("43"), list("New")])
    fetch.mockResolvedValueOnce({ ok: true, json: () => value });
  vi.stubGlobal("fetch", fetch);
  const root = document.createElement("div");
  const app = createApp(App, { dirty });
  vi.stubGlobal("confirm", vi.fn().mockReturnValueOnce(false).mockReturnValueOnce(true));
  try {
    app.mount(root);
    await vi.advanceTimersByTimeAsync(0);
    const choose = () => {
      const select = root.querySelector("select")!;
      select.value = "43";
      select.dispatchEvent(new Event("change"));
    };
    if (dirty) {
      choose();
      expect(fetch).toHaveBeenCalledTimes(2);
      expect(root.querySelector("select")!.value).toBe("42");
      expect(root.textContent).toContain("Old");
    }
    choose();
    await vi.advanceTimersByTimeAsync(0);
    if (!dirty) expect(window.confirm).not.toHaveBeenCalled();
    expect(fetch.mock.calls[1][1].signal.aborted).toBe(true);
    expect(fetch.mock.calls[2][0]).toBe("/console/api/account");
    expect(fetch.mock.calls[2][1].referrerPolicy).toBe("same-origin");
    expect(fetch.mock.calls[2][1].body).toBe('{"accountId":"43"}');
    expect(fetch.mock.calls[3][1].headers["X-Console-Account"]).toBe("43");
    expect(root.textContent).not.toContain("Old");
    expect(root.textContent).toContain("New");
  } finally {
    app.unmount();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});
