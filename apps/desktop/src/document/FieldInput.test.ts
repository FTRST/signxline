import { afterEach, describe, expect, test, vi } from "vitest";
import { createApp, h, nextTick, shallowReactive } from "vue";
import type { DocumentField, FieldValue } from "../api";
import { strings } from "../strings";
import {
  checkBox,
  choice,
  enter,
  radio,
  signatureField,
  textField,
  textValue,
} from "../test/document";
import FieldInput from "./FieldInput.vue";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

let unmount = () => {};
afterEach(() => {
  unmount();
  unmount = () => {};
  document.body.replaceChildren();
});

// Shows the places of a field, and keeps what they change, as the page does.
function mount(
  places: DocumentField | DocumentField[],
  value: FieldValue,
  unusable = false,
  picture?: ImageBitmap,
  // For each of the places.
  repeats: number[] = [],
) {
  const fields = Array.isArray(places) ? places : [places];
  const state = shallowReactive({ value, unusable, picture });
  const changes: FieldValue[] = [];
  const onChange = (next: FieldValue) => {
    changes.push(next);
    Object.assign(state, { value: next, unusable: false });
  };
  const root = document.createElement("div");
  document.body.append(root);
  const app = createApp({
    render: () =>
      fields.map((field, index) =>
        h(FieldInput, { field, group: 7, repeat: repeats[index], ...state, onChange }),
      ),
  });
  app.mount(root);
  unmount = () => app.unmount();
  const all = <T extends HTMLElement>(selector: string) => [...root.querySelectorAll<T>(selector)];
  const one = <T extends HTMLElement>(selector: string) => all<T>(selector)[0];
  return { root, state, changes, all, one };
}

