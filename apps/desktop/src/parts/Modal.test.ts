import { afterEach, expect, test, vi } from "vitest";
import { createApp, h, ref, watch, type VNodeChild } from "vue";
import Modal, { hasShowModal, openDialogs, waitingNote } from "./Modal.vue";

const prototype = HTMLDialogElement.prototype;
const own = Object.getOwnPropertyDescriptor(prototype, "showModal");
let unmount = () => {};

afterEach(() => {
  unmount();
  unmount = () => {};
  document.body.replaceChildren();
  waitingNote.value = "";
  vi.restoreAllMocks();
  if (own) Object.defineProperty(prototype, "showModal", own);
  else Reflect.deleteProperty(prototype, "showModal");
});

// As in the web view of macOS 12.
function takeAwayShowModal() {
  Object.defineProperty(prototype, "showModal", { value: undefined, configurable: true });
}

// Lets everything run that is waiting.
function settle() {
  return new Promise((resolve) => setTimeout(resolve));
}

function mount(render: () => VNodeChild, setup = () => {}) {
  const root = document.createElement("div");
  document.body.append(root);
  const app = createApp({ setup, render });
  app.mount(root);
  unmount = () => app.unmount();
  return root;
}

// A page with a button that opens a dialog.
function page(props: { urgent?: boolean } = {}, inDialog: () => VNodeChild = () => "Text") {
  const isOpen = ref(false);
  const onClose = vi.fn(() => {
    isOpen.value = false;
  });
  const root = mount(() => [
    h("button", { onClick: () => (isOpen.value = true) }, "Open"),
    isOpen.value ? h(Modal, { title: "A title", onClose, ...props }, { default: inDialog }) : null,
  ]);
  const button = root.querySelector("button")!;
  const open = async () => {
    button.focus();
    button.click();
    await settle();
    return root.querySelector("dialog")!;
  };
  return { root, button, isOpen, onClose, open };
}

function escape() {
  return new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
}

test("is modal, has a name, takes the focus and gives it back", async () => {
  const show = vi.spyOn(prototype, "showModal");
  const { root, button, open } = page();
  const dialog = await open();
  expect(show).toHaveBeenCalledTimes(1);
  expect(dialog.getAttribute("role")).toBe("dialog");
  const name = document.getElementById(dialog.getAttribute("aria-labelledby")!);
  expect(name?.textContent).toBe("A title");
  expect(document.activeElement).toBe(name);

  // What a browser does at Escape.
  const cancel = new Event("cancel", { cancelable: true });
  dialog.dispatchEvent(cancel);
  await settle();
  expect(cancel.defaultPrevented).toBe(true);
  expect(root.querySelector("dialog")).toBeNull();
  expect(document.activeElement).toBe(button);
});

test("the focus goes to what asks for it, and an urgent text is read out", async () => {
  const { root, open } = page({ urgent: true }, () => [
    h("p", "Text"),
    h("button", { id: "other" }),
    h("button", { id: "wanted", autofocus: "" }),
  ]);
  const dialog = await open();
  expect(document.activeElement).toBe(root.querySelector("#wanted"));
  expect(dialog.getAttribute("role")).toBe("alertdialog");
  const text = document.getElementById(dialog.getAttribute("aria-describedby")!);
  expect(text?.textContent).toContain("Text");
});

test("one that the browser closed by itself comes back while it is needed", async () => {
  const onClose = vi.fn();
  const root = mount(() => h(Modal, { title: "A title", onClose }));
  const dialog = root.querySelector("dialog")!;
  dialog.close();
  await settle();
  expect(onClose).toHaveBeenCalledTimes(1);
  expect(dialog.open).toBe(true);
});

test("counts the dialogs that are open", async () => {
  const { isOpen, open } = page();
  expect(openDialogs.value).toBe(0);
  await open();
  expect(openDialogs.value).toBe(1);
  isOpen.value = false;
  await settle();
  expect(openDialogs.value).toBe(0);
});

