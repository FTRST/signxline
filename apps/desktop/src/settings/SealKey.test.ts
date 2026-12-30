import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { createApp, h, shallowReactive } from "vue";
import type { KeyError } from "../api";
import { strings } from "../strings";
import { enter, later } from "../test/document";
import SealKey, { type KeyState } from "./SealKey.vue";

type Args = Record<string, unknown>;

// Takes the place of the Rust side.
const invoke = vi.hoisted(() => vi.fn<(command: string, args?: Args) => Promise<unknown>>());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

const NONE: KeyState = { state: "none" };
const UNUSABLE: KeyState = { state: "unusable" };
const KNOWN: KeyState = {
  state: "known",
  info: { subject: "Ada", issuer: "Ada", notAfter: "2031-01-15T12:00:00Z", selfSigned: true },
};
const PASSPHRASE = "correct horse";
const texts = strings.sealKey;

let answers: Record<string, () => unknown>;
let unmount = () => {};

beforeEach(() => {
  answers = {
    make_seal_key: () => null,
    import_seal_key: () => "done",
    export_seal_key: () => "done",
    delete_seal_key: () => "done",
    page_error: () => null,
  };
  invoke.mockReset();
  invoke.mockImplementation(async (command) => {
    if (!(command in answers)) throw new Error(`unexpected command: ${command}`);
    return answers[command]();
  });
});
afterEach(() => {
  unmount();
  unmount = () => {};
  document.body.replaceChildren();
});

function refuse(kind: string) {
  return () => {
    throw { kind };
  };
}

// Lets everything run that is waiting for an answer.
function settle() {
  return new Promise((resolve) => setTimeout(resolve));
}

function mount(sealKey: KeyState | undefined, held = false) {
  const state = shallowReactive({ sealKey, held });
  const onChanged = vi.fn();
  const root = document.createElement("div");
  document.body.append(root);
  const app = createApp({ render: () => h(SealKey, { ...state, onChanged }) });
  app.mount(root);
  unmount = () => app.unmount();
  const button = (label: string) => {
    const buttons = [...root.querySelectorAll("button")];
    const found = buttons.find((button) => button.textContent?.trim() === label);
    if (!found) throw new Error(`no button: ${label}`);
    return found;
  };
  const dialog = () => root.querySelector("dialog");
  return {
    root,
    state,
    onChanged,
    button,
    dialog,
    message: root.querySelector(".message")!,
    title: () => dialog()?.querySelector("h2")?.textContent,
    problem: () => dialog()?.querySelector("[role=alert]")?.textContent,
    labels: () => [...root.querySelectorAll("button")].map((it) => it.textContent?.trim()),
    press: async (label: string) => {
      button(label).focus();
      button(label).click();
      await settle();
    },
    // By the text of its label.
    input: (label: string) => {
      const all = [...root.querySelectorAll("label")];
      const found = all.find((it) => it.textContent?.trim() === label);
      return found!.querySelector("input")!;
    },
  };
}
type Page = ReturnType<typeof mount>;

function fill({ input }: Page, passphrase = PASSPHRASE, again = passphrase) {
  enter(input(texts.passphrase), passphrase);
  enter(input(texts.again), again);
}

// The passphrases that are in the form now.
function passwords({ root }: Page) {
  const inputs = root.querySelectorAll<HTMLInputElement>("input[type=password]");
  return [...inputs].map((input) => input.value);
}

const FORMS = [
  ["make", texts.make, texts.makeTitle, texts.makeButton, "make_seal_key"],
  ["import", texts.import, texts.importTitle, texts.importButton, "import_seal_key"],
] as const;

// ------------------------------------------------------------------------- what it shows

test.each([
  ["none", NONE],
  ["not known", undefined],
])("without a key there are exactly two buttons (%s)", (_name, sealKey) => {
  const { root, labels } = mount(sealKey);
  expect(labels()).toEqual([texts.make, texts.import]);
  const section = root.querySelector("section")!;
  const heading = document.getElementById(section.getAttribute("aria-labelledby")!);
  expect(heading?.textContent).toBe(texts.heading);
});

test("shows what the certificate says", async () => {
  const { root, state, labels } = mount(KNOWN);
  expect(labels()).toEqual([texts.make, texts.import, texts.export, texts.delete]);
  expect(root.textContent).toContain(texts.subject("Ada"));
  expect(root.textContent).toContain(texts.selfSigned);
  expect(root.textContent).not.toContain(texts.issuer("Ada"));
  const date = new Date(KNOWN.state === "known" ? KNOWN.info.notAfter : "");
  const expiry = date.toLocaleDateString(undefined, { dateStyle: "long" });
  expect(root.textContent).toContain(texts.notAfter(expiry));

  const info = { subject: "Ada", issuer: "An authority", notAfter: "never", selfSigned: false };
  state.sealKey = { state: "known", info };
  await settle();
  expect(root.textContent).toContain(texts.issuer("An authority"));
  expect(root.textContent).not.toContain(texts.selfSigned);
  expect(root.textContent).toContain(texts.notAfter("never"));
});

