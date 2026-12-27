import { createApp } from "vue";
import { expect, it, vi } from "vitest";
import App from "./App.vue";
import type { Snapshot } from "./api";
import { enqueue, track } from "./queue";

it.each(["dirty", "late", "hidden", "mismatch", "remote", "remote logout", "logout"])("switching %s", async mode => {
  const hiding = mode === "hidden" || mode === "mismatch";
  const dirty = mode === "dirty";
  const channel = { postMessage: vi.fn(), close: vi.fn(), onmessage: () => {} };
  vi.stubGlobal("BroadcastChannel", class { constructor() { return channel; } });
  let release!: () => void;
  const wait = new Promise<void>(resolve => { release = resolve; });
  vi.useFakeTimers();
  const identity = (account: string) => ({
    account, scope: "scope"+account, csrf: "csrf"+account, rights: ["list","switch","logout"],
    accounts: ["42","43"].map(id => ({ id, name: id })),
    expiresAt: new Date(Date.now()+60000).toISOString(),
  });
  const list = (subject: string) => ({ total: 1, rows: [{ id: "1", subject, nextPeople: [], changedAt: "2027-01-15T08:00:00Z", owner: "Pat", status: "created" }] });
  const fetch = vi.fn();
  const values = [identity("42"), list("Old"), identity("43")];
  if (hiding) values.push({ ...identity("43"), scope: mode === "hidden" ? "scope43" : "other" });
  values.push(list("New"));
  values.forEach((value, i) => fetch.mockResolvedValueOnce({ ok: mode !== "remote logout" || i !== 2, status: 401, json: async () => {
    if ((i === 1 && mode === "late") || (i === 2 && hiding)) await wait;
    return value;
  }}));
  vi.stubGlobal("fetch", fetch);
  const root = document.createElement("div");
  const app = createApp(App);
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
      track({ id: "9", subject: "", message: "", rights: ["save"] } as unknown as Snapshot);
      enqueue("9", [{ op: "setSubject", value: "Typed" }]);
      await vi.advanceTimersByTimeAsync(0);
      choose();
      expect(fetch).toHaveBeenCalledTimes(2);
      expect(root.querySelector("select")!.value).toBe("42");
      expect(root.textContent).toContain("Old");
    }
    if (mode === "logout") {
      root.querySelector<HTMLButtonElement>("header button")!.click();
      await vi.advanceTimersByTimeAsync(0);
      expect(channel.postMessage).toHaveBeenCalledWith(null);
      return;
    }
    if (mode.startsWith("remote")) channel.onmessage();
    else choose();
    if (hiding) {
      const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
      document.dispatchEvent(new Event("visibilitychange"));
      release();
      await vi.advanceTimersByTimeAsync(0);
      expect(root.textContent).not.toContain("New");
      hidden.mockRestore();
      document.dispatchEvent(new Event("visibilitychange"));
    }
    await vi.advanceTimersByTimeAsync(0);
    if (mode === "late") expect(root.textContent).toContain("New");
    release();
    await vi.advanceTimersByTimeAsync(0);
    if (!dirty) expect(window.confirm).not.toHaveBeenCalled();
    expect(fetch.mock.calls[1][1].signal.aborted).toBe(true);
    expect(root.textContent).not.toContain("Old");
    if (mode === "mismatch" || mode === "remote logout") {
      expect(root.textContent).toContain("Sign in");
      expect(root.textContent).not.toContain("New");
      return;
    }
    expect(root.textContent).toContain("New");
    if (mode === "remote") return;
    expect(channel.postMessage).toHaveBeenCalledWith(null);
    expect(fetch.mock.calls.filter(([, opts]) => opts.method === "POST")).toHaveLength(1);
    expect(fetch.mock.calls[2][0]).toBe("/console/api/account");
    expect(fetch.mock.calls[2][1].referrerPolicy).toBe("same-origin");
    expect(fetch.mock.calls[2][1].body).toBe('{"accountId":"43"}');
    expect(fetch.mock.calls.at(-1)![1].headers["X-Console-Account"]).toBe("43");
    expect(root.textContent).not.toContain("Old");
    expect(root.textContent).toContain("New");
  } finally {
    app.unmount();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
    vi.useRealTimers();
  }
});

it("offers an explicit switch when only one other account remains", async () => {
  vi.useFakeTimers();
  const root = document.createElement("div");
  const app = createApp(App);
  const identity = { scope: "old", csrf: "token", rights: ["switch", "logout"],
    accounts: [{id: "43", name: "Other"}], expiresAt: new Date(Date.now()+60000).toISOString() };
  const fetch = vi.fn()
    .mockResolvedValueOnce({ ok: true, json: () => identity })
    .mockResolvedValueOnce({ ok: true, json: () => ({ ...identity, scope: "new", account: "43", rights: ["list"] }) })
    .mockResolvedValueOnce({ ok: true, json: () => ({ rows: [], total: 0 }) });
  vi.stubGlobal("fetch", fetch);
  try {
    app.mount(root);
    await vi.advanceTimersByTimeAsync(0);
    const select = root.querySelector("select")!;
    expect(select.value).toBe("");
    expect(fetch).toHaveBeenCalledTimes(1);
    select.value = "43";
    select.dispatchEvent(new Event("change"));
    await vi.advanceTimersByTimeAsync(0);
    expect(fetch.mock.calls[1][1].headers).not.toHaveProperty("X-Console-Account");
    expect(fetch.mock.calls[2][1].headers["X-Console-Scope"]).toBe("new");
  } finally {
    app.unmount();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});