test("without `showModal`, it is shown all the same, and Escape works", async () => {
  expect(hasShowModal()).toBe(true);
  takeAwayShowModal();
  expect(hasShowModal()).toBe(false);
  const { button, onClose, open } = page();
  const dialog = await open();
  expect(dialog.hasAttribute("open")).toBe(true);
  expect(dialog.contains(document.activeElement)).toBe(true);
  dialog.querySelector("h2")!.dispatchEvent(escape());
  await settle();
  expect(onClose).toHaveBeenCalledTimes(1);
  expect(document.activeElement).toBe(button);
});

test("with `showModal`, the key alone does nothing, because the browser says it", async () => {
  const { onClose, open } = page();
  const dialog = await open();
  dialog.querySelector("h2")!.dispatchEvent(escape());
  await settle();
  expect(onClose).not.toHaveBeenCalled();
});

// The key, where the focus is. True if the page has moved the focus itself.
function tab(shiftKey = false) {
  const keys = { key: "Tab", shiftKey, bubbles: true, cancelable: true };
  const event = new KeyboardEvent("keydown", keys);
  document.activeElement!.dispatchEvent(event);
  return event.defaultPrevented;
}

const inside = () => [
  h("button", { id: "off-1", disabled: true }),
  h("button", { id: "first" }),
  h("input", { id: "between" }),
  h("button", { id: "last" }),
  // None of these can have the focus.
  h("fieldset", { disabled: true }, [h("button", { id: "off-2" })]),
  h("div", { hidden: true }, [h("button", { id: "off-3" })]),
];

test("without `showModal`, Tab stays in the dialog", async () => {
  takeAwayShowModal();
  const { root, button, open } = page({}, inside);
  const dialog = await open();
  const at = (id: string) => dialog.querySelector<HTMLElement>(id)!;
  // From the heading, which has the focus first.
  expect(document.activeElement).toBe(at("h2"));
  expect(tab()).toBe(false);
  expect(tab(true)).toBe(true);
  expect(document.activeElement).toBe(at("#last"));
  expect(tab()).toBe(true);
  expect(document.activeElement).toBe(at("#first"));
  expect(tab(true)).toBe(true);
  expect(document.activeElement).toBe(at("#last"));

  // Between them, the browser does it.
  expect(tab(true)).toBe(false);
  at("#first").focus();
  expect(tab()).toBe(false);
  at("#between").focus();
  expect([tab(), tab(true)]).toEqual([false, false]);
  expect(document.activeElement).toBe(at("#between"));

  // From outside, and from nowhere.
  button.focus();
  expect(tab()).toBe(true);
  expect(document.activeElement).toBe(at("#first"));
  at("#first").blur();
  expect(root.contains(document.activeElement)).toBe(false);
  expect(tab(true)).toBe(true);
  expect(document.activeElement).toBe(at("#first"));
});

test("without `showModal`, Tab stays on the heading if there is nothing else", async () => {
  takeAwayShowModal();
  const { open } = page();
  const dialog = await open();
  expect([tab(), tab(true)]).toEqual([true, true]);
  expect(document.activeElement).toBe(dialog.querySelector("h2"));
});

test("without `showModal`, a click outside presses no button and turns no switch", async () => {
  takeAwayShowModal();
  const isOpen = ref(false);
  const [onOutside, onInside, onChange] = [vi.fn(), vi.fn(), vi.fn()];
  const root = mount(() => [
    h("button", { id: "outside", onClickCapture: onOutside, onClick: onOutside }),
    h("input", { type: "checkbox", onChange }),
    isOpen.value
      ? h(Modal, { title: "A title" }, () => h("button", { id: "inside", onClick: onInside }))
      : null,
  ]);
  const outside = root.querySelector<HTMLElement>("#outside")!;
  const box = root.querySelector("input")!;
  isOpen.value = true;
  await settle();
  outside.click();
  box.click();
  expect(onOutside).not.toHaveBeenCalled();
  expect(onChange).not.toHaveBeenCalled();
  expect(box.checked).toBe(false);
  root.querySelector<HTMLElement>("#inside")!.click();
  expect(onInside).toHaveBeenCalledTimes(1);

  isOpen.value = false;
  await settle();
  outside.click();
  box.click();
  expect(onOutside).toHaveBeenCalled();
  expect(onChange).toHaveBeenCalledTimes(1);
  expect(box.checked).toBe(true);
  outside.focus();
  expect(tab()).toBe(false);
});

