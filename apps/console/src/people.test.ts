import { createApp, h, nextTick } from "vue";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { accept, clearSession, turns, type Person, type Session, type Snapshot } from "./api";
import People from "./People.vue";
import { dirty, keep, track, work } from "./queue";

const person = (id: string, name: string, order: number, more: Partial<Person> = {}): Person => ({ id, name, order, kind: "signer",
  email: name.toLowerCase() + "@example.test", embedded: false, eligible: true, incomplete: false, hasCode: false, locked: false, ...more });
const copy = { kind: "carbonCopy" as const, eligible: false };
const everybody = [person("3", "Sam", 2, { kind: "certifiedDelivery", eligible: false }), person("1", "Mina", 1, { hasCode: true }),
  person("2", "Jo", 1, copy), person("4", "Ann", 3)];
const field = (id: string, parent: string, source = "ordinary") => ({ id, parent, source, protected: source !== "ordinary" });
const snap = (revision: string, more: object = {}) => ({ id: "a", version: revision, revision, subject: "", message: "", owner: "Pat",
  status: "created", rights: ["save", "people", "delete", "owner"], locks: [], turns: [], files: [], completion: "none", notice: { defaults: true, remind: false, delay: 0, repeat: 0, expire: false, days: 0, warn: 0 },
  defaults: { defaults: true, remind: false, delay: 0, repeat: 0, expire: false, days: 0, warn: 0 }, workflow: { phase: "draft", waits: [], visits: [], pauses: [], branches: [], due: [] }, documents: [], dependencies: [], missing: [], fields: [], fieldTypes: [],
  people: everybody, held: [field("x", "1"), field("y", "1"), field("z", "4", "anchor")], ...more }) as unknown as Snapshot;

let fetch: ReturnType<typeof vi.fn>;
let root: HTMLElement;
let app: ReturnType<typeof createApp>;
const button = (name: string) => [...root.querySelectorAll("button")].find(b => b.textContent === name);
const click = async (name: string) => { button(name)!.click(); await nextTick(); };
const type = async (name: string, value: string) => {
  const input = root.querySelector<HTMLInputElement>(`[name=${name}]`)!;
  input.value = value;
  input.dispatchEvent(new Event(input.tagName === "SELECT" ? "change" : "input"));
  await nextTick();
};
const saved = (count: number) => vi.waitFor(() => {
  expect(fetch).toHaveBeenCalledTimes(count);
  expect(work("a")!.state).toBe("saved");
});
const sent = () => fetch.mock.calls.map(([, o]) => JSON.parse(o.body).edits);
const mount = () => {
  // A form outside the document is never submitted.
  root?.remove();
  root = document.body.appendChild(document.createElement("div"));
  app = createApp({ render: () => h(People, { work: work("a")! }) });
  app.mount(root);
};

beforeEach(() => {
  fetch = vi.fn().mockResolvedValue({ ok: true, status: 200, json: async () =>
    ({ ref: { kind: "envelope", id: "a", revision: "2" }, snapshot: snap("2") }) });
  vi.stubGlobal("fetch", fetch);
  accept({ account: "42", scope: "one", csrf: "token", rights: ["list"] } as unknown as Session);
  keep("one", 60000);
  track(snap("1"));
  mount();
});
afterEach(() => {
  app.unmount();
  keep();
  clearSession();
  vi.unstubAllGlobals();
});

it("people groups those who act together", () => {
  expect(turns(everybody.slice(0, 3)).map(g => g.map(p => p.name))).toEqual([["Mina", "Jo"], ["Sam"]]);
  expect([...root.querySelectorAll("h4")].map(h => h.textContent)).toEqual(["Turn 1", "Turn 2", "Turn 3"]);
});

it("people sends a code only when one was typed or removed", async () => {
  const mina = { op: "person", kind: "signer", name: "Mina", email: "mina@example.test", order: 2, id: "1" };
  let count = 0;
  for (const [code, clear] of [["", false], ["new", false], ["", true]] as const) {
    await click("Change Mina");
    expect(root.querySelector<HTMLInputElement>("[name=code]")!.value).toBe("");
    await type("order", "2");
    await type("code", code);
    if (clear) root.querySelector<HTMLInputElement>("[name=clear]")!.click();
    await nextTick();
    await click("Apply");
    await saved(++count);
  }
  expect(sent()).toEqual([[mina], [{ ...mina, accessCode: "new" }], [{ ...mina, accessCode: "" }]]);
});

