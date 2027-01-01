import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { createApp } from "vue";
import { enter, later, openView } from "../test/document";
import { server as s } from "../strings";
import Connection from "./Connection.vue";
import { useEntries } from "./entries";
import type { SendEntries } from "./types";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
const current = {
  server: "https://example.test",
  key: "key",
  accountName: "Team",
  accountId: "a",
  name: "A",
  email: "a@example.test",
};
const connected = {
  current,
  loggedIn: true,
  kept: false,
  choices: [],
  redirectAddresses: ["one", "two", "three"],
  removalFailed: [],
};
const disconnected = { ...connected, current: null, loggedIn: false };
const entries: SendEntries = {
  signers: [
    {
      name: "Alice",
      email: "a@example.test",
      fields: [{ kind: "signature", page: 1, x: 10, y: 20 }],
    },
  ],
  subject: "Contract",
  message: "",
  inOrder: false,
};
let answer: Record<string, () => unknown>;
let root: HTMLElement;
let unmount: () => void;
const pass = () => new Promise((resolve) => setTimeout(resolve));
beforeEach(() => {
  answer = {
    connection: () => connected,
    send_entries: () => ({ revision: 7, entries, unsaved: true }),
    set_send_entries: () => undefined,
    page_image: () => Promise.reject({ kind: "tooLarge" }),
    page_error: () => undefined,
  };
  invoke.mockReset().mockImplementation(async (command: string) => answer[command]());
  root = document.createElement("div");
  document.body.append(root);
});
afterEach(() => {
  unmount?.();
  root.remove();
});
async function mount(missing = false) {
  const app = createApp(Connection, {
    view: openView(),
    held: false,
    missing: () => missing,
    prepare: async () => true,
  });
  app.mount(root);
  unmount = () => app.unmount();
  await pass();
}
async function press(text: string) {
  const button = Array.from(root.querySelectorAll("button")).find(
    (b) => b.textContent?.trim() === text,
  );
  expect(button, text).toBeDefined();
  button!.click();
  await pass();
}
const calls = (command: string) =>
  invoke.mock.calls.filter(([name]) => name === command).map(([, args]) => args);
