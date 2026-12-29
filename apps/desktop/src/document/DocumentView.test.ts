import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { createApp, h, shallowReactive } from "vue";
import type { DocumentView as View, Placed, Rect, UpdateState, Values } from "../api";
import { strings } from "../strings";
import {
  checkBox,
  choice,
  enter,
  later,
  openView,
  PAGE,
  radio,
  signatureField,
  textField,
  textValue,
} from "../test/document";
import DocumentView from "./DocumentView.vue";

type Args = Record<string, unknown>;

// Takes the place of the Rust side.
const invoke = vi.hoisted(() => vi.fn<(command: string, args?: Args) => Promise<unknown>>());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

const LOCKABLE = "input, textarea, select, button";

let answers: Record<string, (args?: Args) => unknown>;
let state: UpdateState;
let unmount = () => {};

beforeEach(() => {
  vi.useFakeTimers();
  state = { state: "idle" };
  answers = {
    set_values: () => null,
    save_copy: () => "saved",
    get_update_state: () => state,
    page_error: () => null,
  };
  invoke.mockReset();
  invoke.mockImplementation(async (command, args) => {
    if (!(command in answers)) throw new Error(`unexpected command: ${command}`);
    return answers[command](args);
  });
});
afterEach(() => {
  unmount();
  unmount = () => {};
  document.body.replaceChildren();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

function calls(command: string) {
  return invoke.mock.calls.filter(([name]) => name === command).map(([, args]) => args);
}

// The commands that were called, without those for the page's images.
function commands() {
  return invoke.mock.calls.map(([name]) => name).filter((name) => name !== "page_image");
}

function lastValues() {
  const all = calls("set_values");
  return all[all.length - 1]?.values as Values;
}

function refuse(error: object) {
  return () => {
    throw error;
  };
}

// Lets everything run that is waiting for an answer. No time passes.
async function settle() {
  await vi.advanceTimersByTimeAsync(0);
}

async function mount(view: View, loadedAgain = false) {
  answers.document ??= () => ({ ...view, unsaved: false });
  const state = shallowReactive({ view, loadedAgain, busy: false });
  // What the parent hears, in order.
  const heard: unknown[][] = [];
  const root = document.createElement("div");
  document.body.append(root);
  const app = createApp({
    render: () =>
      h(DocumentView, {
        ...state,
        onPress: (action: string) => heard.push(["press", action]),
        onSaving: (isSaving: boolean) => heard.push(["saving", isSaving]),
        onSaved: () => heard.push(["saved"]),
        onMessage: (text: string) => heard.push(["message", text]),
        onTrouble: (kind?: string) => heard.push(["trouble", kind]),
      }),
  });
  app.mount(root);
  unmount = () => app.unmount();
  await settle();

  const button = (label: string) => {
    const buttons = [...root.querySelectorAll("button")];
    const found = buttons.find((button) => button.textContent?.trim() === label);
    if (!found) throw new Error(`no button: ${label}`);
    return found;
  };
  return {
    root,
    state,
    heard,
    button,
    heading: root.querySelector("h2")!,
    fieldset: root.querySelector("fieldset")!,
    press: async (label: string) => {
      button(label).focus();
      button(label).click();
      await settle();
    },
    // The last message.
    message: () => heard.filter(([event]) => event === "message").pop()?.[1],
    trouble: () => heard.filter(([event]) => event === "trouble").pop()?.[1],
    field: <T extends HTMLElement = HTMLInputElement>(name: string) =>
      root.querySelector<T>(`[aria-label="${name}"]`)!,
    items: () => [...root.querySelectorAll<HTMLElement>(".item")],
  };
}

const check = (x: number, y: number, page = 1): Placed => ({
  page,
  rect: { x, y, width: 14, height: 14 },
  kind: "check",
});

function key(name: string, held: KeyboardEventInit = {}) {
  return new KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true, ...held });
}

// ------------------------------------------------------------------------ the document

