import { createApp } from "vue";
import { expect, it, vi } from "vitest";
import App from "./App.vue";

it("listing loads folders on demand, pages, filters and clears without stale rows", async () => {
  vi.useFakeTimers();
  const root = document.createElement("div");
  const app = createApp(App);
  const fetch = vi.fn();
  vi.stubGlobal("fetch", fetch);
  const reply = (data: unknown) => fetch.mockResolvedValueOnce({ ok: true, json: () => data });
  const flush = () => vi.advanceTimersByTimeAsync(0);
  const click = async (label: string) => {
    Array.from(root.querySelectorAll("button")).find(b => b.textContent === label)!.click();
    await flush();
  };
  const last = () => new URL(fetch.mock.calls.at(-1)![0], "https://example.test").searchParams;
  const page = { total: 51, rows: [{ id: "1", subject: "Lease", owner: "Pat", status: "sent",
    nextPeople: ["Mina\u202e"], changedAt: "2023-11-14T22:13:21Z" }] };
  try {
    reply({ account: "42", scope: "tab", rights: ["list"], expiresAt: new Date(Date.now()+60000).toISOString() });
    reply(page);
    document.body.append(root);
    app.mount(root);
    await flush();
    expect(fetch).toHaveBeenCalledTimes(2);
    expect(root.textContent).toContain("MinaU+202E");
    expect(root.querySelector("time")?.dateTime).toBe(page.rows[0].changedAt);
    reply({ total: 50, rows: [] });
    await click("Next");
    expect(last().get("offset")).toBe("50");
    expect(root.textContent).not.toContain("Lease");
    expect(root.textContent).toContain("No envelopes");
    fetch.mockResolvedValueOnce({ ok: false, status: 403, json: () => ({ errorCode: "OTHER" }) });
    await click("Refresh");
    expect(root.querySelector("[role=alert]")).toBeTruthy();
    reply({ total: 50, rows: [] });
    await click("Retry");
    reply(page);
    await click("Previous");
    expect(last().get("offset")).toBe("0");
    reply({ names: ["draft","inbox","sentitems","recyclebin"] });
    await click("Filters");
    expect(fetch.mock.calls.at(-1)![0]).toBe("/console/api/folders");
    const values = { folder: "sentitems", status: "sent", from: "2023-11-14", to: "2023-11-15" };
    for (const [name,value] of Object.entries(values)) {
      const control = root.querySelector<HTMLInputElement>(`[name="${name}"]`)!;
      control.value = value;
      control.dispatchEvent(new Event("input"));
      control.dispatchEvent(new Event("change"));
    }
    reply(page);
    await click("Apply");
    expect(Object.fromEntries(last())).toEqual({ ...values, offset: "0" });
    fetch.mockResolvedValueOnce({ ok: false, status: 500 });
    await click("Refresh");
    expect(root.querySelector("[role=alert]")).toBeTruthy();
    expect(root.textContent).not.toContain("Lease");
    reply(page);
    await click("Retry");
    expect(Object.fromEntries(last())).toEqual({ ...values, offset: "0" });
    reply(page);
    await click("Next");
    expect(last().get("status")).toBe("sent");
    reply(page);
    await click("Refresh");
    expect(last().get("offset")).toBe("50");
    reply(page);
    await click("Clear filters");
    expect(Object.fromEntries(last())).toEqual({ offset: "0" });
  } finally {
    app.unmount();
    root.remove();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});
