import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { Placed, UpdateState, Values } from "../api";
import { later, openView, textField, textValue } from "../test/document";
import { useValues } from "./values";

type Args = Record<string, unknown>;

// Takes the place of the Rust side.
const invoke = vi.hoisted(() => vi.fn<(command: string, args?: Args) => Promise<unknown>>());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

const view = openView([textField("a"), textField("b")]);
const check: Placed = { page: 1, rect: { x: 1, y: 2, width: 14, height: 14 }, kind: "check" };

let state: UpdateState;
let set: () => unknown;

beforeEach(() => {
  vi.useFakeTimers();
  state = { state: "idle" };
  set = () => null;
  invoke.mockReset();
  invoke.mockImplementation(async (command) => {
    if (command === "set_values") return set();
    if (command === "get_update_state") return state;
    if (command === "page_error") return null;
    throw new Error(`unexpected command: ${command}`);
  });
});
afterEach(() => {
  vi.useRealTimers();
});

function count(command: string) {
  return invoke.mock.calls.filter(([name]) => name === command).length;
}

// The values of each call.
function sent() {
  const calls = invoke.mock.calls.filter(([name]) => name === "set_values");
  return calls.map(([, args]) => args?.values as Values);
}

// Lets everything run that is waiting for an answer. No time passes.
async function settle() {
  await vi.advanceTimersByTimeAsync(0);
}

// What a promise gave. Undefined if it hasn't yet.
function result(promise: Promise<boolean>) {
  const seen: { value?: boolean } = {};
  void promise.then((value) => {
    seen.value = value;
  });
  return seen;
}

function refuse(kind: string) {
  return () => {
    throw { kind };
  };
}

test("sends all values after a change, and nothing before", async () => {
  const values = useValues(openView(view.fields, { "=b": textValue("B") }, { placed: [check] }));
  await settle();
  expect(invoke).not.toHaveBeenCalled();
  expect(values.unsaved.value).toBe(false);
  expect(await values.settled()).toBe(true);

  values.setField("=a", textValue("A"));
  expect(values.unsaved.value).toBe(true);
  await settle();
  expect(invoke.mock.calls).toEqual([
    [
      "set_values",
      {
        document: 1,
        // Without the ID that the page gives an item: the app would refuse it.
        values: { fields: { "=a": textValue("A"), "=b": textValue("B") }, placed: [check] },
      },
    ],
  ]);
});

test("doesn't change the view", () => {
  const own = openView(view.fields, {}, { placed: [check] });
  const before = JSON.stringify(own);
  const values = useValues(own);
  values.setField("=a", textValue("A"));
  values.changeItem(values.items.value[0].id, { rect: { x: 5, y: 5, width: 20, height: 20 } });
  expect(JSON.stringify(own)).toBe(before);
});

test("quick changes send at most two calls, the last with all of them", async () => {
  const answer = later<null>();
  set = () => answer.promise;
  const values = useValues(view);
  values.setField("=a", textValue("1"));
  values.setField("=b", textValue("2"));
  values.setField("=a", textValue("3"));
  await settle();
  expect(sent()).toHaveLength(1);
  set = () => null;
  answer.resolve(null);
  await settle();
  expect(sent()).toHaveLength(2);
  expect(sent()[1].fields).toEqual({ "=a": textValue("3"), "=b": textValue("2") });
});

test("waits for the call in flight, and for the one after it", async () => {
  const [first, second] = [later<null>(), later<null>()];
  const answers = [first.promise, second.promise];
  set = () => answers.shift();
  const values = useValues(view);
  values.setField("=a", textValue("1"));
  const seen = result(values.settled());
  values.setField("=a", textValue("2"));
  first.resolve(null);
  await settle();
  expect(sent()).toHaveLength(2);
  expect(seen.value).toBeUndefined();
  second.resolve(null);
  await settle();
  expect(seen.value).toBe(true);
});

test("a change made exactly when a call ends isn't lost", async () => {
  // In each step between the answer and the end of the loop.
  for (let steps = 0; steps < 8; steps++) {
    invoke.mockClear();
    const answer = later<null>();
    set = () => answer.promise;
    const values = useValues(view);
    values.setField("=a", textValue("1"));
    set = () => null;
    answer.resolve(null);
    for (let step = 0; step < steps; step++) await Promise.resolve();
    values.setField("=a", textValue("2"));
    expect(await values.settled()).toBe(true);
    const all = sent();
    expect(all[all.length - 1].fields["=a"]).toEqual(textValue("2"));
  }
});