test("a second window has no server controls", async () => {
  answer.connection = () => Promise.reject({ kind: "secondInstance" });
  await mount();
  expect(root.textContent).toContain(s.errors.secondInstance);
  expect(root.querySelector("button")).toBeNull();
});
test("connect, choose and forget", async () => {
  answer.connection = () => disconnected;
  answer.connect = () => ({ ...disconnected, choices: [{ id: "a", name: "Team" }] });
  answer.choose_account = () => connected;
  answer.disconnect = () => disconnected;
  await mount();
  await press(s.title);
  const inputs = root.querySelectorAll("input");
  enter(inputs[0], current.server);
  enter(inputs[1], current.key);
  await press(s.connect);
  await press("Team");
  expect(root.textContent).toContain(s.temporary);
  root.querySelector<HTMLInputElement>("input[type=checkbox]")!.click();
  await press(s.disconnect);
  expect(calls("disconnect")).toEqual([{ forgetSent: true }]);
});
test("cancel a login that has not answered", async () => {
  const wait = later<void>();
  answer.connection = () => ({ ...connected, loggedIn: false });
  answer.connect = () => wait.promise;
  answer.cancel_connect = () => wait.reject({ kind: "cancelled" });
  await mount();
  await press(s.title);
  await press(s.login);
  expect(root.textContent).toContain(s.waiting);
  await press(s.cancel);
  expect(calls("cancel_connect")).toHaveLength(1);
});
test("changes wait for one another and the last one settles", async () => {
  const store = useEntries(openView());
  await store.settled();
  const wait = later<void>();
  answer.set_send_entries = () => wait.promise;
  store.change(entries);
  store.change({ ...entries, message: "last" });
  await pass();
  expect(calls("set_send_entries")).toHaveLength(1);
  wait.resolve();
  expect(await store.settled()).toBe(true);
  expect(calls("set_send_entries").map((a) => a.revision)).toEqual([8, 9]);
});
test("the restored field moves by key and pointer and stays inside", async () => {
  await mount();
  await press(s.start);
  const item = root.querySelector<HTMLElement>(".signer-field")!;
  expect(item.textContent).toContain("Alice");
  item.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight" }));
  await pass();
  const field = () => calls("set_send_entries").at(-1).entries.signers[0].fields[0];
  expect(field().x).toBe(11);
  for (const [type, x] of [
    ["pointerdown", 0],
    ["pointerup", 1000],
  ] as const) {
    item.dispatchEvent(
      new PointerEvent(type, { pointerId: 1, button: 0, clientX: x, clientY: x ? 5 : 0 }),
    );
  }
  await pass();
  expect(field()).toMatchObject({ x: 460, y: 23 });
  item.dispatchEvent(new KeyboardEvent("keydown", { key: "Delete" }));
  await pass();
  expect(field()).toBeUndefined();
  await press(s.place);
  expect(document.activeElement?.classList.contains("signer-field")).toBe(true);
  await press(s.add);
  expect(document.activeElement?.id).toBe("signer-1");
  await press(s.removeSigner);
  expect(document.activeElement?.id).toBe("signer-0");
});
async function review(required = false) {
  await mount(required);
  await press(s.start);
  await press(s.summary);
}
test.each(["sent", "unknown", "draft"] as const)(
  "a %s result with a separate record error",
  async (state) => {
    answer.send_document = () => ({ state, notRecorded: true, error: null });
    await review();
    await press(s.send);
    expect(root.textContent).toContain(s.state[state]);
    expect(root.textContent).toContain(s.notRecorded);
    if (state !== "sent") expect(root.textContent).not.toContain(s.state.sent);
  },
);
test("each warning needs its own answer", async () => {
  answer.send_document = () => Promise.reject({ kind: "alreadySent" });
  await review(true);
  await press(s.send);
  expect(calls("send_document")).toHaveLength(0);
  await press(s.anyway);
  answer.send_document = () => Promise.reject({ kind: "unsettled" });
  await press(s.again);
  expect(calls("set_send_entries")[0].revision).toBe(8);
  answer.send_document = () => ({ state: "sent" });
  await press(s.anyway);
  expect(calls("send_document")).toEqual([
    { document: 1, revision: 7, anyway: false },
    { document: 1, revision: 8, anyway: false },
    { document: 1, revision: 8, anyway: true },
  ]);
});
test("cancel and wait for the send answer", async () => {
  const wait = later<void>();
  answer.send_document = () => wait.promise;
  answer.cancel_send = () => wait.reject({ kind: "cancelled" });
  await review();
  await press(s.send);
  await press(s.cancel);
  expect(root.textContent).toContain(s.errors.cancelled);
});
test("read a page, keep it on error, inspect and download", async () => {
  answer.sent = () => ({
    unsettled: [{ id: "u", state: "unknown", envelope: null }],
    items: [
      { id: "d", state: "sent", envelope: { subject: "<b>Contract</b>", status: "completed" } },
    ],
    start: 0,
    total: 26,
    read: "yesterday",
  });
  answer.envelope = () => ({
    subject: "Contract",
    state: "sent",
    status: "completed",
    canDownload: true,
    signers: [{ name: "Alice", status: "completed" }],
    read: "today",
  });
  answer.download = () => true;
  await mount();
  await press(s.sent);
  expect(root.querySelector("b")).toBeNull();
  expect(root.querySelector("article")?.textContent).toContain(s.check);
  answer.sent = () => Promise.reject({ kind: "offline" });
  await press(s.next);
  expect(calls("sent")[1].start).toBe(25);
  expect(root.textContent).toContain("yesterday");
  await press("<b>Contract</b>");
  expect(root.textContent).toContain(s.person.completed);
  await press(s.download);
  expect(calls("download")).toEqual([{ id: "d" }]);
});