test("shows the name, all pages, and the fields with their values", async () => {
  const fields = [textField("name"), checkBox("agree"), choice("colour", { page: 2 })];
  const values = { "=name": textValue("Ada"), "=agree": { kind: "button", value: "Yes" } as const };
  const view = openView(fields, values, { pages: [PAGE, PAGE, PAGE] });
  const { root, heading, field } = await mount(view);
  expect(heading.textContent).toBe("Contract.pdf");
  const canvases = [...root.querySelectorAll("canvas")];
  expect(canvases.map((page) => page.getAttribute("aria-label"))).toEqual([1, 2, 3].map((page) => strings.page(page, 3)));
  expect(field("name").value).toBe("Ada");
  expect(field("agree").checked).toBe(true);
  expect(root.querySelector('[data-page="2"] select')).not.toBeNull();
  // Showing it is no work.
  expect(commands()).toEqual([]);
  expect(root.textContent).toContain(strings.toolbar.saved);
});

test("says that a list keeps only one value, also without the focus", async () => {
  const one = await mount(openView([choice("colour")]));
  expect(one.root.textContent).not.toContain(strings.firstValueNote);
  unmount();
  const several = await mount(openView([choice("colour", { multiSelect: true })]));
  expect(several.root.textContent).toContain(strings.firstValueNote);
});

test("a change is sent, and counts as unsaved", async () => {
  const { root, field } = await mount(openView([textField("name"), textField("city")]));
  enter(field("name"), "Ada");
  await settle();
  expect(lastValues()).toEqual({
    fields: { "=name": textValue("Ada"), "=city": textValue("") },
    placed: [],
  });
  expect(root.textContent).toContain(strings.toolbar.unsaved);
});

test("all places of a group have its value and its strictest limits", async () => {
  const places = [
    textField("a", { maxLength: 9 }),
    textField("a", { maxLength: 4, bounds: { x: 50, y: 300, width: 200, height: 20 } }),
    checkBox("b", { readOnly: true, required: true }),
    checkBox("b", { required: true }),
  ];
  const { root } = await mount(openView(places));
  const [first, second] = root.querySelectorAll<HTMLInputElement>('input[aria-label="a"]');
  expect([first, second].map((input) => input.getAttribute("maxlength"))).toEqual(["4", "4"]);
  enter(first, "same");
  await settle();
  expect(second.value).toBe("same");
  const boxes = [...root.querySelectorAll<HTMLInputElement>("input[type=checkbox]")];
  // The app refuses any change of such a group.
  expect(boxes.map((box) => box.disabled)).toEqual([true, true]);
  expect(root.querySelector("[required]")).toBeNull();
});

test("the order is that of the positions, for fields and items together", async () => {
  const at = (x: number, y: number): { bounds: Rect } => ({
    bounds: { x, y, width: 50, height: 20 },
  });
  const fields = [
    textField("low", at(10, 500)),
    textField("right", at(300, 100)),
    textField("left", at(10, 100)),
  ];
  const { root } = await mount(openView(fields, {}, { placed: [check(20, 300)] }));
  const entries = [...root.querySelectorAll<HTMLElement>("[data-entry]")];
  const names = entries.map((entry) => entry.querySelector("input")?.getAttribute("aria-label"));
  expect(names).toEqual(["left", "right", undefined, "low"]);
  expect(entries[2].classList.contains("item")).toBe(true);
  // The toolbar comes first.
  const all = [...root.querySelectorAll(LOCKABLE)];
  expect(all.indexOf(entries[0].querySelector("input")!)).toBe(8);
});

test("each radio group is one, and has no name of the document in it", async () => {
  const fields = [radio("a", "1"), radio("a", "2", 330), radio("b", "1", 360)];
  const { root } = await mount(openView(fields));
  const names = [...root.querySelectorAll<HTMLInputElement>("input")].map(({ name }) => name);
  expect(names).toEqual(["group-0", "group-0", "group-1"]);
});

