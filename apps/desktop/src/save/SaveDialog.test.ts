import { afterEach, expect, test, vi } from "vitest";
import { createApp, h, nextTick, shallowReactive } from "vue";
import type { KeyError } from "../api";
import type { KeyState } from "../settings/SealKey.vue";
import { strings } from "../strings";
import { enter } from "../test/document";
import SaveDialog from "./SaveDialog.vue";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

const KNOWN: KeyState = {
  state: "known",
  info: { subject: "Ada", issuer: "Ada", notAfter: "2031-01-15T12:00:00Z", selfSigned: true },
};
const PASSPHRASE = "correct horse";
const texts = strings.saveDialog;

let unmount = () => {};
afterEach(() => {
  unmount();
  unmount = () => {};
  document.body.replaceChildren();
});

// Lets everything run that is waiting.
function settle() {
  return new Promise((resolve) => setTimeout(resolve));
}

function mount(sealKey: KeyState = KNOWN) {
  const state = shallowReactive<{
    sealKey: KeyState;
    saving: boolean;
    error: KeyError["kind"] | undefined;
  }>({ sealKey, saving: false, error: undefined });
  const saved: [boolean, string | null][] = [];
  const onClose = vi.fn();
  const root = document.createElement("div");
  document.body.append(root);
  const app = createApp({
    render: () =>
      h(SaveDialog, {
        ...state,
        onSave: (seal: boolean, passphrase: string | null) => saved.push([seal, passphrase]),
        onClose,
      }),
  });
  app.mount(root);
  unmount = () => app.unmount();
  const button = (label: string) =>
    [...root.querySelectorAll("button")].find((it) => it.textContent?.trim() === label)!;
  return {
    root,
    state,
    saved,
    onClose,
    dialog: root.querySelector("dialog")!,
    alert: root.querySelector("[role=alert]")!,
    save: button(texts.save),
    cancel: button(strings.dialog.cancel),
    box: () => root.querySelector<HTMLInputElement>("input[type=checkbox]")!,
    input: () => root.querySelector<HTMLInputElement>("input[type=password]")!,
  };
}

test.each<[string, KeyState]>([
  ["known", KNOWN],
  ["unusable", { state: "unusable" }],
])("with a key that is %s, the passphrase is sent once and cleared", async (_name, sealKey) => {
  const { root, saved, save, box, input } = mount(sealKey);
  expect(box().checked).toBe(true);
  expect(input().getAttribute("autocomplete")).toBe("off");
  expect(root.textContent).toContain(texts.clock);
  enter(input(), PASSPHRASE);
  save.click();
  // In the same step.
  expect(saved).toEqual([[true, PASSPHRASE]]);
  expect(input().value).toBe("");
  save.click();
  await settle();
  expect(saved).toEqual([[true, PASSPHRASE]]);
  expect(input().value).toBe("");
  expect(root.innerHTML).not.toContain(PASSPHRASE);
});

test("says whose key it is, or that it can't say so", async () => {
  const { root, state } = mount();
  expect(root.textContent).toContain(texts.key("Ada"));
  expect(root.textContent).not.toContain(texts.keyUnusable);
  state.sealKey = { state: "unusable" };
  await settle();
  expect(root.textContent).toContain(texts.keyUnusable);
});

test("without a passphrase nothing is sent, and that is said each time", async () => {
  const { saved, save, alert, input } = mount();
  save.click();
  await settle();
  expect(saved).toEqual([]);
  expect(alert.textContent).toBe(texts.passphraseMissing);
  expect(document.activeElement).toBe(input());

  // Empty in between, or it wouldn't be announced.
  save.click();
  await nextTick();
  expect(alert.textContent).toBe("");
  await settle();
  expect(alert.textContent).toBe(texts.passphraseMissing);

  enter(input(), PASSPHRASE);
  await settle();
  expect(alert.textContent).toBe("");
});

test("without the seal, no passphrase is sent, whatever was typed", async () => {
  const { root, saved, save, box, input } = mount();
  enter(input(), PASSPHRASE);
  box().click();
  await settle();
  expect(input()).toBeNull();
  expect(root.textContent).not.toContain(texts.clock);
  save.click();
  save.click();
  expect(saved).toEqual([[false, null]]);
  // Nor does it come back.
  box().click();
  await settle();
  expect(input().value).toBe("");
});

test.each<[string, (page: ReturnType<typeof mount>) => void]>([
  [
    "the dialog goes",
    () => {
      unmount();
      unmount = () => {};
    },
  ],
  ["the copy isn't to be sealed", ({ box }) => box().click()],
  ["the key is gone", ({ state }) => (state.sealKey = { state: "none" })],
])("what was typed isn't kept when %s", async (_name, act) => {
  const page = mount();
  const input = page.input();
  enter(input, PASSPHRASE);
  act(page);
  await nextTick();
  expect(input.isConnected).toBe(false);
  expect(input.value).toBe("");
});