describe("each kind", () => {
  test("text", async () => {
    const { one, changes } = mount(textField("name", { maxLength: 5 }), textValue("Ada"));
    const input = one<HTMLInputElement>("input");
    expect(input.type).toBe("text");
    expect(input.value).toBe("Ada");
    expect(input.getAttribute("aria-label")).toBe("name");
    expect(input.getAttribute("maxlength")).toBe("5");
    expect(input.getAttribute("autocomplete")).toBe("off");
    expect(input.getAttribute("spellcheck")).toBe("false");
    enter(input, "Eve");
    await nextTick();
    expect(changes).toEqual([textValue("Eve")]);
    expect(input.value).toBe("Eve");
  });

  test("text with several lines", () => {
    const { one, changes } = mount(textField("notes", { multiline: true }), textValue("a\nb"));
    const input = one<HTMLTextAreaElement>("textarea");
    expect(input.value).toBe("a\nb");
    expect(input.hasAttribute("maxlength")).toBe(false);
    enter(input, "a\nb\nc");
    expect(changes).toEqual([textValue("a\nb\nc")]);
  });

  test("check boxes of one group", async () => {
    const places = [checkBox("agree"), checkBox("agree", { onState: "No" })];
    const { all, changes } = mount(places, { kind: "button", value: "Yes" });
    const [yes, no] = all<HTMLInputElement>("input[type=checkbox]");
    expect([yes.checked, no.checked]).toEqual([true, false]);
    no.click();
    await nextTick();
    expect([yes.checked, no.checked]).toEqual([false, true]);
    no.click();
    await nextTick();
    expect([yes.checked, no.checked]).toEqual([false, false]);
    expect(changes).toEqual([
      { kind: "button", value: "No" },
      { kind: "button", value: null },
    ]);
  });

  test("radio buttons", async () => {
    const places = [radio("size", "S"), radio("size", "L")];
    const { all, changes } = mount(places, { kind: "button", value: "S" });
    const [small, large] = all<HTMLInputElement>("input[type=radio]");
    // The browser sees one group, by a name without content.
    expect(small.name).toBe("group-7");
    expect(large.name).toBe(small.name);
    expect(small.getAttribute("aria-label")).toBe(strings.radio("size", "S"));
    expect([small.checked, large.checked]).toEqual([true, false]);
    large.click();
    await nextTick();
    expect([small.checked, large.checked]).toEqual([false, true]);
    expect(changes).toEqual([{ kind: "button", value: "L" }]);
  });

  test("radio buttons with the same state are on together", async () => {
    const places = [radio("size", "S"), radio("size", "L"), radio("size", "S")];
    const { all, changes } = mount(places, { kind: "button", value: "S" }, false, undefined, [
      0, 0, 1,
    ]);
    const buttons = all<HTMLInputElement>("input[type=radio]");
    const checked = () => buttons.map((button) => button.checked);
    expect(checked()).toEqual([true, false, true]);
    for (const [index, expected] of [
      [1, [false, true, false]],
      [2, [true, false, true]],
      [1, [false, true, false]],
      [0, [true, false, true]],
    ] as const) {
      buttons[index].click();
      await nextTick();
      expect(checked()).toEqual(expected);
    }
    expect(changes.map(({ value }) => value)).toEqual(["L", "S", "L", "S"]);
  });

  test("choice", async () => {
    const { one, all, changes } = mount(choice("colour"), { kind: "choice", value: "g" });
    const select = one<HTMLSelectElement>("select");
    const labels = all<HTMLOptionElement>("option").map((option) => option.textContent?.trim());
    expect(labels).toEqual([strings.noChoice, "Red", "Green"]);
    expect(select.value).toBe("1");
    for (const value of ["0", ""]) {
      select.value = value;
      select.dispatchEvent(new Event("change", { bubbles: true }));
      await nextTick();
      expect(select.value).toBe(value);
    }
    expect(changes).toEqual([
      { kind: "choice", value: "r" },
      { kind: "choice", value: null },
    ]);
  });

  test("a choice that isn't one of the options is shown", () => {
    const { one, all, changes } = mount(choice("colour"), { kind: "choice", value: "Blue" });
    const options = all<HTMLOptionElement>("option");
    const select = one<HTMLSelectElement>("select");
    expect(options).toHaveLength(4);
    expect(options[3].textContent?.trim()).toBe("Blue");
    expect(select.value).toBe(options[3].value);
    select.dispatchEvent(new Event("change", { bubbles: true }));
    expect(changes).toEqual([]);
  });

  test("a multiple selection says that it keeps the first value", async () => {
    const field = choice("colour", { multiSelect: true });
    const { root, one } = mount(field, { kind: "choice", value: "r" });
    const select = one("select");
    expect(select.getAttribute("aria-description")).toBe(strings.firstValueOnly);
    expect(root.textContent).not.toContain(strings.firstValueOnly);
    select.focus();
    await nextTick();
    expect(root.textContent).toContain(strings.firstValueOnly);
    select.blur();
    await nextTick();
    expect(root.textContent).not.toContain(strings.firstValueOnly);
  });

  test("signature", async () => {
    const { one, changes } = mount(signatureField("sign"), { kind: "signature", value: false });
    const button = one<HTMLButtonElement>("button");
    expect(button.getAttribute("aria-label")).toBe(strings.signField("sign"));
    expect(button.getAttribute("aria-pressed")).toBe("false");
    button.click();
    await nextTick();
    expect(button.getAttribute("aria-pressed")).toBe("true");
    button.click();
    expect(changes).toEqual([
      { kind: "signature", value: true },
      { kind: "signature", value: false },
    ]);
  });
});