test("asks for the pages in view and the next two, and keeps a few more", async () => {
  let report!: IntersectionObserverCallback;
  vi.stubGlobal(
    "IntersectionObserver",
    class {
      constructor(callback: IntersectionObserverCallback) {
        report = callback;
      }
      observe() {}
      disconnect() {}
    },
  );
  vi.stubGlobal("createImageBitmap", async () => ({ width: 6, height: 8, close: () => {} }));
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(600);
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue({
    drawImage: () => {},
  } as unknown as null);
  answers.page_image = () => new ArrayBuffer(8);

  const { root } = await mount(openView([], {}, { pages: Array.from({ length: 12 }, () => PAGE) }));
  const asked = () => calls("page_image").map((args) => args?.page);
  expect(asked()).toEqual([1, 2, 3]);
  expect(calls("page_image")[0]).toMatchObject({ document: 1, page: 1 });

  const show = async (isIntersecting: boolean, ...pages: number[]) => {
    const entries = pages.map((page) => ({
      target: root.querySelector(`[data-page="${page}"]`)!,
      isIntersecting,
    }));
    report(entries as IntersectionObserverEntry[], {} as IntersectionObserver);
    await settle();
  };
  await show(true, 1);
  await show(true, 5, 6);
  await show(false, 1);
  expect(asked()).toEqual([1, 2, 3, 4, 5, 6, 7, 8]);
  const widths = [...root.querySelectorAll("canvas")].map((page) => page.width);
  // Pages 5 and 6 are in view: 2 to 9 stay, and 9 wasn't asked for.
  expect(widths).toEqual([0, 6, 6, 6, 6, 6, 6, 6, 0, 0, 0, 0]);
  // Between two pages, none is in view.
  await show(false, 5, 6);
  expect(asked()).toHaveLength(8);
});

// ----------------------------------------------------------------------------- placing

describe("placing", () => {
  test("a new item gets the focus, and each kind its own value", async () => {
    vi.setSystemTime(new Date(2026, 0, 5, 23, 59));
    const { press, items } = await mount(openView());
    for (const name of Object.values(strings.items)) {
      await press(name);
      const labels = items().map((item) => item.getAttribute("aria-label"));
      expect(document.activeElement?.getAttribute("aria-label")).toBe(strings.itemOn(name, 1));
      expect(labels).toContain(strings.itemOn(name, 1));
    }
    expect(lastValues().placed.map(({ kind }) => kind)).toEqual([
      { text: { value: "", multiline: true } },
      { text: { value: "2026-01-05", multiline: false } },
      "check",
      "signature",
      "initials",
    ]);
  });

  test("a second item doesn't hide the first", async () => {
    const { press } = await mount(openView());
    await press(strings.items.check);
    await press(strings.items.check);
    const [first, second] = lastValues().placed.map(({ rect }) => rect);
    expect(first).toEqual({ x: 293, y: 393, width: 14, height: 14 });
    expect(second).toEqual({ x: 305, y: 405, width: 14, height: 14 });
  });

  test("it always fits on the page, and there is an end to moving it", async () => {
    const size = { width: 20, height: 20, rotation: 0 };
    const { press, items } = await mount(openView([], {}, { pages: [size] }));
    for (let time = 0; time < 3; time++) await press(strings.items.text);
    expect(items()).toHaveLength(3);
    for (const { rect } of lastValues().placed) {
      expect(rect).toEqual({ x: 0, y: 0, width: 20, height: 20 });
    }
  });

  test("after a deletion, the next one has the focus, and at the end the heading", async () => {
    const placed = [check(10, 10), check(10, 50), check(10, 90)];
    const { heading, items } = await mount(openView([], {}, { placed }));
    const [first, second, third] = items();
    second.focus();
    second.dispatchEvent(key("Delete"));
    await settle();
    expect(lastValues().placed).toEqual([placed[0], placed[2]]);
    expect(document.activeElement).toBe(third);
    third.dispatchEvent(key("Delete"));
    await settle();
    expect(document.activeElement).toBe(first);
    first.querySelector("button")!.focus();
    first.querySelector("button")!.click();
    await settle();
    expect(document.activeElement).toBe(heading);
  });

  test("an item that moves past another keeps the focus", async () => {
    const placed = [check(10, 10), check(10, 11), check(10, 12)];
    const { items } = await mount(openView([], {}, { placed }));
    const [first, second, third] = items();
    // Down past both, and up again: once the item itself moves in the page, and once
    // the others do.
    first.focus();
    for (const [name, order] of [
      ["ArrowDown", [second, third, first]],
      ["ArrowUp", [first, second, third]],
    ] as const) {
      first.dispatchEvent(key(name, { shiftKey: true }));
      await settle();
      expect(items()).toEqual(order);
      expect(document.activeElement).toBe(first);
    }
  });
});