test("the note about the clock is read out with the passphrase", () => {
  const { root, input } = mount();
  const note = root.querySelector(`[id="${input().getAttribute("aria-describedby")}"]`);
  expect(note?.textContent).toBe(texts.clock);
});

test("while it is saved, nothing can be sent, changed or closed", async () => {
  const { state, saved, onClose, dialog, save, cancel, box, input } = mount();
  enter(input(), PASSPHRASE);
  state.saving = true;
  await settle();
  save.click();
  cancel.click();
  dialog.dispatchEvent(new Event("cancel", { cancelable: true }));
  expect(saved).toEqual([]);
  expect(onClose).not.toHaveBeenCalled();
  expect([box().disabled, input().readOnly]).toEqual([true, true]);
  expect([save, cancel].map((it) => it.getAttribute("aria-disabled"))).toEqual(["true", "true"]);

  state.saving = false;
  await settle();
  expect([box().disabled, input().readOnly]).toEqual([false, false]);
  cancel.click();
  dialog.dispatchEvent(new Event("cancel", { cancelable: true }));
  expect(onClose).toHaveBeenCalledTimes(2);
});

test.each([
  "wrongPassphrase",
  "io",
  "noKey",
  "expired",
  "notYetValid",
  "rsaNotSupported",
  "unusable",
] as const)("%s has a text of its own for a seal", async (kind) => {
  const { state, alert } = mount();
  state.error = kind;
  await settle();
  expect(alert.textContent).toBe(strings.sealErrors[kind]);
  const others = Object.entries(strings.sealErrors).filter(([name]) => name !== kind);
  expect(others.map(([, text]) => text)).not.toContain(alert.textContent);
});

test("any other error of the key has the common text", async () => {
  const { state, alert } = mount();
  state.error = "badName";
  await settle();
  expect(alert.textContent).toBe(strings.sealErrors.other);
});

test("the same error is announced again, and the focus is in the passphrase", async () => {
  const { state, alert, input, save } = mount();
  const fail = async () => {
    enter(input(), PASSPHRASE);
    save.focus();
    save.click();
    state.saving = true;
    await settle();
    // Else the text wouldn't change.
    expect(alert.textContent).toBe("");
    state.error = "wrongPassphrase";
    state.saving = false;
    await settle();
    expect(alert.textContent).toBe(strings.sealErrors.wrongPassphrase);
    expect(document.activeElement).toBe(input());
  };
  await fail();
  await fail();
});

test("the last error doesn't come back when a missing passphrase is typed", async () => {
  const { state, alert, input, save } = mount();
  state.error = "wrongPassphrase";
  await settle();
  save.click();
  await settle();
  expect(alert.textContent).toBe(texts.passphraseMissing);
  enter(input(), PASSPHRASE);
  await settle();
  expect(alert.textContent).toBe("");
});

test("if the key is gone, only a copy without a seal is left", async () => {
  const { state, saved, alert, box, input, save, dialog } = mount();
  state.error = "noKey";
  await settle();
  expect(document.activeElement).toBe(input());
  state.sealKey = { state: "none" };
  await settle();
  expect([box(), input()]).toEqual([null, null]);
  expect(alert.textContent).toBe(strings.sealErrors.noKey);
  // The focus went with the input, but not out of the dialog.
  expect(document.activeElement).toBe(save);
  expect(dialog.contains(save)).toBe(true);
  save.click();
  expect(saved).toEqual([[false, null]]);
});

test("a key that goes while the dialog is open or opens is missed", async () => {
  const { state, alert, save } = mount();
  // The passphrase that is missing doesn't matter any more.
  save.click();
  await settle();
  state.sealKey = { state: "none" };
  await settle();
  expect(alert.textContent).toBe(strings.sealErrors.noKey);
  state.saving = true;
  await settle();
  expect(alert.textContent).toBe("");
  state.saving = false;
  state.sealKey = KNOWN;
  await settle();
  expect(alert.textContent).toBe("");
  unmount();

  const late = mount({ state: "none" });
  // Not from the start, or it wouldn't be announced.
  expect(late.alert.textContent).toBe("");
  await settle();
  expect(late.alert.textContent).toBe(strings.sealErrors.noKey);
});

test.each([
  undefined,
  "noKey",
  "wrongPassphrase",
] as const)("once there is a key again, nothing older is said, after the error %s", async (error) => {
  const { state, alert, input } = mount();
  state.error = error;
  await settle();
  state.sealKey = { state: "none" };
  await settle();
  expect(alert.textContent).toBe(strings.sealErrors.noKey);
  state.sealKey = KNOWN;
  // In the same step as the input.
  await nextTick();
  expect(input()).not.toBeNull();
  expect(alert.textContent).toBe("");
  await settle();
  expect(alert.textContent).toBe("");
  // The next error is said.
  state.error = "expired";
  await settle();
  expect(alert.textContent).toBe(strings.sealErrors.expired);
});

test("whoever wants no seal doesn't miss the key", async () => {
  const { state, alert, box } = mount();
  box().click();
  await settle();
  state.sealKey = { state: "none" };
  await settle();
  expect(alert.textContent).toBe("");
});
