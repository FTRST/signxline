import { createApp } from "vue";
import { afterEach, expect, it, vi } from "vitest";
import Desktop from "./Desktop.vue";
import { accept, clearSession, type Session } from "./api";

const callbacks = ["http://127.0.0.1:1/callback", "http://127.0.0.1:2/callback"];
let app: ReturnType<typeof createApp> | undefined;

async function page(...answers: Response[]) {
  const fetch = vi.fn();
  for (const answer of answers) fetch.mockResolvedValueOnce(answer);
  vi.stubGlobal("fetch", fetch);
  accept({ account: "42", scope: "one", rights: ["desktop", "keys"], csrf: "token" } as Session);
  const root = document.body.appendChild(document.createElement("div"));
  app = createApp(Desktop);
  app.mount(root);
  await vi.waitFor(() => expect(root.textContent).not.toContain("Loading"));
  return { root, fetch };
}
const answer = (keys: object[], admin = false) => Response.json({ keys, admin, callbacks, scope: "signature" });
const codes = (root: HTMLElement) => [...root.querySelectorAll("code")].map(c => c.textContent);

afterEach(() => {
  app?.unmount();
  document.body.replaceChildren();
  clearSession();
  vi.unstubAllGlobals();
});

it("shows the address of this server and the key", async () => {
  const { root, fetch } = await page(answer([{ id: "key-1", name: "Desktop app" }]));
  expect(fetch.mock.calls[0][0]).toBe("/console/api/desktop");
  expect(codes(root)).toEqual([location.origin, "key-1"]);
  expect(root.textContent).not.toContain("Any of these");
});

it("names the keys when there are several", async () => {
  const { root } = await page(answer([{ id: "a", name: "Old" }, { id: "b", name: "New" }]));
  expect(codes(root)).toEqual([location.origin, "a", "b"]);
  expect([...root.querySelectorAll("bdi")].map(b => b.textContent)).toEqual(["Old", "New"]);
  expect(root.textContent).toContain("Any of these keys works.");
});

it("lets an administrator make the key, and tells others whom to ask", async () => {
  const { root, fetch } = await page(answer([], true), Response.json({ id: "key-1" }), answer([{ id: "key-1", name: "x" }], true));
  root.querySelector("button")!.click();
  await vi.waitFor(() => expect(codes(root)).toEqual([location.origin, "key-1"]));
  const [url, init] = fetch.mock.calls[1];
  expect([url, init.method]).toEqual(["/console/api/keys", "POST"]);
  expect(JSON.parse(init.body)).toEqual({ name: "Desktop app", redirectUris: callbacks, scopes: ["signature"] });
  app!.unmount();
  const other = await page(answer([]));
  expect(codes(other.root)).toEqual([]);
  expect(other.root.textContent).toContain("Ask an administrator");
});

it("offers another try when the key could not be made", async () => {
  const { root } = await page(answer([], true), new Response(null, { status: 500 }), answer([], true));
  root.querySelector("button")!.click();
  await vi.waitFor(() => expect(root.querySelector("[role=alert]")).toBeTruthy());
  root.querySelector<HTMLButtonElement>("[role=alert] button")!.click();
  await vi.waitFor(() => expect(root.textContent).toContain("Make the key"));
});

it("can be tried again", async () => {
  const { root } = await page(new Response(null, { status: 500 }), answer([{ id: "key-1", name: "x" }]));
  root.querySelector<HTMLButtonElement>("[role=alert] button")!.click();
  await vi.waitFor(() => expect(codes(root)).toContain("key-1"));
  expect(document.activeElement?.tagName).toBe("H2");
});