test("refused values are sent again with the next change", async () => {
  const values = useValues(view);
  set = refuse("refused");
  values.setField("=a", textValue("too long"));
  await settle();
  expect(values.refused.value).toBe(true);
  expect(values.locked.value).toBe(false);
  expect(await values.settled()).toBe(false);
  // Not by itself.
  await vi.advanceTimersByTimeAsync(10_000);
  expect(sent()).toHaveLength(1);

  set = () => null;
  values.setField("=a", textValue("short"));
  expect(await values.settled()).toBe(true);
  expect(values.refused.value).toBe(false);
  expect(count("page_error")).toBe(0);
});

test("an error without a kind counts as refused, and its text isn't logged", async () => {
  const values = useValues(view);
  set = () => {
    throw "private";
  };
  values.setField("=a", textValue("1"));
  await settle();
  expect(values.refused.value).toBe(true);
  expect(count("page_error")).toBe(1);
  expect(JSON.stringify(invoke.mock.calls)).not.toContain("private");
});

test.each(["downloading", "installing"] as const)(
  "after `updating`, nothing is sent while the update is %s",
  async (running) => {
    state = running === "downloading" ? { state: running, percent: 1 } : { state: running };
    set = refuse("updating");
    const values = useValues(view);
    values.setField("=a", textValue("1"));
    const seen = result(values.settled());
    await settle();
    expect(values.locked.value).toBe(true);
    // One can still arrive before the inputs are locked.
    values.setField("=b", textValue("2"));

    await vi.advanceTimersByTimeAsync(3000);
    expect(count("get_update_state")).toBe(3);
    expect(sent()).toHaveLength(1);
    expect(values.locked.value).toBe(true);
    expect(seen.value).toBeUndefined();

    // The update has failed. Everything is locked until the values are accepted.
    state = { state: "failed", error: { kind: "installFailed" } };
    const answer = later<null>();
    set = () => answer.promise;
    await vi.advanceTimersByTimeAsync(1000);
    expect(sent()).toHaveLength(2);
    expect(sent()[1].fields).toEqual({ "=a": textValue("1"), "=b": textValue("2") });
    expect(values.locked.value).toBe(true);
    expect(seen.value).toBeUndefined();
    // Nor is the state asked for while a call is in flight.
    await vi.advanceTimersByTimeAsync(5000);
    expect(count("get_update_state")).toBe(4);

    answer.resolve(null);
    await settle();
    expect(values.locked.value).toBe(false);
    expect(seen.value).toBe(true);
  },
);

test("`updating` again and again is no hot loop", async () => {
  set = refuse("updating");
  const values = useValues(view);
  values.setField("=a", textValue("1"));
  await vi.advanceTimersByTimeAsync(3000);
  expect(sent()).toHaveLength(4);
  expect(count("get_update_state")).toBe(3);
  set = () => null;
  await vi.advanceTimersByTimeAsync(1000);
  expect(values.locked.value).toBe(false);
});

test("values that are refused after an update can be corrected", async () => {
  set = refuse("updating");
  const values = useValues(view);
  values.setField("=a", textValue("1"));
  await settle();
  set = refuse("refused");
  await vi.advanceTimersByTimeAsync(1000);
  expect(values.locked.value).toBe(false);
  expect(values.refused.value).toBe(true);
});

test("after `updating` from a copy, all values are sent once the update has failed", async () => {
  state = { state: "installing" };
  const values = useValues(view);
  values.resend();
  const seen = result(values.settled());
  expect(values.locked.value).toBe(true);
  await vi.advanceTimersByTimeAsync(2000);
  expect(sent()).toHaveLength(0);
  state = { state: "idle" };
  await vi.advanceTimersByTimeAsync(1000);
  expect(sent()).toHaveLength(1);
  expect(values.locked.value).toBe(false);
  expect(seen.value).toBe(true);
});

test("before a copy, only what the app may lack is sent", async () => {
  const values = useValues(view);
  expect(await values.readyToCopy()).toBe(true);
  expect(sent()).toHaveLength(0);

  const again = useValues(view, true);
  await settle();
  expect(sent()).toHaveLength(0);
  expect(await again.readyToCopy()).toBe(true);
  expect(sent()).toHaveLength(1);
  expect(again.unsaved.value).toBe(false);
  expect(await again.readyToCopy()).toBe(true);
  expect(sent()).toHaveLength(1);

  // An accepted change is enough too.
  const changed = useValues(view, true);
  changed.setField("=a", textValue("1"));
  await settle();
  expect(await changed.readyToCopy()).toBe(true);
  expect(sent()).toHaveLength(2);
});