test("one that it can't read can still be exported", async () => {
  const { root, press, message } = mount(UNUSABLE);
  expect(root.textContent).toContain(texts.unusable);
  // It may still work, so nobody is told to delete or replace it.
  expect(texts.unusable).not.toMatch(/delete|replace|new key/i);
  await press(texts.export);
  expect(invoke.mock.calls).toEqual([["export_seal_key"]]);
  expect(message.textContent).toBe(texts.exported);
});

test.each([
  ["held", KNOWN, true],
  ["not known yet", undefined, false],
])("nothing begins while it is %s", async (_name, sealKey, held) => {
  const { labels, button, press, dialog } = mount(sealKey, held);
  for (const label of labels()) {
    expect(button(label!).getAttribute("aria-disabled")).toBe("true");
    await press(label!);
    expect(dialog()).toBeNull();
  }
  expect(invoke).not.toHaveBeenCalled();
});

// ------------------------------------------------------------------------------- the forms

test("makes a key, with the warning before it", async () => {
  const page = mount(NONE);
  const { press, title, dialog, input, onChanged, message, button } = page;
  await press(texts.make);
  // Nobody is asked: there is no key to lose.
  expect(title()).toBe(texts.makeTitle);
  expect(dialog()?.textContent).toContain(texts.makeWarning);
  // It is read out with the first input, which has the way in for a keyboard.
  const warning = input(texts.name).getAttribute("aria-describedby");
  expect(dialog()?.querySelector(`[id="${warning}"]`)?.textContent).toBe(texts.makeWarning);
  expect(dialog()?.textContent).toContain(texts.passphraseNote);
  expect([texts.passphrase, texts.again].map((label) => input(label).type)).toEqual([
    "password",
    "password",
  ]);
  enter(input(texts.name), " Ada ");
  fill(page);
  await press(texts.makeButton);
  expect(invoke.mock.calls).toEqual([
    ["make_seal_key", { name: "Ada", email: null, passphrase: PASSPHRASE }],
  ]);
  expect(onChanged).toHaveBeenCalledTimes(1);
  expect(dialog()).toBeNull();
  expect(message.isConnected).toBe(true);
  expect(message.textContent).toBe(texts.made);
  expect(document.activeElement).toBe(button(texts.make));
});

test("sends the email address if there is one", async () => {
  const page = mount(NONE);
  await page.press(texts.make);
  enter(page.input(texts.name), "Ada");
  enter(page.input(texts.email), "ada@example.com");
  fill(page);
  await page.press(texts.makeButton);
  expect(invoke.mock.calls[0][1]).toMatchObject({ email: "ada@example.com" });
});

test("imports a key", async () => {
  const page = mount(NONE);
  const { press, title, dialog, input, onChanged, message } = page;
  await press(texts.import);
  expect(title()).toBe(texts.importTitle);
  expect(dialog()?.textContent).toContain(texts.importNote);
  enter(input(texts.filePassword), "of the file");
  fill(page);
  await press(texts.importButton);
  expect(invoke.mock.calls).toEqual([
    ["import_seal_key", { filePassword: "of the file", passphrase: PASSPHRASE }],
  ]);
  expect(onChanged).toHaveBeenCalledTimes(1);
  expect(dialog()).toBeNull();
  expect(message.textContent).toBe(texts.imported);
});

test("the password of the file may be empty", async () => {
  const page = mount(NONE);
  await page.press(texts.import);
  fill(page);
  await page.press(texts.importButton);
  expect(invoke.mock.calls[0][1]).toEqual({ filePassword: "", passphrase: PASSPHRASE });
});

