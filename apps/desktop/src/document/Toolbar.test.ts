import { afterEach, expect, test, vi } from "vitest";
import { createApp, h, nextTick, shallowReactive } from "vue";
import { strings } from "../strings";
import Toolbar from "./Toolbar.vue";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

let unmount = () => {};
afterEach(() => {
  unmount();
  unmount = () => {};
  document.body.replaceChildren();
});

const actions = [strings.openPdf, strings.toolbar.save, strings.toolbar.close];
const items = Object.values(strings.items);

function mount() {
  const state = shallowReactive({ unsaved: false, saving: false, locked: false });
  const emitted: string[] = [];
  const root = document.createElement("div");
  document.body.append(root);
  const app = createApp({
    render: () =>
      h(Toolbar, {
        ...state,
        onPress: (action: string) => emitted.push(action),
        onPlace: (item: string) => emitted.push(item),
      }),
  });
  app.mount(root);
  unmount = () => app.unmount();
  const buttons = () => [...root.querySelectorAll("button")];
  const pressAll = () => {
    emitted.length = 0;
    for (const button of buttons()) button.click();
    return emitted;
  };
  // The labels of the buttons that do nothing.
  const held = () =>
    buttons()
      .filter((button) => button.getAttribute("aria-disabled") === "true")
      .map((button) => button.textContent?.trim());
  return { root, state, buttons, pressAll, held };
}

test("has all actions and items, and only says what was pressed", () => {
  const { buttons, pressAll, held } = mount();
  expect(buttons().map((button) => button.textContent?.trim())).toEqual([...actions, ...items]);
  expect(pressAll()).toEqual([
    ...["open", "save", "close"],
    ...["text", "date", "check", "signature", "initials"],
  ]);
  expect(held()).toEqual([]);
});

test("while a copy is saved, items can still be placed", async () => {
  const { state, pressAll, held } = mount();
  state.saving = true;
  await nextTick();
  expect(held()).toEqual(actions);
  expect(pressAll()).toEqual(["text", "date", "check", "signature", "initials"]);
});

test("while the document is locked, nothing works, and the focus stays", async () => {
  const { state, buttons, pressAll, held } = mount();
  buttons()[1].focus();
  state.locked = true;
  await nextTick();
  expect(held()).toEqual([...actions, ...items]);
  expect(pressAll()).toEqual([]);
  expect(document.activeElement).toBe(buttons()[1]);
});

test("says whether there is unsaved work", async () => {
  const { root, state } = mount();
  expect(root.textContent).toContain(strings.toolbar.saved);
  state.unsaved = true;
  await nextTick();
  expect(root.textContent).toContain(strings.toolbar.unsaved);
  expect(root.textContent).not.toContain(strings.toolbar.saved);
});