it("people keeps a form that isn't finished", async () => {
  await click("Add a person");
  await type("name", "Lee");
  await type("order", "0");
  await click("Apply");
  expect(root.querySelector("[role=alert]")!.textContent).toContain("turn of 1 or more");
  expect(fetch).not.toHaveBeenCalled();
  expect(dirty()).toBe(true);
  // A hidden tab builds the page again.
  app.unmount();
  track(snap("7"));
  mount();
  expect(root.querySelector<HTMLInputElement>("[name=name]")!.value).toBe("Lee");
  await type("email", "lee@example.test");
  await type("order", "5");
  await click("Apply");
  await vi.waitFor(() => expect(dirty()).toBe(false));
  expect(sent()).toEqual([[{ op: "person", kind: "signer", name: "Lee", email: "lee@example.test", order: 5 }]]);
});

it("people asks what happens to the fields of somebody who goes", async () => {
  await click("Remove Mina");
  expect(root.textContent).toContain("2 fields belong to this person:");
  expect(button("Remove the person")!.disabled).toBe(true);
  expect([...root.querySelectorAll("option")].map(o => o.textContent)).toEqual(["Choose", "Give them to Ann", "Delete them"]);
  await type("fate", "4");
  await click("Remove the person");
  await saved(1);
  await click("Remove Mina");
  await type("fate", "delete");
  await click("Remove the person");
  await saved(2);
  expect(sent()).toEqual([
    [{ op: "removePerson", id: "1", deleteIds: [], assign: [{ fieldId: "x", ownerId: "4" }, { fieldId: "y", ownerId: "4" }] }],
    [{ op: "removePerson", id: "1", deleteIds: ["x", "y"], assign: [] }],
  ]);
  await click("Remove Ann");
  expect(root.textContent).toContain("can't be removed here");
  expect(button("Remove the person")).toBeUndefined();
});

it("people leaves those alone whom a rule names", async () => {
  track(snap("3", { people: [person("1", "Mina", 1, { locked: true })] }));
  await nextTick();
  expect(root.textContent).toContain("Set by the rules");
  expect(button("Change Mina")).toBeUndefined();
  expect(button("Remove Mina")).toBeUndefined();
});

it("asks again when the open person changed", async () => {
  await click("Change Mina");
  await type("name", "Mine");
  track(snap("2", { people: [person("1", "Other", 4)] }));
  await nextTick();
  await click("Apply");
  expect(sent()).toEqual([]);
  expect(root.querySelector("[role=alert]")?.textContent).toContain("other@example.test · Turn 4");
  await click("Apply");
  await saved(1);
});

it("stops a form for a removed person and hides Add under a rule", async () => {
  await click("Change Mina");
  track(snap("2", { people: [], workflow: { ruled: true } }));
  await nextTick();
  await click("Apply");
  expect(root.textContent).toContain("no longer on the draft");
  expect(sent()).toEqual([]);
  await click("Cancel");
  expect(button("Add a person")).toBeUndefined();
  expect(root.textContent).toContain("Set by the rules");
});

it("keeps a refused code next to the account format error", async () => {
  fetch.mockResolvedValueOnce(Response.json({ errorCode: "INVALID_REQUEST_PARAMETER",
    message: "A request parameter is missing or not valid: accessCode" }, { status: 400 }));
  await click("Change Mina");
  await type("code", "bad");
  await click("Apply");
  await vi.waitFor(() => expect(root.textContent).toContain("account’s access code requirements"));
  expect(root.querySelector<HTMLInputElement>("[name=code]")!.value).toBe("bad");
});

it("keeps no code of a save on an envelope that is gone", async () => {
  fetch.mockResolvedValueOnce(Response.json({ errorCode: "ENVELOPE_DOES_NOT_EXIST" }, { status: 400 }));
  await click("Change Mina");
  await type("code", "secret-code");
  await click("Apply");
  await vi.waitFor(() => expect(work("a")?.halted).toBe("gone"));
  expect(work("a")!.pending).toHaveLength(1);
  expect(JSON.stringify(work("a"))).not.toContain("secret-code");
});