test("checks the existing record and sends only the draft shown by the server", async () => {
  answer.sent = () => ({
    unsettled: [
      { id: "u", state: "unknown", envelope: { subject: "Original", status: "created" } },
    ],
    items: [],
    total: 0,
    start: 0,
  });
  answer.check_send = () => ({ state: "unknown", error: { kind: "offline" } });
  answer.envelope = () => ({
    state: "unknown",
    subject: "Original",
    status: "created",
    signers: [{ name: "Bob", status: "created" }],
  });
  answer.send_draft = () => ({ state: "sent", notRecorded: true });
  await mount();
  await press(s.sent);
  await press(s.check);
  expect(calls("check_send")).toEqual([{ id: "u" }]);
  expect(root.textContent).toContain(s.state.unknown);
  await press(s.draft);
  expect(calls("send_draft")).toHaveLength(0);
  expect(root.textContent).toContain("Original");
  expect(root.textContent).toContain("Bob");
  await press(s.draft);
  expect(calls("send_draft")).toEqual([{ id: "u" }]);
  expect(calls("send_document")).toHaveLength(0);
  expect(root.textContent).toContain(s.notRecorded);
  // The app said that it was sent, whatever a reading says afterwards.
  expect(root.textContent).not.toContain(s.state.unknown);
  expect(root.textContent).toContain(s.state.sent);
  expect(Array.from(root.querySelectorAll("button"), (b) => b.textContent)).not.toContain(s.draft);
});
test("a failed envelope refresh keeps the reading and a missing certificate stops download", async () => {
  answer.sent = () => ({
    unsettled: [],
    items: [{ id: "d", state: "sent", envelope: { subject: "Letter", status: "completed" } }],
    total: 1,
    start: 0,
  });
  answer.envelope = () => ({
    state: "sent",
    subject: "Letter",
    status: "completed",
    signers: [],
    read: "last Tuesday",
    canDownload: false,
  });
  await mount();
  await press(s.sent);
  await press("Letter");
  answer.envelope = () => Promise.reject({ kind: "offline" });
  await press(s.refresh);
  expect(root.textContent).toContain("last Tuesday");
  expect(root.textContent).toContain(s.errors.noSealedFile);
  expect(root.textContent).not.toContain(s.download);
});
test("an unreadable list needs agreement", async () => {
  answer.sent = () => Promise.reject({ kind: "sentListUnreadable" });
  answer.new_sent_list = () => undefined;
  await mount();
  await press(s.sent);
  await press(s.reset);
  expect(calls("new_sent_list")).toHaveLength(0);
  await press(s.reset);
  expect(calls("new_sent_list")).toHaveLength(1);
});
test("a lost answer carries no private text into the report", async () => {
  answer.send_document = () => Promise.reject(new Error("private"));
  await review();
  await press(s.send);
  expect(root.textContent).toContain(s.state.unknown);
  expect(JSON.stringify(calls("page_error"))).not.toContain("private");
});
test("discard waits for the answer to the question", async () => {
  answer.discard_send_entries = () => undefined;
  await mount();
  await press(s.start);
  await press(s.discard);
  expect(calls("discard_send_entries")).toHaveLength(0);
  await press(s.discard);
  expect(calls("discard_send_entries")).toEqual([{ document: 1 }]);
  expect(root.querySelector("dialog")).toBeNull();
});

test("a new reading replaces what was said before, and is announced", async () => {
  answer.sent = () => ({
    unsettled: [{ id: "u", state: "unknown", at: "then", envelope: { subject: "Letter" } }],
    items: [],
    total: 0,
    start: 0,
    read: "now",
  });
  let status = "created";
  answer.check_send = () => ({ state: "unknown", error: { kind: "offline" } });
  answer.envelope = () => ({
    state: status === "created" ? "unknown" : "sent",
    subject: "Letter",
    status,
    signers: [],
    read: "now",
  });
  await mount();
  await press(s.sent);
  expect(root.textContent).toContain(s.recorded);
  await press("Letter");
  await press(s.check);
  expect(root.textContent).toContain(s.errors.offline);
  status = "completed";
  await press(s.refresh);
  expect(root.textContent).not.toContain(s.state.unknown);
  expect(root.textContent).not.toContain(s.errors.offline);
  const said = Array.from(root.querySelectorAll("[role=status]"), (part) => part.textContent);
  expect(said.join()).toContain(s.status.completed);
});
test("a disconnect that couldn't clear the list still shows the login", async () => {
  let state = connected;
  answer.connection = () => state;
  answer.disconnect = () => {
    state = disconnected as unknown as typeof connected;
    return Promise.reject({ kind: "sentListUnreadable" });
  };
  await mount();
  await press(s.title);
  await press(s.disconnect);
  expect(root.textContent).toContain(s.errors.sentListUnreadable);
  expect(root.textContent).toContain(s.address);
  expect(root.textContent).not.toContain(s.disconnect);
});

test("what was sent isn't offered again", async () => {
  answer.send_document = () => ({ id: "x", state: "sent", error: null, notRecorded: false });
  await review();
  await press(s.send);
  expect(root.textContent).toContain(s.state.sent);
  const buttons = Array.from(root.querySelectorAll("button"), (b) => b.textContent?.trim());
  expect(buttons).toContain(s.sent);
  expect(buttons).not.toContain(s.send);
  expect(buttons).not.toContain(s.previous);
});