test.each(FORMS)(
  "%s: a short passphrase and two that differ are refused before the call",
  async (what, open, _title, send) => {
    const page = mount(NONE);
    await page.press(open);
    // Nine characters, but more than ten units of UTF-16.
    fill(page, "😀😀😀😀😀😀😀😀😀");
    await page.press(send);
    expect(page.problem()).toBe(texts.errors[what].tooShort);
    fill(page, PASSPHRASE, `${PASSPHRASE}!`);
    await page.press(send);
    expect(page.problem()).toBe(texts.different);
    const input = page.input(texts.passphrase);
    expect(document.activeElement).toBe(input);
    // What is typed next takes its place.
    expect([input.selectionStart, input.selectionEnd]).toEqual([0, PASSPHRASE.length]);
    // The text is above the input, because the end of the form can be out of view.
    const alert = page.dialog()!.querySelector("[role=alert]")!;
    const order = alert.compareDocumentPosition(input);
    expect(order & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(invoke).not.toHaveBeenCalled();

    fill(page, "0123456789");
    await page.press(send);
    expect(invoke).toHaveBeenCalledTimes(1);
  },
);

test.each(FORMS)(
  "%s: while the call is out, the form is locked and stays",
  async (_what, open, _title, send, command) => {
    const answer = later<unknown>();
    answers[command] = () => answer.promise;
    const page = mount(NONE);
    await page.press(open);
    fill(page);
    await page.press(send);
    // They are in the call, and nowhere else.
    expect(passwords(page).join("")).toBe("");
    const inputs = [...page.root.querySelectorAll("input")];
    expect(inputs.every((input) => input.readOnly)).toBe(true);
    expect(page.dialog()?.textContent).toContain(texts.working);
    fill(page);
    await page.press(send);
    await page.press(strings.dialog.cancel);
    page.dialog()!.dispatchEvent(new Event("cancel", { cancelable: true }));
    await settle();
    expect(page.dialog()).not.toBeNull();
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(page.onChanged).not.toHaveBeenCalled();
    answer.resolve(command === "make_seal_key" ? null : "done");
    await settle();
    expect(page.dialog()).toBeNull();
    expect(page.onChanged).toHaveBeenCalledTimes(1);
  },
);

test("a form that is closed calls nothing and keeps nothing", async () => {
  const page = mount(NONE);
  await page.press(texts.import);
  enter(page.input(texts.filePassword), "of the file");
  fill(page);
  const inputs = [...page.root.querySelectorAll("input")];
  await page.press(strings.dialog.cancel);
  expect(page.dialog()).toBeNull();
  expect(inputs.map((input) => input.value).join("")).toBe("");
  expect(invoke).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(page.button(texts.import));
  await page.press(texts.import);
  expect(passwords(page)).toEqual(["", "", ""]);
});

test("an import without a file leaves the form open", async () => {
  answers.import_seal_key = () => "cancelled";
  const page = mount(NONE);
  await page.press(texts.import);
  fill(page);
  await page.press(texts.importButton);
  expect(page.title()).toBe(texts.importTitle);
  expect(page.problem()).toBe("");
  expect(passwords(page)).toEqual(["", "", ""]);
  expect(page.message.textContent).toBe("");
  expect(page.onChanged).toHaveBeenCalledTimes(1);
});

test("after a wrong password, the file has to be chosen again", async () => {
  answers.import_seal_key = refuse("wrongPassphrase");
  const page = mount(NONE);
  await page.press(texts.import);
  enter(page.input(texts.filePassword), "wrong");
  fill(page);
  await page.press(texts.importButton);
  expect(page.problem()).toBe(texts.errors.import.wrongPassphrase);
  expect(texts.errors.import.wrongPassphrase).toMatch(/choose the file again/);
  expect(passwords(page)).toEqual(["", "", ""]);
  expect(document.activeElement).toBe(page.input(texts.filePassword));
  expect(page.onChanged).toHaveBeenCalledTimes(1);
});

test.each([
  ["badName", texts.name],
  ["badEmail", texts.email],
  ["badPassphrase", texts.passphrase],
] as const)("after %s, the focus is where it can be corrected", async (kind, label) => {
  answers.make_seal_key = refuse(kind);
  const page = mount(NONE);
  await page.press(texts.make);
  enter(page.input(texts.name), "Ada");
  fill(page);
  await page.press(texts.makeButton);
  expect(page.problem()).toBe(texts.errors.make[kind]);
  expect(document.activeElement).toBe(page.input(label));
  // Only the passphrases have to be typed again.
  expect(page.input(texts.name).value).toBe("Ada");
  expect(passwords(page)).toEqual(["", ""]);
});

test("the same kind says something else for each command", async () => {
  const { errors } = texts;
  const kinds: KeyError["kind"][] = ["io", "unusable"];
  for (const kind of kinds) {
    const all = [errors.make, errors.import, errors.export, errors.delete].map((it) => it[kind]);
    expect(new Set(all).size).toBe(4);
  }
  answers.import_seal_key = refuse("unusable");
  const page = mount(NONE);
  await page.press(texts.import);
  fill(page);
  await page.press(texts.importButton);
  expect(page.problem()).toBe(errors.import.unusable);
});

test("an error without a kind is said, and its text isn't logged", async () => {
  answers.make_seal_key = () => {
    throw "private";
  };
  const page = mount(NONE);
  await page.press(texts.make);
  enter(page.input(texts.name), "Ada");
  fill(page);
  await page.press(texts.makeButton);
  expect(page.problem()).toBe(texts.failed);
  expect(page.onChanged).toHaveBeenCalledTimes(1);
  const logged = invoke.mock.calls.filter(([name]) => name === "page_error");
  expect(logged).toHaveLength(1);
  expect(JSON.stringify(logged)).not.toMatch(/private|Ada|correct horse/);
});

// ----------------------------------------------------------------------- what asks first

test.each([
  ["known", KNOWN],
  ["unusable", UNUSABLE],
])("with a key that is %s, make and import ask first", async (_name, sealKey) => {
  for (const [, open, formTitle] of FORMS) {
    const page = mount(sealKey);
    await page.press(open);
    expect(page.title()).toBe(texts.replace.title);
    expect(page.dialog()?.textContent).toContain(texts.replace.text);
    await page.press(texts.replace.no);
    expect(page.dialog()).toBeNull();
    expect(document.activeElement).toBe(page.button(open));

    await page.press(open);
    await page.press(texts.replace.yes);
    expect(page.title()).toBe(formTitle);
    expect(page.dialog()!.contains(document.activeElement)).toBe(true);
    await page.press(strings.dialog.cancel);
    // Not lost over the two dialogs.
    expect(document.activeElement).toBe(page.button(open));
    expect(invoke).not.toHaveBeenCalled();
    expect(page.onChanged).not.toHaveBeenCalled();
    unmount();
  }
});

test("delete asks first", async () => {
  const page = mount(KNOWN);
  await page.press(texts.delete);
  expect(page.title()).toBe(texts.askDelete.title);
  await page.press(texts.askDelete.no);
  expect(invoke).not.toHaveBeenCalled();
  expect(page.dialog()).toBeNull();

  await page.press(texts.delete);
  await page.press(texts.askDelete.yes);
  expect(invoke.mock.calls).toEqual([["delete_seal_key"]]);
  expect(page.message.textContent).toBe(texts.deleted);
  expect(page.onChanged).toHaveBeenCalledTimes(1);

  // The app says so then, and the button goes with the focus on it.
  page.state.sealKey = NONE;
  await settle();
  expect(document.activeElement).toBe(page.root.querySelector("h2"));
});

test("what has begun goes on, also when nothing more may begin", async () => {
  const page = mount(KNOWN);
  await page.press(texts.make);
  // As without `showModal`, where everything behind a dialog is held.
  page.state.held = true;
  await page.press(texts.replace.yes);
  enter(page.input(texts.name), "Ada");
  fill(page);
  await page.press(texts.makeButton);
  expect(invoke).toHaveBeenCalledTimes(1);
});

// ------------------------------------------------------------------- export and delete

test.each([
  ["the outcome", () => "noKey"],
  ["the error", refuse("noKey")],
])("an export without a key says the same after %s", async (_name, answer) => {
  answers.export_seal_key = answer;
  const { press, message } = mount(KNOWN);
  await press(texts.export);
  expect(message.textContent).toBe(texts.errors.export.noKey);
});

test("a cancelled export says nothing", async () => {
  const { press, message } = mount(KNOWN);
  await press(texts.export);
  expect(message.textContent).toBe(texts.exported);
  answers.export_seal_key = () => "cancelled";
  await press(texts.export);
  expect(message.textContent).toBe("");
});

test.each([
  ["export", texts.export, "isOwnFile"],
  ["export", texts.export, "isOriginal"],
  ["export", texts.export, "io"],
  ["delete", texts.delete, "io"],
] as const)("%s says why it failed (%s, %s)", async (what, label, kind) => {
  answers[`${what}_seal_key`] = refuse(kind);
  const { press, message, onChanged } = mount(KNOWN);
  await press(label);
  if (what === "delete") await press(texts.askDelete.yes);
  expect(message.textContent).toBe(texts.errors[what][kind]);
  expect(onChanged).toHaveBeenCalledTimes(1);
});

test("one command at a time", async () => {
  const answer = later<unknown>();
  answers.export_seal_key = () => answer.promise;
  const { press, message, dialog, button } = mount(KNOWN);
  await press(texts.export);
  expect(message.textContent?.trim()).toBe(texts.working);
  // The focus stays on it.
  expect(document.activeElement).toBe(button(texts.export));
  await press(texts.export);
  await press(texts.delete);
  expect(dialog()).toBeNull();
  expect(invoke).toHaveBeenCalledTimes(1);
  answer.resolve("done");
  await settle();
  expect(message.textContent).toBe(texts.exported);
});