// ------------------------------------------------------------------------------- saving

describe("saving", () => {
  const save = strings.toolbar.save;

  test("asks for a copy without a seal, after the last values", async () => {
    const answer = later<null>();
    answers.set_values = () => answer.promise;
    const { heard, field, press, root } = await mount(openView([textField("name")]));
    enter(field("name"), "Ada");
    await press(save);
    expect(commands()).toEqual(["set_values"]);
    answer.resolve(null);
    await settle();
    expect(commands()).toEqual(["set_values", "save_copy", "document"]);
    expect(calls("save_copy")).toEqual([{ document: 1, seal: false, passphrase: null }]);
    expect(heard.filter(([event]) => event !== "message")).toEqual([
      ["saving", true],
      ["saved"],
      ["saving", false],
    ]);
    expect(heard).toContainEqual(["message", strings.saved]);
    expect(root.textContent).toContain(strings.toolbar.saved);
  });

  test("the first copy of a document that was loaded again has all values", async () => {
    const view = openView([textField("name")], { "=name": textValue("Ada") }, { unsaved: true });
    const { press } = await mount(view, true);
    expect(commands()).toEqual([]);
    await press(save);
    expect(commands()).toEqual(["set_values", "save_copy", "document"]);
    expect(lastValues()).toEqual(view.values);
    // Only once.
    await press(save);
    expect(commands().slice(3)).toEqual(["save_copy", "document"]);
  });

  test("what was changed meanwhile stays unsaved", async () => {
    const view = openView([textField("name")]);
    answers.document = () => ({ ...view, unsaved: true });
    const { root, message, press } = await mount(view);
    await press(save);
    expect(message()).toBe(strings.savedNotAll);
    expect(root.textContent).toContain(strings.toolbar.unsaved);
  });

  test("a change during the question after a copy stays unsaved", async () => {
    const view = openView([textField("name")]);
    const answer = later<View>();
    answers.document = () => answer.promise;
    const { root, field, message, press } = await mount(view);
    await press(save);
    enter(field("name"), "Ada");
    answer.resolve({ ...view, unsaved: false });
    await settle();
    expect(message()).toBe(strings.savedNotAll);
    expect(root.textContent).toContain(strings.toolbar.unsaved);
  });

  test("without an answer after a copy, a change during it stays unsaved", async () => {
    const answer = later<string>();
    answers.save_copy = () => answer.promise;
    answers.document = refuse({ kind: "crashed" });
    const { root, field, message, press } = await mount(openView([textField("name")]));
    await press(save);
    enter(field("name"), "Ada");
    answer.resolve("saved");
    await settle();
    expect(message()).toBe(strings.savedNotAll);
    expect(root.textContent).toContain(strings.toolbar.unsaved);
  });

  test("a change that never reached the app stays unsaved after a copy", async () => {
    const answer = later<string>();
    answers.save_copy = () => answer.promise;
    const { root, field, message, press } = await mount(openView([textField("name")]));
    await press(save);
    answers.set_values = () => {
      throw "no answer from the app";
    };
    enter(field("name"), "Ada");
    answer.resolve("saved");
    await settle();
    // The app says that there is no unsaved work, because it doesn't know of any.
    expect(calls("document")).toHaveLength(1);
    expect(message()).toBe(strings.savedNotAll);
    expect(root.textContent).toContain(strings.toolbar.unsaved);
  });

  test("a cancelled dialog changes nothing", async () => {
    answers.save_copy = () => "cancelled";
    const { root, field, message, press } = await mount(openView([textField("name")]));
    enter(field("name"), "Ada");
    await press(save);
    expect(message()).toBe("");
    expect(root.textContent).toContain(strings.toolbar.unsaved);
  });

  test("while a copy is saved, a second one, opening and closing do nothing", async () => {
    const answer = later<string>();
    answers.save_copy = () => answer.promise;
    const { heard, press, field } = await mount(openView([textField("name")]));
    await press(save);
    for (const label of [save, strings.openPdf, strings.toolbar.close]) await press(label);
    expect(calls("save_copy")).toHaveLength(1);
    expect(heard.filter(([event]) => event === "press")).toEqual([]);
    // But the person can go on working.
    enter(field("name"), "Ada");
    await settle();
    expect(calls("set_values")).toHaveLength(1);
    answer.resolve("saved");
    await settle();
    await press(strings.openPdf);
    await press(strings.toolbar.close);
    expect(heard.filter(([event]) => event === "press")).toEqual([
      ["press", "open"],
      ["press", "close"],
    ]);
  });

  test("with an empty required field, it asks first", async () => {
    const fields = [
      textField("name", { required: true }),
      textField("fixed", { required: true, readOnly: true }),
    ];
    const { root, button, field, press } = await mount(openView(fields));
    expect(root.textContent).toContain(strings.requiredNote);
    await press(save);
    expect(commands()).toEqual([]);
    expect(document.activeElement?.textContent).toBe(strings.missing.question);

    await press(strings.missing.back);
    expect(root.textContent).not.toContain(strings.missing.question);
    expect(document.activeElement).toBe(field("name"));

    await press(save);
    await press(strings.missing.save);
    expect(calls("save_copy")).toHaveLength(1);
    expect(root.textContent).not.toContain(strings.missing.question);
    expect(document.activeElement).toBe(button(save));

    // It doesn't ask when there is nothing to ask.
    enter(field("name"), "Ada");
    await press(save);
    expect(calls("save_copy")).toHaveLength(2);
  });

  test("with a mark, nothing is saved", async () => {
    const field = textField("name", { unusable: true });
    const view = openView([field], { "=name": textValue("\u0001") });
    const { root, message, press, ...page } = await mount(view);
    expect(root.querySelector("[aria-invalid=true]")).toBe(page.field("name"));
    await press(save);
    expect(commands()).toEqual([]);
    expect(message()).toBe(strings.unusable);
    expect(document.activeElement).toBe(page.field("name"));
    enter(page.field("name"), "Ada");
    await settle();
    expect(root.querySelector("[aria-invalid]")).toBeNull();
    await press(save);
    expect(calls("save_copy")).toHaveLength(1);
  });

  test("`unusable` marks the field it names", async () => {
    answers.save_copy = refuse({ kind: "unusable", field: "=city" });
    const { field, message, press } = await mount(openView([textField("name"), textField("city")]));
    await press(save);
    expect(message()).toBe(strings.unusable);
    expect(field("city").getAttribute("aria-invalid")).toBe("true");
    expect(field("name").hasAttribute("aria-invalid")).toBe(false);
    expect(document.activeElement).toBe(field("city"));
  });

  test("`unusable` marks the item that had this place when the copy began", async () => {
    const answer = later<string>();
    answers.save_copy = () => answer.promise;
    // In the list, the last is not the lowest on the page.
    const placed = [check(10, 90), check(10, 10), check(10, 50)];
    const { items, message, press } = await mount(openView([], {}, { placed }));
    const [top, middle] = items();
    await press(save);
    // The person deletes one meanwhile.
    top.focus();
    top.dispatchEvent(key("Delete"));
    await settle();
    answer.reject({ kind: "unusable", placed: 2 });
    await settle();
    expect(message()).toBe(strings.unusable);
    expect(items().map((item) => item.classList.contains("unusable"))).toEqual([true, false]);
    expect(document.activeElement).toBe(middle);
  });

  test("`unusable` marks nothing that was changed since the copy began", async () => {
    const placed = [check(10, 10)];
    const { field, items, message, press } = await mount(
      openView([textField("name")], {}, { placed }),
    );
    let answer = later<string>();
    answers.save_copy = () => answer.promise;

    await press(save);
    enter(field("name") as HTMLInputElement, "shorter");
    answer.reject({ kind: "unusable", field: "=name" });
    await settle();
    expect(message()).toBe(strings.changedMeanwhile);
    expect(field("name").hasAttribute("aria-invalid")).toBe(false);

    answer = later<string>();
    await press(save);
    items()[0].dispatchEvent(key("ArrowDown"));
    await settle();
    answer.reject({ kind: "unusable", placed: 0 });
    await settle();
    expect(message()).toBe(strings.changedMeanwhile);
    expect(items()[0].classList.contains("unusable")).toBe(false);

    // Nothing is in the way of the next one.
    await press(save);
    expect(calls("save_copy")).toHaveLength(3);
  });

  test("`noImage` says what is missing, and leads there", async () => {
    const fields = [signatureField("first"), signatureField("second")];
    fields[1].bounds = { x: 50, y: 600, width: 200, height: 20 };
    const values = { "=second": { kind: "signature", value: true } as const };
    const initials: Placed = { ...check(10, 700), kind: "initials" };
    const { field, items, message, press } = await mount(
      openView(fields, values, { placed: [initials] }),
    );
    answers.save_copy = refuse({ kind: "noImage", which: "signature" });
    await press(save);
    expect(message()).toBe(strings.noImage.signature);
    expect(document.activeElement).toBe(field(strings.signField("second")));
    answers.save_copy = refuse({ kind: "noImage", which: "initials" });
    await press(save);
    expect(message()).toBe(strings.noImage.initials);
    expect(document.activeElement).toBe(items()[0]);
  });

  test.each([
    [{ kind: "refused" }, strings.refused],
    [{ kind: "noDocument" }, strings.saveErrors.noDocument],
    [{ kind: "saving" }, strings.saveErrors.saving],
    [{ kind: "tooLarge" }, strings.saveErrors.tooLarge],
    [{ kind: "tooComplex" }, strings.saveErrors.tooComplex],
    [{ kind: "crashed" }, strings.saveErrors.crashed],
    [{ kind: "isOriginal" }, strings.saveErrors.isOriginal],
    [{ kind: "unwritable" }, strings.saveErrors.unwritable],
    // Neither comes without a seal.
    [{ kind: "badSeal" }, strings.saveErrors.other],
    [{ kind: "sealKey", error: { kind: "io" } }, strings.saveErrors.other],
  ])("%j has its text, and the next copy can be made", async (error, text) => {
    answers.save_copy = refuse(error);
    const { heard, message, press } = await mount(openView([textField("name")]));
    await press(save);
    expect(message()).toBe(text);
    expect(heard[heard.length - 1]).toEqual(["saving", false]);
    expect(commands()).toEqual(["save_copy"]);
    answers.save_copy = () => "saved";
    await press(save);
    expect(message()).toBe(strings.saved);
  });

  test("an error without a kind is logged without its text", async () => {
    answers.save_copy = () => {
      throw "private";
    };
    const { message, press } = await mount(openView());
    await press(save);
    expect(message()).toBe(strings.saveErrors.other);
    expect(calls("page_error")).toHaveLength(1);
    expect(JSON.stringify(invoke.mock.calls)).not.toContain("private");
  });

  test("while values are refused, nothing is saved", async () => {
    answers.set_values = refuse({ kind: "refused" });
    const { field, fieldset, message, press, trouble } = await mount(openView([textField("name")]));
    enter(field("name"), "Ada");
    await settle();
    expect(trouble()).toBe("refused");
    expect(fieldset.disabled).toBe(false);
    await press(save);
    expect(message()).toBe(strings.refused);
    expect(calls("save_copy")).toHaveLength(0);

    answers.set_values = () => null;
    enter(field("name"), "Eve");
    await settle();
    expect(trouble()).toBeUndefined();
    await press(save);
    expect(calls("save_copy")).toHaveLength(1);
  });
});