const unsettled = (state = "draft") => ({
  unsettled: [
    { id: "u", state, at: "then", envelope: { subject: "Letter", status: "created", sent: null } },
  ],
  items: [],
  total: 0,
  start: 0,
  read: "now",
});
const names = () => Array.from(root.querySelectorAll("button"), (b) => b.textContent?.trim());
const letter = { subject: "Letter", status: "created", signers: [], read: "now" };
// The window behind the dialog has a button with the same text.
async function toList() {
  const buttons = Array.from(root.querySelectorAll<HTMLButtonElement>("dialog button"));
  buttons.find((b) => b.textContent?.trim() === s.sent)!.click();
  await pass();
}
test("what was sent isn't offered by an older list", async () => {
  answer.sent = () => unsettled();
  answer.envelope = () => ({ ...letter, state: "draft" });
  answer.send_draft = () => ({ state: "sent" });
  await mount();
  await press(s.sent);
  await press("Letter");
  await press(s.draft);
  answer.sent = () => Promise.reject({ kind: "offline" });
  await toList();
  expect(root.textContent).toContain(s.errors.offline);
  expect(root.textContent).toContain(s.state.sent);
  expect(names()).not.toContain(s.draft);
  expect(names()).not.toContain(s.check);
  // Nor when it is opened again.
  await press("Letter");
  expect(names()).not.toContain(s.draft);
});
test("a check from the list counts, also if the list can't be read after it", async () => {
  answer.sent = () => unsettled("unknown");
  answer.check_send = () => ({ state: "sent" });
  await mount();
  await press(s.sent);
  answer.sent = () => Promise.reject({ kind: "offline" });
  await press(s.check);
  expect(names()).not.toContain(s.check);
});
test("a reading that knows more replaces the outcome of a check", async () => {
  answer.sent = () => unsettled("unknown");
  answer.check_send = () => ({ state: "unknown", error: { kind: "offline" }, notRecorded: true });
  answer.envelope = () => ({ ...letter, state: "unknown" });
  await mount();
  await press(s.sent);
  await press("Letter");
  answer.envelope = () => ({ ...letter, state: "sent", status: "sent" });
  await press(s.check);
  expect(root.textContent).not.toContain(s.state.unknown);
  expect(root.textContent).not.toContain(s.errors.offline);
  expect(root.textContent).toContain(s.notRecorded);
  await toList();
  answer.sent = () => ({ ...unsettled(), unsettled: [] });
  await press(s.check);
  expect(root.textContent).not.toContain(s.state.unknown);
  expect(root.textContent).toContain(s.state.sent);
});
test("a document that the server doesn't have any more can be taken off the list", async () => {
  const gone = { ...unsettled("unknown"), unsettled: [{ id: "u", state: "unknown", at: "then" }] };
  answer.sent = () => gone;
  answer.forget_send = () => Promise.reject({ kind: "stillThere" });
  await mount();
  await press(s.sent);
  expect(root.textContent).toContain(s.missing);
  expect(names()).not.toContain(s.draft);
  await press(s.forgetOne);
  expect(root.textContent).toContain(s.errors.stillThere);
  expect(root.textContent).toContain(s.missing);
  answer.forget_send = () => undefined;
  answer.sent = () => ({ ...gone, unsettled: [] });
  await press(s.forgetOne);
  expect(calls("forget_send")).toEqual([{ id: "u" }, { id: "u" }]);
  expect(root.textContent).toContain(s.forgotten);
  expect(root.textContent).toContain(s.empty);
  // It is gone from the page too if the list can't be read after that.
  answer.sent = () => gone;
  await press(s.refresh);
  answer.sent = () => Promise.reject({ kind: "offline" });
  await press(s.forgetOne);
  expect(root.textContent).toContain(s.errors.offline);
  expect(names()).not.toContain(s.forgetOne);
  // One that is there can be checked and sent, but not taken off.
  answer.sent = () => unsettled("unknown");
  await press(s.refresh);
  expect(names()).toContain(s.draft);
  expect(names()).not.toContain(s.forgetOne);
});
test("the list says when a document was sent", async () => {
  const envelope = { subject: "Letter", status: "sent", sent: "that day", changed: null };
  answer.sent = () => ({
    ...unsettled(),
    unsettled: [],
    items: [{ id: "d", state: "sent", at: "before", envelope }],
    total: 1,
  });
  await mount();
  await press(s.sent);
  expect(root.textContent).toContain(`${s.time} that day`);
  expect(root.textContent).not.toContain("before");
});

test("lists what was sent elsewhere, and says why somebody declined", async () => {
  const envelope = { subject: "Offer", status: "declined", sent: "that day", changed: null };
  answer.sent = () => ({
    unsettled: [],
    items: [{ id: "d", state: "sent", at: null, envelope }],
    start: 0,
    total: 1,
    everywhere: true,
    read: "today",
  });
  answer.envelope = () => ({
    state: "sent",
    subject: "Offer",
    status: "declined",
    signers: [
      { name: "Alice", status: "declined", order: 1, reason: "<i>Wrong</i> price" },
      { name: "Bob", status: "created", order: 2, reason: null },
    ],
  });
  await mount();
  await press(s.sent);
  expect(root.textContent).not.toContain(s.onlyHere);
  expect(root.textContent).not.toContain(s.recorded);
  await press("Offer");
  const people = Array.from(root.querySelectorAll("li"), (li) => li.textContent);
  expect(people[0]).toContain(s.reason + " <i>Wrong</i> price");
  expect(people[1]).not.toContain(s.reason);
});
test("says that an older server's list is only of this computer", async () => {
  answer.sent = () => ({ unsettled: [], items: [], start: 0, total: 0, everywhere: false });
  await mount();
  await press(s.sent);
  expect(root.textContent).toContain(s.onlyHere);
});