test("without `showModal`, only the last of two dialogs can be used, and then the other", async () => {
  takeAwayShowModal();
  const shown = ref<string[]>([]);
  const pressed: string[] = [];
  const press = (name: string) => h("button", { id: name, onClick: () => pressed.push(name) });
  const dialog = (name: string) =>
    shown.value.includes(name) ? h(Modal, { key: name, title: name }, () => press(name)) : null;
  const root = mount(() => [press("page"), dialog("one"), dialog("two")]);
  const click = () => {
    pressed.length = 0;
    for (const button of root.querySelectorAll("button")) button.click();
    return [...pressed];
  };
  // The one that was opened last comes first in the page.
  for (const [now, expected] of [
    [["two"], ["two"]],
    [["two", "one"], ["one"]],
    [["two"], ["two"]],
    [[], ["page"]],
  ]) {
    shown.value = now;
    await settle();
    expect(click()).toEqual(expected);
    root.querySelector<HTMLElement>("#page")!.focus();
    expect(tab()).toBe(now.length > 0);
    expect(document.activeElement?.id).toBe(expected[0]);
  }
});

test("with `showModal`, the clicks and Tab are left to the browser", async () => {
  const onClick = vi.fn();
  const root = mount(() => [
    h("button", { onClick }),
    h(Modal, { title: "A title" }, () => h("button", { id: "inside" })),
  ]);
  const button = root.querySelector("button")!;
  root.querySelector<HTMLElement>("#inside")!.focus();
  expect([tab(), tab(true)]).toEqual([false, false]);
  button.focus();
  expect(tab()).toBe(false);
  expect(document.activeElement).toBe(button);
  button.click();
  expect(onClick).toHaveBeenCalledTimes(1);
});

test("the focus goes back to what is disabled until the dialog is closed", async () => {
  takeAwayShowModal();
  const isOpen = ref(false);
  // As the page behind a dialog, and one step late.
  const isLocked = ref(false);
  const root = mount(
    () => [
      h("button", { disabled: isLocked.value }, "Open"),
      isOpen.value ? h(Modal, { title: "A title" }) : null,
    ],
    () => {
      watch(openDialogs, (count) => (isLocked.value = count > 0), { flush: "post" });
    },
  );
  const button = root.querySelector("button")!;
  button.focus();
  isOpen.value = true;
  await settle();
  expect(button.disabled).toBe(true);
  expect(document.activeElement).toBe(root.querySelector("h2"));
  isOpen.value = false;
  await settle();
  expect(button.disabled).toBe(false);
  expect(document.activeElement).toBe(button);
});

// The new one can come before or after the old one in the template.
test.each([
  ["first", "second"],
  ["second", "first"],
])("the focus goes back over a change from the %s to the %s", async (from, to) => {
  const shown = ref("");
  const dialog = (name: string) =>
    shown.value === name ? h(Modal, { key: name, title: name }) : null;
  const root = mount(() => [h("button", "Open"), dialog("first"), dialog("second")]);
  const button = root.querySelector("button")!;
  button.focus();
  shown.value = from;
  await settle();
  shown.value = to;
  await settle();
  expect(openDialogs.value).toBe(1);
  expect(root.querySelector("dialog")!.contains(document.activeElement)).toBe(true);
  expect(document.activeElement?.textContent).toBe(to);
  shown.value = "";
  await settle();
  expect(document.activeElement).toBe(button);

  // That was for these two only.
  const other = document.createElement("button");
  root.append(other);
  other.focus();
  shown.value = from;
  await settle();
  shown.value = "";
  await settle();
  expect(document.activeElement).toBe(other);
});

test("says that something waits, in an element that is there before", async () => {
  const { open } = page();
  const dialog = await open();
  const status = dialog.querySelector("[role=status]")!;
  expect(status.textContent).toBe("");
  waitingNote.value = "Something waits.";
  await settle();
  expect(dialog.querySelector("[role=status]")).toBe(status);
  expect(status.textContent).toBe("Something waits.");
});