// ------------------------------------------------------------------------------ locking

describe("locking", () => {
  test("after `updating`, everything is locked until the values are accepted", async () => {
    state = { state: "installing" };
    answers.set_values = refuse({ kind: "updating" });
    const view = openView([textField("name")], {}, { placed: [check(10, 300)] });
    const { root, heading, field, fieldset, items, press, trouble } = await mount(view);
    field("name").focus();
    enter(field("name"), "Ada");
    await settle();
    expect(trouble()).toBe("updating");
    expect(fieldset.disabled).toBe(true);
    // A locked input can't have the focus.
    expect(document.activeElement).toBe(heading);
    expect(items()[0].getAttribute("aria-disabled")).toBe("true");
    items()[0].dispatchEvent(key("ArrowDown"));
    await vi.advanceTimersByTimeAsync(2000);
    expect(calls("set_values")).toHaveLength(1);

    // The update has failed. Still locked until the app has the values.
    state = { state: "failed", error: { kind: "installFailed" } };
    const answer = later<null>();
    answers.set_values = () => answer.promise;
    await vi.advanceTimersByTimeAsync(1000);
    expect(calls("set_values")).toHaveLength(2);
    // Nor has the key moved the item, which would come with these values.
    expect(lastValues().placed).toEqual([check(10, 300)]);
    expect(fieldset.disabled).toBe(true);
    answer.resolve(null);
    await settle();
    expect(fieldset.disabled).toBe(false);
    expect(trouble()).toBeUndefined();
    expect(field("name").value).toBe("Ada");
    expect(document.activeElement).toBe(field("name"));
    expect(root.textContent).toContain(strings.toolbar.unsaved);
    await press(strings.toolbar.save);
    expect(calls("save_copy")).toHaveLength(1);
  });

  test("while it is locked by an update, nothing is saved or placed", async () => {
    state = { state: "installing" };
    answers.save_copy = refuse({ kind: "updating" });
    const { fieldset, items, press, trouble } = await mount(openView());
    await press(strings.toolbar.save);
    expect(trouble()).toBe("updating");
    expect(fieldset.disabled).toBe(true);
    await press(strings.toolbar.save);
    await press(strings.items.check);
    expect(calls("save_copy")).toHaveLength(1);
    expect(items()).toEqual([]);
    expect(calls("set_values")).toEqual([]);

    state = { state: "idle" };
    await vi.advanceTimersByTimeAsync(1000);
    expect(calls("set_values")).toHaveLength(1);
    expect(fieldset.disabled).toBe(false);
  });

  test("while the parent is busy, everything is locked, and the focus comes back", async () => {
    const view = openView([textField("name")], {}, { placed: [check(10, 300)] });
    const { state, heading, button, field, fieldset, items } = await mount(view);
    // An input, an item that stays where it is, and a button of the toolbar.
    const places: [HTMLElement, HTMLElement][] = [
      [field("name"), heading],
      [items()[0], items()[0]],
      [button(strings.toolbar.close), button(strings.toolbar.close)],
    ];
    for (const [place, meanwhile] of places) {
      place.focus();
      state.busy = true;
      await settle();
      expect(fieldset.disabled).toBe(true);
      expect(items()[0].getAttribute("aria-disabled")).toBe("true");
      expect(document.activeElement).toBe(meanwhile);
      state.busy = false;
      await settle();
      expect(fieldset.disabled).toBe(false);
      expect(document.activeElement).toBe(place);
    }
    expect(commands()).toEqual([]);
  });

  test("the focus isn't taken from somewhere else", async () => {
    const { state, field } = await mount(openView([textField("name")]));
    const outside = document.createElement("button");
    document.body.append(outside);
    field("name").focus();
    state.busy = true;
    await settle();
    outside.focus();
    state.busy = false;
    await settle();
    expect(document.activeElement).toBe(outside);
  });
});