describe("the image of the signature", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });
  const bitmap = (width: number) => ({ width, height: 20 }) as unknown as ImageBitmap;

  test("is drawn in the place of the word where the field is on", async () => {
    const drawImage = vi.fn();
    const getContext = vi.spyOn(HTMLCanvasElement.prototype, "getContext");
    getContext.mockReturnValue({ drawImage } as unknown as null);
    const picture = bitmap(40);
    const off = { kind: "signature", value: false } as const;
    const { root, state, one } = mount(signatureField("sign"), off, false, picture);
    const button = one("button");
    expect(root.querySelector("canvas")).toBeNull();
    expect(button.textContent?.trim()).toBe(strings.signHere);
    button.click();
    await nextTick();
    const canvas = one<HTMLCanvasElement>("canvas");
    expect(canvas.getAttribute("aria-hidden")).toBe("true");
    expect(drawImage).toHaveBeenLastCalledWith(picture, 0, 0);
    expect(canvas.width).toBe(40);
    expect(button.textContent?.trim()).toBe("");
    // A screen reader hears the same as before.
    expect(button.getAttribute("aria-label")).toBe(strings.signField("sign"));

    const newer = bitmap(60);
    state.picture = newer;
    await nextTick();
    expect(drawImage).toHaveBeenLastCalledWith(newer, 0, 0);
    expect(canvas.width).toBe(60);
    button.click();
    await nextTick();
    expect(root.querySelector("canvas")).toBeNull();
  });

  test("without it, a field that is on has the word", () => {
    const { root, one } = mount(signatureField("sign"), { kind: "signature", value: true });
    expect(root.querySelector("canvas")).toBeNull();
    expect(one("button").textContent).toContain(strings.signHere);
    expect(one("button").textContent).toContain(strings.checked);
  });
});

test.each([
  ["=name", "name"],
  ["==a", "=a"],
  ["=#2", "#2"],
  ["#2", strings.unnamedField(3)],
])("the label of %s", (group, label) => {
  const { one } = mount(textField("", { group }), textValue(""));
  expect(one("input").getAttribute("aria-label")).toBe(label);
});

describe("a read-only field", () => {
  test("can't be changed", () => {
    const fixed = { readOnly: true, required: true };
    const fields: [DocumentField, FieldValue][] = [
      [textField("a", fixed), textValue("Ada")],
      [textField("a", { ...fixed, multiline: true }), textValue("Ada")],
      [checkBox("a", fixed), { kind: "button", value: "Yes" }],
      [{ ...radio("a", "S"), ...fixed }, { kind: "button", value: "S" }],
      [choice("a", fixed), { kind: "choice", value: "r" }],
      [{ ...signatureField("a"), ...fixed }, { kind: "signature", value: false }],
    ];
    for (const [field, value] of fields) {
      const { root, one, changes } = mount(field, value);
      const input = one<HTMLInputElement>("input, textarea, select, button");
      expect(input.disabled || input.hasAttribute("readonly")).toBe(true);
      expect(root.querySelector(".fixed")).not.toBeNull();
      // Nobody can fill it in.
      expect(root.querySelector("[required], .required")).toBeNull();
      input.click();
      for (const type of ["input", "change"]) {
        input.dispatchEvent(new Event(type, { bubbles: true }));
      }
      expect(changes).toEqual([]);
      unmount();
    }
    unmount = () => {};
  });
});

test("a required field has a mark", () => {
  const { root, one } = mount(textField("a", { required: true }), textValue(""));
  expect(one("input").hasAttribute("required")).toBe(true);
  expect(root.querySelector(".required")?.textContent?.trim()).toBe(strings.requiredMark);
});

test("a list says too that its value can mean several options", () => {
  // As the app names them. It is shown, but it is none of the options.
  const { one } = mount(choice("a"), { kind: "choice", value: "Red / Green?" }, true);
  const select = one<HTMLSelectElement>("select");
  expect(select.getAttribute("aria-description")).toBe(strings.unusableChoiceHint);
  expect(select.selectedOptions[0].textContent).toBe("Red / Green?");
});

test("the mark of a value that can't be drawn goes with a change", async () => {
  const { root, one } = mount(textField("a"), textValue("\u0001"), true);
  const input = one<HTMLInputElement>("input");
  expect(input.getAttribute("aria-invalid")).toBe("true");
  expect(input.getAttribute("aria-description")).toBe(strings.unusableHint);
  expect(root.querySelector(".invalid")?.textContent?.trim()).toBe(strings.unusableMark);
  enter(input, "b");
  await nextTick();
  expect(input.hasAttribute("aria-invalid")).toBe(false);
  expect(root.querySelector(".invalid")).toBeNull();
});