test("a copy that has everything leaves nothing unsaved", () => {
  const values = useValues(view);
  values.setField("=a", textValue("1"));
  values.noteSaved(true, values.changeCount());
  expect(values.unsaved.value).toBe(true);
  const count = values.changeCount();
  values.noteSaved(false, count);
  expect(values.unsaved.value).toBe(false);
  // Changed while the app was asked.
  values.setField("=a", textValue("2"));
  values.noteSaved(false, count);
  expect(values.unsaved.value).toBe(true);
});

test("values that the app has are sent once more when it is asked for", async () => {
  const values = useValues(view);
  expect(await values.sendAgain()).toBe(true);
  expect(sent()).toHaveLength(1);
  // It is no change.
  expect(values.unsaved.value).toBe(false);
  expect(values.changeCount()).toBe(0);

  set = refuse("refused");
  expect(await values.sendAgain()).toBe(false);
  expect(sent()).toHaveLength(2);
});

test("sending once more waits for the call in flight, and for its own", async () => {
  const [first, second] = [later<null>(), later<null>()];
  const answers = [first.promise, second.promise];
  set = () => answers.shift();
  const values = useValues(view);
  values.setField("=a", textValue("1"));
  const seen = result(values.sendAgain());
  await settle();
  expect(sent()).toHaveLength(1);
  first.resolve(null);
  await settle();
  expect(sent()).toHaveLength(2);
  expect(seen.value).toBeUndefined();
  second.resolve(null);
  await settle();
  expect(seen.value).toBe(true);
});

test("says the number of the last call that was sent, and of the last that was accepted", async () => {
  const first = later<null>();
  set = () => first.promise;
  const values = useValues(view);
  const numbers = () => [values.lastSent(), values.lastAccepted()];
  expect(numbers()).toEqual([0, 0]);
  values.setField("=a", textValue("1"));
  await settle();
  // It is on its way.
  expect(numbers()).toEqual([1, 0]);
  // This one waits, so it isn't sent yet.
  values.setField("=a", textValue("2"));
  expect(numbers()).toEqual([1, 0]);

  const second = later<null>();
  set = () => second.promise;
  first.resolve(null);
  await settle();
  expect(numbers()).toEqual([2, 1]);
  second.reject({ kind: "refused" });
  await settle();
  expect(numbers()).toEqual([2, 1]);

  // The refused one between them keeps its number.
  set = () => null;
  await values.sendAgain();
  expect(numbers()).toEqual([3, 3]);
  // Nothing is sent, so nothing is counted.
  await values.readyToCopy();
  values.noteOtherChange();
  expect(numbers()).toEqual([3, 3]);
});

test("another change of the copy counts, but sends nothing", async () => {
  const values = useValues(view);
  const count = values.changeCount();
  values.noteOtherChange();
  await settle();
  expect(values.unsaved.value).toBe(true);
  expect(values.changeCount()).toBe(count + 1);
  expect(sent()).toHaveLength(0);
  expect(await values.settled()).toBe(true);
  // It came after the copy was begun.
  values.noteSaved(false, count);
  expect(values.unsaved.value).toBe(true);
});

test("marks go with a change of what they are on", () => {
  const marked = [textField("a", { unusable: true }), textField("b", { unusable: true })];
  // The second one was cleared before the page was loaded again.
  const values = useValues(openView(marked, { "=a": textValue("\u0001") }));
  const { groups, items } = values.unusable;
  expect([...groups]).toEqual(["=a"]);
  const [first, second] = [values.addItem(check), values.addItem(check)];
  items.add(first);
  items.add(second);

  values.changeItem(second, { rect: { x: 5, y: 5, width: 20, height: 20 } });
  expect([...items]).toEqual([first]);
  values.removeItem(second);
  expect([...items]).toEqual([first]);
  expect(values.items.value.map(({ id }) => id)).toEqual([first]);
  expect([...groups]).toEqual(["=a"]);
  values.setField("=a", textValue(""));
  expect(groups.size).toBe(0);
});
