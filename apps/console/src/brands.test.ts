import { createApp, nextTick } from "vue";
import { expect, it, vi } from "vitest";
import Brands from "./Brands.vue";
import { accept, clearSession, type Session } from "./api";
import { dirty, keep } from "./queue";

it("previews readable colours and refuses a stale save without losing edits", async () => {
  const row = { id: "a", name: "Ocean", revision: "first", colors: {}, logos: [], signing: true, sending: false };
  const fetch = vi.fn().mockResolvedValueOnce(Response.json([row]))
    .mockResolvedValueOnce(Response.json({}, { status: 412 }));
  vi.stubGlobal("fetch", fetch);
  accept({ account: "42", scope: "one", rights: ["brands"], csrf: "token" } as Session);
  const root = document.body.appendChild(document.createElement("div"));
  let app = createApp(Brands);
  app.mount(root);
  try {
    await vi.waitFor(() => expect(root.querySelector("li button")).toBeTruthy());
    root.querySelector<HTMLButtonElement>("li button")!.click();
    await vi.waitFor(() => expect(document.activeElement?.id).toBe("brand-name"));
    const input = root.querySelector<HTMLInputElement>("#headerText")!;
    input.value = "#1a4f8b";
    input.dispatchEvent(new Event("input"));
    await nextTick();
    expect(root.textContent).toContain("Header contrast is below 4.5. Text will appear in white.");
    expect(root.querySelectorAll("input[type=color]")).toHaveLength(4);
    root.querySelector("form")!.dispatchEvent(new Event("submit"));
    await vi.waitFor(() => expect(root.textContent).toContain("changed or was deleted"));
    const [url, init] = fetch.mock.calls[1];
    expect(url).toBe("/console/api/brands/a");
    expect(init.headers.get("If-Match")).toBe('"first"');
    expect(init.headers.get("X-Console-CSRF")).toBe("token");
    expect(JSON.parse(init.body)).toEqual({ brandName: "Ocean", isSigningDefault: true, isSendingDefault: false,
      colors: [{ name: "headerText", value: "#1a4f8b" }] });
    expect(input.value).toBe("#1a4f8b");
    // A hidden tab takes the page away and brings it back.
    app.unmount();
    expect(dirty()).toBe(true);
    fetch.mockResolvedValueOnce(Response.json([row]));
    app = createApp(Brands);
    app.mount(root);
    await vi.waitFor(() => expect(fetch).toHaveBeenCalledTimes(3));
    expect(root.querySelector<HTMLInputElement>("#headerText")!.value).toBe("#1a4f8b");
  } finally {
    app.unmount();
    root.remove();
    clearSession();
    keep();
    vi.unstubAllGlobals();
  }
});
