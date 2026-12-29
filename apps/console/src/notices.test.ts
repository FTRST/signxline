import { createApp, h, nextTick } from "vue";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { accept, clearSession, type Session, type Snapshot } from "./api";
import { localInstant } from "./display";
import Draft from "./Draft.vue";
import { dirty, keep, track, work } from "./queue";
import Workflow from "./Workflow.vue";

const none = { defaults: true, remind: false, delay: 0, repeat: 0, expire: false, days: 120, warn: 0 };
const rules = { phase: "draft", waits: [], visits: [], pauses: [], branches: [], due: [] };
const snap = (revision: string, more: object = {}) => ({ id: "a", version: revision, revision, subject: "", message: "", owner: "Pat",
  status: "created", rights: ["save", "notices"], locks: [], turns: [], files: [], completion: "none", documents: [], dependencies: [], missing: [], fields: [], fieldTypes: [],
  people: [], held: [], notice: none, defaults: none, workflow: rules, ...more }) as unknown as Snapshot;

let fetch: ReturnType<typeof vi.fn>;
let root: HTMLElement;
let app: ReturnType<typeof createApp> | undefined;
const mount = (render: () => ReturnType<typeof h>) => {
  root = document.body.appendChild(document.createElement("div"));
  app = createApp({ render });
  app.mount(root);
};
const input = (name: string) => root.querySelector<HTMLInputElement>(`[name=${name}]`)!;
const type = async (name: string, value: string) => {
  input(name).value = value;
  input(name).dispatchEvent(new Event("input"));
  await nextTick();
};
const toggle = async (name: string) => { input(name).click(); await nextTick(); };
const sent = () => fetch.mock.calls.map(([, o]) => JSON.parse(o.body).edits);

beforeEach(() => {
  fetch = vi.fn();
  vi.stubGlobal("fetch", fetch);
  accept({ account: "42", scope: "one", csrf: "token", rights: ["list"] } as unknown as Session);
  keep("one", 60000);
});
afterEach(() => {
  app?.unmount();
  root?.remove();
  keep();
  clearSession();
  vi.unstubAllGlobals();
});

it("notices show the settings of the server until a draft has its own", async () => {
  const own = { ...none, defaults: false, remind: true, delay: 3, repeat: 0, expire: false };
  fetch.mockImplementation(async (_, o) => {
    const [{ value }] = JSON.parse(o.body).edits;
    // The server's deadline holds for a draft without its own.
    const notice = { ...value, days: value.expire ? value.days : 120 };
    const count = String(fetch.mock.calls.length + 1);
    return { ok: true, status: 200, json: async () => ({ ref: { kind: "envelope", id: "a", revision: count }, snapshot: snap(count, { notice }) }) };
  });
  track(snap("1"));
  mount(() => h(Draft, { work: work("a")! }));
  expect(root.textContent).toContain("No reminders. Expires 120 days after it is sent. No warning before that.");
  expect(input("remind")).toBeNull();
  await toggle("defaults");
  await vi.waitFor(() => expect(dirty()).toBe(false));
  await toggle("remind");
  await type("delay", "3");
  input("delay").dispatchEvent(new Event("blur"));
  await vi.waitFor(() => expect(work("a")!.base!.notice).toEqual({ ...own, days: 120 }));
  await vi.waitFor(() => expect(dirty()).toBe(false));
  expect(root.textContent).toContain("One reminder after 3 days. Expires 120 days after it is sent.");
  expect(sent().at(-1)).toEqual([{ op: "notices", value: { ...own, days: 0 } }]);
});

it("notices with impossible days are not sent", async () => {
  track(snap("1", { notice: { ...none, defaults: false, expire: true, days: 30, warn: 5 } }));
  mount(() => h(Draft, { work: work("a")! }));
  for (const [name, value] of [["warn", "30"], ["warn", ""], ["warn", "1.5"], ["warn", "-1"], ["days", "3651"]]) {
    await type("warn", "5");
    await type("days", "30");
    await type(name, value);
    expect(root.querySelector("[role=alert]")!.textContent).toContain("whole numbers");
    input(name).dispatchEvent(new Event("blur"));
    await nextTick();
  }
  expect(fetch).not.toHaveBeenCalled();
  expect(dirty()).toBe(true);
});

it("notices give instants with the offset that holds on that day", () => {
  expect(localInstant("2026-03-29T00:30:00Z", "Europe/Berlin")).toMatch(/1:30\sAM GMT\+1 \(Europe\/Berlin\) · 2026-03-29 00:30 UTC/);
  expect(localInstant("2026-03-29T01:30:00Z", "Europe/Berlin")).toMatch(/3:30\sAM GMT\+2 \(Europe\/Berlin\) · 2026-03-29 01:30 UTC/);
});

it("notices leave the rules readable and say why nothing can change", () => {
  const people = [{ id: "1", name: "Ada" }, { id: "2", name: "Bo" }];
  const snapshot = snap("1", { people, documents: [{ id: "1", name: "lease.pdf" }], locks: [{ kind: "envelope", id: "a", reason: "bulk" }],
    workflow: { phase: "draft", waits: [], bulk: "source", visits: [{ host: "Hedda", signer: "Gus" }], access: [{ personId: "2", documentId: "1" }],
      schedule: { delay: "01:00:00" }, due: [{ kind: "expire", at: "2026-03-29T01:30:00Z" }],
      pauses: [{ decided: false }, { order: 2, decided: false, clock: { delay: "1.02:00:00" } }, { order: 3, decided: true }],
      branches: [{ slot: "2", signer: "Kim", when: [{ person: "1", field: "Approval", operator: "equals", value: "true" }] }] } });
  mount(() => h(Workflow, { snapshot, editing: false }));
  const text = root.textContent!.replace(/\s+/g, " ");
  for (const part of ["until the last one is done", "Copies of this envelope were sent in bulk", "Gus signs in person with Hedda", "2026-03-29 01:30 UTC",
    "01:00:00 after it is sent off", "Before anybody is invited until the sender goes on", "Before turn 2 for 1 day 02:00:00",
    "Before turn 3 until the answers decide who signs", "AdaNone", "Bolease.pdf", "Kim signs as Bo, if:", "Ada · Approval · equals true"]) {
    expect(text).toContain(part);
  }
  expect(root.querySelector("input, button, select")).toBeNull();
});

it("shows reminders and warnings from the account", async () => {
  const { effect } = await import("./strings");
  expect(effect({ ...none, defaults: false, days: 0 }, { ...none, warn: 5 })).toContain("Warning 5 days before that.");
  expect(effect(none, { ...none, remind: true, delay: 2, repeat: 3, warn: 5 })).toEqual([
    "First reminder after 2 days, then every 3 days.", "Expires 120 days after it is sent.", "Warning 5 days before that.",
  ]);
});
