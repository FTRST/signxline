import { createApp, nextTick } from "vue";
import { afterEach, expect, it, vi } from "vitest";
import Keys from "./Keys.vue";
import { accept, clearSession, type Session } from "./api";
import { dirty, resetSettings, settings } from "./queue";

const key = { id: "k1", name: "Shop", redirectUris: ["https://a.test/cb"], scopes: ["signature"], created: "2027-01-01T10:00:00Z",
  disabled: false, operator: false, secrets: [{ id: "s1", created: "2027-01-01T10:00:00Z" }], rsa: [] };
const list = (...keys: object[]) => Response.json({ keys });
let app: ReturnType<typeof createApp> | undefined;
let root: HTMLElement;
const lost = vi.fn();
function mount() {
  root = document.body.appendChild(document.createElement("div"));
  app = createApp(Keys, { onLost: lost });
  app.mount(root);
}
function unmount() { app?.unmount(); app = undefined; document.body.replaceChildren(); }
async function page(...answers: Response[]) {
  const fetch = vi.fn();
  for (const answer of answers) fetch.mockResolvedValueOnce(answer);
  vi.stubGlobal("fetch", fetch);
  accept({ account: "42", scope: "one", rights: ["keys"], csrf: "token" } as Session);
  mount();
  await idle();
  return fetch;
}
async function idle() {
  await nextTick();
  await vi.waitFor(() => expect(root.textContent).not.toContain("Working"));
}
const button = (name: string) => [...root.querySelectorAll("button")]
  .find(b => (b.getAttribute("aria-label") ?? b.textContent!.trim()) === name)!;
async function press(name: string) { button(name).click(); await nextTick(); await idle(); await nextTick(); }
function type(selector: string, value: string) {
  const input = root.querySelector<HTMLInputElement>(selector)!;
  input.value = value;
  input.dispatchEvent(new Event("input"));
}
afterEach(() => { unmount(); resetSettings(); clearSession(); vi.unstubAllGlobals(); lost.mockReset(); });

it("only shows the operator's keys", async () => {
  await page(list({ ...key, id: "k0", name: "Theirs", operator: true }, key));
  expect(root.textContent).toContain("by the server operator");
  expect(button("Delete Theirs")).toBeUndefined();
  expect(button("Remove client secret 1 of Theirs")).toBeUndefined();
  expect(button("Delete Shop")).toBeDefined();
});

it("makes a key", async () => {
  const fetch = await page(list(), Response.json({ id: "k1" }), list(key));
  await press("New key");
  expect(dirty()).toBe(false);
  type("input", "Shop");
  type("textarea", " https://a.test/cb \n\nhttps://b.test/cb");
  await nextTick();
  expect(dirty()).toBe(true);
  root.querySelector("form")!.dispatchEvent(new Event("submit", { cancelable: true }));
  await nextTick();
  await idle();
  const [url, init] = fetch.mock.calls[1];
  expect([url, init.method]).toEqual(["/console/api/keys", "POST"]);
  expect(JSON.parse(init.body)).toEqual({ name: "Shop", redirectUris: ["https://a.test/cb", "https://b.test/cb"], scopes: ["signature"] });
  expect(root.textContent).toContain("Key made.");
  expect(dirty()).toBe(false);
});

it("keeps the form and explains a refusal", async () => {
  const no = (reason: string, detail = "") => Response.json({ errorCode: "INVALID_REQUEST_PARAMETER", reason, detail }, { status: 400 });
  await page(list(), no("uri", "use https"), no("limit"));
  await press("New key");
  type("input", "Shop");
  for (const text of ["This can’t be used: use https.", "already has 50 keys"]) {
    root.querySelector("form")!.dispatchEvent(new Event("submit", { cancelable: true }));
    await nextTick();
    await idle();
    await vi.waitFor(() => expect(document.activeElement?.id).toBe("key-error"));
    expect(root.querySelector("[role=alert]")!.textContent).toContain(text);
    expect(root.querySelector("input")!.value).toBe("Shop");
  }
});

it("shows a secret until it is stored, also after the tab was hidden", async () => {
  const fetch = await page(list(key), Response.json({ id: "s2", secret: "hush" }), list(key), list(key));
  await press("Add client secret to Shop");
  expect(fetch.mock.calls[1][0]).toBe("/console/api/keys/k1/secrets");
  expect(root.querySelector("#secret")!.textContent).toBe("hush");
  expect(dirty()).toBe(true);
  unmount();
  mount();
  await idle();
  expect(root.querySelector("#secret")!.textContent).toBe("hush");
  expect(dirty()).toBe(true);
  await press("I have stored it");
  expect(root.textContent).not.toContain("hush");
  expect(dirty()).toBe(false);
});

it("asks before it deletes", async () => {
  const fetch = await page(list(key), Response.json({ id: "k1" }), list());
  const ask = vi.fn().mockReturnValueOnce(false).mockReturnValueOnce(true);
  vi.stubGlobal("confirm", ask);
  await press("Delete Shop");
  expect(fetch).toHaveBeenCalledTimes(1);
  await press("Delete Shop");
  expect([fetch.mock.calls[1][0], fetch.mock.calls[1][1].method]).toEqual(["/console/api/keys/k1", "DELETE"]);
  expect(root.textContent).toContain("There are no keys yet.");
});

it("leaves when the person is no administrator any more", async () => {
  await page(Response.json({ errorCode: "USER_LACKS_PERMISSIONS" }, { status: 403 }));
  expect(lost).toHaveBeenCalled();
});

it("says when nobody knows whether a change was made", async () => {
  await page(list(key), new Response(null, { status: 502 }), list(key));
  await press("Add client secret to Shop");
  expect(root.querySelector("[role=alert]")!.textContent).toContain("Load the list again");
  unmount();
  mount();
  await idle();
  expect(root.querySelector("[role=alert]")!.textContent).toContain("may already have been made");
});

it("offers to look first when a new key may already be there", async () => {
  await page(list(), new Response(null, { status: 502 }), list(key), list(key));
  await press("New key");
  type("input", "Shop");
  root.querySelector("form")!.dispatchEvent(new Event("submit", { cancelable: true }));
  await idle();
  unmount();
  mount();
  await idle();
  expect(root.querySelector("input")!.value).toBe("Shop");
  expect(root.querySelector("[role=alert]")!.textContent).toContain("may already have been made");
  vi.stubGlobal("confirm", () => true);
  await press("Load again");
  expect(root.querySelector("form")).toBeNull();
  expect(button("Delete Shop")).toBeDefined();
});

it("doesn't put a late secret into another page", async () => {
  let answer = (_: Response) => {};
  const fetch = await page(list(key));
  fetch.mockReturnValueOnce(new Promise(r => { answer = r; }));
  button("Add client secret to Shop").click();
  await nextTick();
  unmount();
  resetSettings("Groups");
  answer(Response.json({ id: "s2", secret: "hush" }));
  await new Promise(r => setTimeout(r));
  expect(settings.value).toEqual({ part: "Groups" });
});

it("tells keys with the same name apart", async () => {
  await page(list({ ...key, id: "11111111-a" }, { ...key, id: "22222222-b" }));
  expect(button("Delete Shop 11111111")).toBeDefined();
  expect(button("Remove client secret 1 of Shop 22222222")).toBeDefined();
});
