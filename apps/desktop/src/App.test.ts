import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { createApp } from "vue";
import { logError, type DocumentView, type Notice, type UpdateState } from "./api";
import App from "./App.vue";
import { strings } from "./strings";
import { enter, later, openView, textField, textValue } from "./test/document";

type Args = Record<string, unknown>;

// Takes the place of the Rust side.
const invoke = vi.hoisted(() => vi.fn<(command: string, args?: Args) => Promise<unknown>>());
const Channel = vi.hoisted(
  () =>
    class {
      onmessage: (message: unknown) => void;
      constructor(onmessage: (message: unknown) => void) {
        this.onmessage = onmessage;
      }
    },
);
vi.mock("@tauri-apps/api/core", () => ({ invoke, Channel }));

let answers: Record<string, (args?: Args) => unknown>;

beforeEach(() => {
  answers = {
    app_info: () => ({ version: "9.8.7", platform: "linux", updates: "off" }),
    get_settings: () => ({ autoCheck: true }),
    set_auto_check: () => null,
    page_ready: () => null,
    page_error: () => null,
    watch: () => null,
    document: () => null,
  };
  invoke.mockReset();
  invoke.mockImplementation(async (command, args) => {
    if (!(command in answers)) throw new Error(`unexpected command: ${command}`);
    return answers[command](args);
  });
});

function refuse(): never {
  throw "refused";
}

// The arguments of each call of a command.
function calls(command: string) {
  return invoke.mock.calls.filter(([name]) => name === command).map(([, args]) => args);
}

// Lets everything run that is waiting for an answer.
function settle() {
  return new Promise((resolve) => setTimeout(resolve));
}

test("shows the product name", () => {
  const root = document.createElement("div");
  document.body.append(root);
  const app = createApp(App);
  try {
    app.mount(root);
    expect(document.querySelector("h1")?.textContent).toBe("signxline");
  } finally {
    app.unmount();
    root.remove();
  }
  expect(document.querySelector("h1")).toBeNull();
});

describe("the page", () => {
  let unmount = () => {};
  beforeEach(() => {
    answers.app_info = () => ({ version: "9.8.7", platform: "macos", updates: "inPlace" });
    answers.get_update_state = () => ({ state: "idle" });
  });
  afterEach(() => unmount());

  function mount() {
    const root = document.createElement("div");
    document.body.append(root);
    const app = createApp(App);
    app.mount(root);
    unmount = () => {
      app.unmount();
      root.remove();
    };
    return {
      root,
      box: root.querySelector<HTMLInputElement>("label input[type=checkbox]")!,
      alert: root.querySelector("[role=alert]")!,
    };
  }

  test("shows the version, the sentence and the switch", async () => {
    const { root, box, alert } = mount();
    // Nothing can be changed before the saved value is known.
    expect(box.disabled).toBe(true);
    await settle();
    expect(root.textContent).toContain("Version 9.8.7");
    expect(root.textContent).toContain(strings.privacy);
    expect(box.closest("label")?.textContent).toContain(strings.autoCheck);
    expect(box.disabled).toBe(false);
    expect(box.checked).toBe(true);
    expect(alert.textContent).toBe("");
    expect(calls("set_auto_check")).toEqual([]);
    const last = alert.previousElementSibling?.querySelector("button");
    expect(last?.textContent?.trim()).toBe(strings.licences.button);
  });

  test("has the update notice from the start", async () => {
    const { root } = mount();
    const notice = root.querySelector('section[aria-labelledby="updates-heading"]')!;
    const status = notice.querySelector("[role=status]");
    expect(status).not.toBeNull();
    expect(notice.querySelector("button")).toBeNull();
    await settle();
    // The same elements as before, or a change wouldn't be announced.
    expect(notice.isConnected).toBe(true);
    expect(notice.querySelector("[role=status]")).toBe(status);
    expect(notice.querySelector("button")?.textContent?.trim()).toBe(strings.updates.check);
    expect(calls("get_update_state")).toHaveLength(1);
  });

  test("has no switch in a build that doesn't update itself", async () => {
    answers.app_info = () => ({ version: "9.8.7", platform: "linux", updates: "off" });
    const { root } = mount();
    await settle();
    const notice = root.querySelector('section[aria-labelledby="updates-heading"]')!;
    expect(notice.querySelector("[role=status]")?.textContent).toBe(strings.updates.off);
    expect(root.querySelector("input")).toBeNull();
    const buttons = [...root.querySelectorAll("button")];
    expect(buttons.map((button) => button.textContent?.trim())).toEqual([
      strings.openPdf,
      strings.licences.button,
    ]);
    expect(root.textContent).toContain(strings.privacy);
    expect(calls("get_update_state")).toEqual([]);
  });

  test("shows that the switch is off", async () => {
    answers.get_settings = () => ({ autoCheck: false });
    const { box } = mount();
    await settle();
    expect(box.checked).toBe(false);
  });

  test("the switch saves the setting", async () => {
    const { box, alert } = mount();
    await settle();
    box.click();
    await settle();
    expect(box.checked).toBe(false);
    box.click();
    await settle();
    expect(box.checked).toBe(true);
    expect(calls("set_auto_check")).toEqual([{ enabled: false }, { enabled: true }]);
    expect(alert.textContent).toBe("");
  });

  test("a change while saving is saved afterwards", async () => {
    const finish: ((value: null) => void)[] = [];
    answers.set_auto_check = () => new Promise<null>((resolve) => finish.push(resolve));
    const { box } = mount();
    await settle();
    box.click();
    await settle();
    box.click();
    await settle();
    expect(calls("set_auto_check")).toEqual([{ enabled: false }]);
    finish[0](null);
    await settle();
    expect(calls("set_auto_check")).toEqual([{ enabled: false }, { enabled: true }]);
    finish[1](null);
    await settle();
    expect(box.checked).toBe(true);
    expect(calls("set_auto_check")).toHaveLength(2);
  });

  test("a failed save is shown, and the switch goes back", async () => {
    answers.set_auto_check = refuse;
    const { box, alert } = mount();
    await settle();
    box.click();
    await settle();
    expect(calls("set_auto_check")).toEqual([{ enabled: false }]);
    expect(box.checked).toBe(true);
    // The same element as before, or it wouldn't be announced.
    expect(alert.isConnected).toBe(true);
    expect(alert.textContent).toBe(strings.saveFailed);

    // The next try works and removes the error.
    answers.set_auto_check = () => null;
    box.click();
    await settle();
    expect(box.checked).toBe(false);
    expect(alert.textContent).toBe("");
  });

  test.each(["app_info", "get_settings"])("a failed %s is shown and logged", async (command) => {
    answers[command] = refuse;
    const { box, alert } = mount();
    await settle();
    expect(alert.textContent).toBe(strings.loadFailed);
    expect(box.disabled).toBe(true);
    expect(calls("page_error")).toEqual([{ text: "refused" }]);
  });
});

describe("the document", () => {
  let update: UpdateState;
  // What the app has open.
  let current: DocumentView | null;
  let unmount = () => {};

  beforeEach(() => {
    vi.useFakeTimers();
    update = { state: "idle" };
    current = null;
    Object.assign(answers, {
      get_update_state: () => update,
      document: () => current,
      set_values: () => null,
      open_document: () => opened(2),
      open_dropped: () => opened(2),
      close_document: () => {
        current = null;
        return "closed";
      },
      save_copy: () => "saved",
    });
  });
  afterEach(async () => {
    unmount();
    unmount = () => {};
    // The loop that waits for the end of an update is the same one for all tests.
    update = { state: "idle" };
    await pass(1000);
    vi.useRealTimers();
  });

  function contract(id: number, change: Partial<DocumentView> = {}) {
    const values = { "=name": textValue(`value ${id}`) };
    return openView([textField("name")], values, { id, name: `${id}.pdf`, ...change });
  }

  // As the app answers when it has opened a file.
  function opened(id: number) {
    current = contract(id);
    return "opened";
  }

  function throwKind(kind: string) {
    return () => {
      throw { kind };
    };
  }

  async function pass(time = 0) {
    await vi.advanceTimersByTimeAsync(time);
  }

  // The calls about the document, in order.
  function commands() {
    const others = ["app_info", "get_settings", "watch", "document", "get_update_state"];
    return invoke.mock.calls.map(([name]) => name).filter((name) => !others.includes(name));
  }

  function mountPage() {
    const root = document.createElement("div");
    document.body.append(root);
    const app = createApp(App);
    app.mount(root);
    unmount = () => {
      app.unmount();
      root.remove();
    };
    // Once, and as soon as the page is there.
    expect(calls("watch")).toHaveLength(1);
    const channel = calls("watch")[0]?.channel as InstanceType<typeof Channel>;
    const notify = async (notice: Notice) => {
      channel.onmessage(notice);
      await pass();
    };
    const find = (label: string) =>
      [...root.querySelectorAll("button")].find((button) => button.textContent?.trim() === label);
    return {
      root,
      find,
      press: async (label: string) => {
        find(label)!.focus();
        find(label)!.click();
        await pass();
      },
      arrive: (token: string) => notify({ kind: "arrived", token }),
      askToClose: () => notify({ kind: "closeAsked" }),
      name: () => root.querySelector("#document-heading")?.textContent,
      input: () => root.querySelector<HTMLInputElement>('[aria-label="name"]')!,
      isLocked: () => root.querySelector("fieldset")!.disabled,
      messages: () => [...root.querySelectorAll(".messages p")].map((line) => line.textContent),
    };
  }

  // The page with document 1 open, or with none.
  async function start(open: DocumentView | null = contract(1)) {
    current = open;
    const page = mountPage();
    await pass();
    return page;
  }

  describe("when the page is loaded again", () => {
    test.each([false, true])("a document that is open is shown, unsaved: %s", async (unsaved) => {
      const { root, name, input, messages } = await start(contract(1, { unsaved }));
      expect(name()).toBe("1.pdf");
      expect(input().value).toBe("value 1");
      const { toolbar } = strings;
      expect(root.textContent).toContain(unsaved ? toolbar.unsaved : toolbar.saved);
      expect(messages()).toEqual(unsaved ? [strings.loadedAgain] : []);
      // Nor are its values sent: the app would take that for work.
      expect(commands()).toEqual([]);
    });

    test("everything waits until the app has said what is open", async () => {
      const answer = later<DocumentView | null>();
      answers.document = () => answer.promise;
      const { find, press, arrive, askToClose, name } = mountPage();
      await pass();
      await press(strings.openPdf);
      await arrive("a");
      await askToClose();
      expect(find(strings.openPdf)?.getAttribute("aria-disabled")).toBe("true");
      expect(commands()).toEqual([]);

      answers.close_document = () => "unsaved";
      answers.open_dropped = () => "unsaved";
      answer.resolve(contract(1, { unsaved: true }));
      await pass();
      expect(name()).toBe("1.pdf");
      expect(commands()).toEqual(["close_document", "open_dropped"]);
      expect(calls("close_document")).toEqual([{ force: false }]);
    });

    test("without an answer, it says so, and goes on as without a document", async () => {
      answers.document = throwKind("crashed");
      const { find, messages, name } = await start(null);
      expect(messages()).toEqual([strings.documentFailed]);
      expect(name()).toBeUndefined();
      expect(find(strings.openPdf)?.getAttribute("aria-disabled")).toBe("false");
    });

    test("without an answer, a file that waits is opened then", async () => {
      const answer = later<never>();
      answers.document = () => answer.promise;
      const { arrive, name } = mountPage();
      await arrive("a");
      expect(calls("open_dropped")).toEqual([]);
      answers.open_dropped = () => {
        answers.document = () => contract(2);
        return "opened";
      };
      answer.reject({ kind: "crashed" });
      await pass();
      expect(calls("open_dropped")).toEqual([{ token: "a" }]);
      expect(name()).toBe("2.pdf");
    });
  });

  describe("opening", () => {
    test("the button opens a file, and the heading gets the focus", async () => {
      const { root, press, name, messages } = await start(null);
      expect(root.querySelector("fieldset")).toBeNull();
      await press(strings.openPdf);
      expect(name()).toBe("2.pdf");
      expect(document.activeElement).toBe(root.querySelector("#document-heading"));
      expect(messages()).toEqual([]);
    });

    test("another file takes the place of the document, with its own values", async () => {
      const { press, name, input } = await start();
      await press(strings.openPdf);
      expect(name()).toBe("2.pdf");
      expect(input().value).toBe("value 2");
      enter(input(), "new");
      await pass();
      expect(calls("set_values")).toMatchObject([{ document: 2 }]);
    });

    test.each([
      ["open_document", (page: Page) => page.press(strings.openPdf)],
      ["open_dropped", (page: Page) => page.arrive("a")],
      ["close_document", (page: Page) => page.press(strings.toolbar.close)],
      ["close_document", (page: Page) => page.askToClose()],
    ])("%s waits for the last values, and locks the document", async (command, act) => {
      const sent = later<null>();
      const answer = later<string>();
      answers.set_values = () => sent.promise;
      answers[command] = () => answer.promise;
      const page = await start();
      page.input().focus();
      enter(page.input(), "new");
      await act(page);
      expect(commands()).toEqual(["set_values"]);
      expect(page.isLocked()).toBe(true);
      sent.resolve(null);
      await pass();
      expect(commands()).toEqual(["set_values", command]);
      expect(page.isLocked()).toBe(true);

      answer.resolve("unsaved");
      await pass();
      expect(page.isLocked()).toBe(false);
      expect(page.name()).toBe("1.pdf");
      expect(page.input().value).toBe("new");
      expect(page.messages()).toEqual([strings.unsaved]);
    });

    test("it is locked until the new document is there", async () => {
      const { press, isLocked, input, name } = await start();
      const answer = later<DocumentView>();
      answers.document = () => answer.promise;
      await press(strings.openPdf);
      expect(commands()).toEqual(["open_document"]);
      expect(isLocked()).toBe(true);
      answer.resolve(contract(2));
      await pass();
      expect(name()).toBe("2.pdf");
      expect(isLocked()).toBe(false);
      expect(input().value).toBe("value 2");
    });

    test.each(["cancelled", "gone"])("after `%s`, nothing has changed", async (outcome) => {
      answers.open_dropped = () => outcome;
      const { arrive, name, input, isLocked, messages } = await start();
      input().focus();
      await arrive("a");
      expect(name()).toBe("1.pdf");
      expect(isLocked()).toBe(false);
      expect(messages()).toEqual([]);
      expect(document.activeElement).toBe(input());
    });

    const kinds = Object.keys(strings.documentErrors) as (keyof typeof strings.documentErrors)[];
    test.each(kinds)("the error %s has its text", async (kind) => {
      answers.open_document = throwKind(kind);
      const { press, name, isLocked, messages } = await start();
      await press(strings.openPdf);
      expect(messages()).toEqual([strings.documentErrors[kind]]);
      expect(name()).toBe("1.pdf");
      expect(isLocked()).toBe(false);
      expect(calls("page_error")).toEqual([]);
    });

    test("each of these texts is another", () => {
      expect(new Set(Object.values(strings.documentErrors)).size).toBe(kinds.length);
    });

    test("an error without a kind is logged without its text", async () => {
      answers.open_document = () => {
        throw "private";
      };
      const { press, messages } = await start(null);
      await press(strings.openPdf);
      expect(messages()).toEqual([strings.openFailed]);
      expect(calls("page_error")).toHaveLength(1);
      expect(JSON.stringify(calls("page_error"))).not.toContain("private");
    });

    test("during an update, that is said until it has ended", async () => {
      update = { state: "installing" };
      answers.open_document = throwKind("updating");
      const { press, messages } = await start(null);
      await press(strings.openPdf);
      await pass(3000);
      expect(messages()).toEqual([strings.updating]);
      update = { state: "failed", error: { kind: "installFailed" } };
      await pass(1000);
      expect(messages()).toEqual([]);
      expect(calls("open_document")).toHaveLength(1);
    });

    test("one that was opened but can't be shown isn't mixed up with the old one", async () => {
      const { press, find, name, messages } = await start();
      answers.document = throwKind("crashed");
      await press(strings.openPdf);
      expect(name()).toBeUndefined();
      expect(messages()).toEqual([strings.documentFailed]);
      expect(document.activeElement).toBe(find(strings.openPdf));
    });

    test("after `unsaved` without a document on the page, it is read again", async () => {
      const { root, press, name, messages } = await start(null);
      current = contract(1, { unsaved: true });
      answers.open_document = () => "unsaved";
      await press(strings.openPdf);
      expect(name()).toBe("1.pdf");
      expect(messages()).toEqual([strings.unsaved, strings.loadedAgain]);
      expect(document.activeElement).toBe(root.querySelector("#document-heading"));

      // All its values go before the first copy, and then the warning is over.
      invoke.mockClear();
      current = contract(1);
      await press(strings.toolbar.save);
      expect(commands()).toEqual(["set_values", "save_copy"]);
      expect(messages()).toEqual([strings.saved]);
    });
  });

  describe("a file from outside", () => {
    test("is opened", async () => {
      const { arrive, name } = await start(null);
      await arrive("a");
      expect(calls("open_dropped")).toEqual([{ token: "a" }]);
      expect(name()).toBe("2.pdf");
    });

    test("opens once, also if it comes twice", async () => {
      const answer = later<string>();
      answers.open_dropped = () => answer.promise;
      const { arrive } = await start(null);
      await arrive("a");
      await arrive("a");
      answer.resolve(opened(2));
      await pass();
      expect(calls("open_dropped")).toEqual([{ token: "a" }]);
    });

    test("works again with the same token after `unsaved`", async () => {
      answers.open_dropped = () => "unsaved";
      const { arrive, name, messages } = await start();
      await arrive("a");
      expect(messages()).toEqual([strings.unsaved]);
      answers.open_dropped = () => opened(2);
      await arrive("a");
      expect(calls("open_dropped")).toEqual([{ token: "a" }, { token: "a" }]);
      expect(name()).toBe("2.pdf");
      expect(messages()).toEqual([]);
    });

    test("only the last one of those that wait is opened", async () => {
      const answer = later<string>();
      answers.open_dropped = () => answer.promise;
      const { arrive, name } = await start(null);
      for (const token of ["a", "b", "c"]) await arrive(token);
      answers.open_dropped = () => opened(3);
      answer.resolve(opened(2));
      await pass();
      expect(calls("open_dropped")).toEqual([{ token: "a" }, { token: "c" }]);
      expect(name()).toBe("3.pdf");
    });

    test("waits for the end of a save", async () => {
      const answer = later<string>();
      answers.save_copy = () => answer.promise;
      const { arrive, press, name } = await start();
      await press(strings.toolbar.save);
      await arrive("a");
      expect(commands()).toEqual(["save_copy"]);
      answer.resolve("saved");
      await pass();
      expect(commands()).toEqual(["save_copy", "open_dropped"]);
      expect(name()).toBe("2.pdf");
    });

    test.each<[string, () => unknown, string[]]>([
      ["is open", () => opened(2), []],
      ["can't be opened", throwKind("damaged"), [strings.documentErrors.damaged]],
      ["comes over unsaved work", () => "unsaved", [strings.unsaved]],
    ])("the reason for a failed save is still there when it %s", async (_, answer, said) => {
      const copy = later<string>();
      answers.save_copy = () => copy.promise;
      answers.open_dropped = answer;
      const { arrive, press, messages } = await start();
      await press(strings.toolbar.save);
      await arrive("a");
      copy.reject({ kind: "unwritable" });
      await pass();
      expect(messages()).toEqual([...said, strings.saveErrors.unwritable]);

      // Only until the next thing is done.
      answers.open_dropped = () => opened(3);
      await arrive("b");
      expect(messages()).toEqual([]);
    });

    test("refused values are said beside it only until the app accepts some", async () => {
      answers.set_values = throwKind("refused");
      answers.open_dropped = () => "unsaved";
      const { arrive, input, messages, press } = await start();
      enter(input(), "too long");
      await pass();
      // Saving sends them again, and the file comes before the answer.
      const answer = later<null>();
      answers.set_values = () => answer.promise;
      await press(strings.toolbar.save);
      await arrive("a");
      answer.reject({ kind: "refused" });
      await pass();
      expect(messages()).toEqual([strings.unsaved, strings.refused]);

      answers.set_values = () => null;
      enter(input(), "short");
      await pass();
      expect(messages()).toEqual([strings.unsaved]);
    });

    test("after `updating`, it is opened once the update has failed", async () => {
      update = { state: "installing" };
      answers.open_dropped = throwKind("updating");
      const { arrive, name, messages } = await start(null);
      await arrive("a");
      expect(messages()).toEqual([strings.updating]);
      // The same one again changes nothing.
      await arrive("a");
      await pass(3000);
      expect(calls("open_dropped")).toHaveLength(1);

      update = { state: "failed", error: { kind: "installFailed" } };
      answers.open_dropped = () => opened(2);
      await pass(1000);
      expect(calls("open_dropped")).toEqual([{ token: "a" }, { token: "a" }]);
      expect(name()).toBe("2.pdf");
      expect(messages()).toEqual([]);
    });

    test("a newer one takes the place of one that waits for an update", async () => {
      update = { state: "installing" };
      answers.open_dropped = throwKind("updating");
      const { arrive, name } = await start(null);
      await arrive("a");
      await arrive("b");
      update = { state: "idle" };
      answers.open_dropped = () => opened(2);
      await pass(1000);
      expect(calls("open_dropped")).toEqual([{ token: "a" }, { token: "b" }]);
      expect(name()).toBe("2.pdf");
      await pass(5000);
      expect(calls("open_dropped")).toHaveLength(2);
    });

    test("after an update, the values of the document go first", async () => {
      update = { state: "installing" };
      answers.set_values = throwKind("updating");
      const page = await start();
      enter(page.input(), "new");
      await pass();
      expect(page.isLocked()).toBe(true);
      expect(page.messages()).toEqual([strings.updating]);
      await page.arrive("a");
      await pass(2000);
      expect(calls("open_dropped")).toHaveLength(0);

      update = { state: "idle" };
      const sent = later<null>();
      answers.set_values = () => sent.promise;
      answers.open_dropped = () => "unsaved";
      await pass(1000);
      expect(commands()).toEqual(["set_values", "set_values"]);
      sent.resolve(null);
      await pass();
      expect(commands()).toEqual(["set_values", "set_values", "open_dropped"]);
      expect(page.name()).toBe("1.pdf");
      expect(page.input().value).toBe("new");
      expect(page.isLocked()).toBe(false);
      expect(page.messages()).toEqual([strings.unsaved]);
    });
  });

  describe("closing", () => {
    test("clears the page, and the button to open has the focus", async () => {
      const { press, find, name, messages } = await start();
      await press(strings.toolbar.close);
      expect(calls("close_document")).toEqual([{ force: false }]);
      expect(name()).toBeUndefined();
      expect(messages()).toEqual([]);
      expect(document.activeElement).toBe(find(strings.openPdf));
    });

    test("the end of the app is answered, and unsaved work stays", async () => {
      answers.close_document = () => "unsaved";
      const { askToClose, name, messages } = await start();
      await askToClose();
      expect(calls("close_document")).toEqual([{ force: false }]);
      expect(messages()).toEqual([strings.unsaved]);
      expect(name()).toBe("1.pdf");
      // Each time.
      await askToClose();
      expect(calls("close_document")).toHaveLength(2);
    });

    test("the end of the app waits for a save, and nothing is left then", async () => {
      const answer = later<string>();
      answers.save_copy = () => answer.promise;
      const { askToClose, press, name } = await start();
      await press(strings.toolbar.save);
      await askToClose();
      expect(commands()).toEqual(["save_copy"]);
      answer.resolve("saved");
      await pass();
      expect(commands()).toEqual(["save_copy", "close_document"]);
      expect(name()).toBeUndefined();
    });

    test("the app doesn't end when the save failed for which that waited", async () => {
      const answer = later<string>();
      answers.save_copy = () => answer.promise;
      const { askToClose, press, name, messages } = await start();
      await press(strings.toolbar.save);
      await askToClose();
      answer.reject({ kind: "unwritable" });
      await pass();
      expect(commands()).toEqual(["save_copy"]);
      expect(name()).toBe("1.pdf");
      expect(messages()).toEqual([strings.saveErrors.unwritable]);
    });

    test("work that the app may not know of stays, whatever is asked", async () => {
      answers.set_values = () => {
        throw "no answer from the app";
      };
      const { arrive, askToClose, input, isLocked, messages, name, press } = await start();
      enter(input(), "new");
      await pass();
      for (const ask of [
        () => press(strings.openPdf),
        () => press(strings.toolbar.close),
        () => arrive("a"),
        () => askToClose(),
      ]) {
        await ask();
        expect(messages()).toEqual([strings.unsaved, strings.refused]);
        expect(isLocked()).toBe(false);
      }
      expect(commands().filter((name) => !["set_values", "page_error"].includes(name))).toEqual([]);
      expect(name()).toBe("1.pdf");

      // The app has the values now, and answers itself.
      answers.set_values = () => null;
      enter(input(), "newer");
      await press(strings.toolbar.close);
      expect(calls("close_document")).toHaveLength(1);
    });

    test("a copy that is still being saved, or an error, leaves the document", async () => {
      const { press, name, isLocked, messages } = await start();
      answers.close_document = () => "saving";
      await press(strings.toolbar.close);
      expect(messages()).toEqual([strings.saveErrors.saving]);
      answers.close_document = throwKind("other");
      await press(strings.toolbar.close);
      expect(messages()).toEqual([strings.closeFailed]);
      expect(name()).toBe("1.pdf");
      expect(isLocked()).toBe(false);
    });
  });

  describe("the messages", () => {
    test("are in one region that is always there", async () => {
      const { root, press } = await start(null);
      const region = root.querySelector(".messages")!;
      expect(region.getAttribute("role")).toBe("status");
      answers.open_document = throwKind("damaged");
      await press(strings.openPdf);
      const [before] = region.children;
      await press(strings.openPdf);
      // Another element, or the same text wouldn't be announced again.
      expect(region.children).toHaveLength(1);
      expect(region.children[0]).not.toBe(before);
      expect(region.isConnected).toBe(true);
    });

    test("refused values are said until the app accepts some", async () => {
      answers.set_values = throwKind("refused");
      const { input, press, messages } = await start();
      enter(input(), "too long");
      await pass();
      expect(messages()).toEqual([strings.refused]);
      await press(strings.toolbar.save);
      expect(messages()).toEqual([strings.refused]);
      expect(calls("save_copy")).toEqual([]);
      answers.set_values = () => null;
      enter(input(), "short");
      await pass();
      expect(messages()).toEqual([]);
    });
  });

  type Page = ReturnType<typeof mountPage>;
});

describe("a logged error", () => {
  const place = "[address or path]";

  test.each([
    ["can't load https://example.com/private.js now", `can't load ${place}`],
    ["can't load tauri://localhost/a", `can't load ${place}`],
    ["can't load blob:tauri://localhost/a", `can't load ${place}`],
    ["can't load data:text/html,private", `can't load ${place}`],
    ["can't open /home/anna/My contract.pdf", `can't open ${place}`],
    ["can't open '/a/b'", `can't open '${place}`],
    ["/a/b: not found", place],
    ["can't open C:\\Users\\Anna\\My contract.pdf", `can't open ${place}`],
    ["can't open c:/Users/Anna", `can't open ${place}`],
    ["can't open \\\\server\\share\\a", `can't open ${place}`],
    ["first line\n/a/b\nlast line", `first line\n${place}`],
    ["https://example.com/a and /b/c", place],
    // Nothing to replace.
    ["read and/or write failed: 1 / 2", "read and/or write failed: 1 / 2"],
    ["TypeError: a is undefined", "TypeError: a is undefined"],
  ])("has no address and no path: %j", async (text, expected) => {
    await logError(text);
    expect(calls("page_error")).toEqual([{ text: expected }]);

    // The same in the message of an error. The place in the code stays.
    const error = new Error(text);
    error.stack = "run@tauri://localhost/assets/index.js:1:23";
    await logError(error);
    expect(calls("page_error")[1]).toEqual({ text: `Error: ${expected} (index.js:1:23)` });
  });

  test("is cut before it is searched", async () => {
    await logError("x".repeat(1_000_000));
    expect(calls("page_error")).toEqual([{ text: "x".repeat(1000) }]);
  });
});

// main.ts runs when it is imported, and its listeners stay. So the first test
// here is the only one that counts reports of events.
describe("the start", () => {
  beforeEach(() => {
    document.body.innerHTML = '<div id="app"></div>';
    vi.resetModules();
  });
  afterEach(() => {
    document.body.replaceChildren();
    vi.doUnmock("./App.vue");
    vi.restoreAllMocks();
  });

  function dispatch(type: string, fields: object) {
    window.dispatchEvent(Object.assign(new Event(type), fields));
  }

  test("says that the page is ready, and reports errors", async () => {
    let mounted = false;
    answers.page_ready = () => {
      mounted = document.querySelector("#app h1") !== null;
      return null;
    };
    await import("./main");
    await settle();
    expect(calls("page_ready")).toHaveLength(1);
    expect(mounted).toBe(true);
    expect(calls("page_error")).toEqual([]);

    const reported = async (type: string, fields: object) => {
      const before = calls("page_error").length;
      dispatch(type, fields);
      await settle();
      const added = calls("page_error").slice(before);
      expect(added).toHaveLength(1);
      return added[0]?.text;
    };

    const place = /^TypeError: broken \(App\.test\.ts:\d+:\d+\)$/;
    const error = new TypeError("broken");
    expect(await reported("error", { error, message: "unused" })).toMatch(place);
    expect(await reported("error", { error: null, message: "only text" })).toBe("only text");
    expect(await reported("unhandledrejection", { reason: error })).toMatch(place);
    expect(await reported("unhandledrejection", { reason: "refused" })).toBe("refused");
    const reason = { content: "private" };
    expect(await reported("unhandledrejection", { reason })).toBe("not an error but: object");

    const violation = (blockedURI: string) =>
      reported("securitypolicyviolation", { effectiveDirective: "script-src-elem", blockedURI });
    expect(await violation("inline")).toBe("content policy: script-src-elem blocked inline");
    expect(await violation("https://example.com/private.js")).toBe(
      "content policy: script-src-elem blocked an address",
    );

    // A report that fails isn't reported. Vitest fails on an unhandled rejection.
    answers.page_error = refuse;
    await reported("error", { error, message: "unused" });
    await settle();
    expect(calls("page_ready")).toHaveLength(1);
  });

  test("reports an error while mounting", async () => {
    const shown = vi.spyOn(console, "error").mockImplementation(() => {});
    vi.doMock("./App.vue", () => ({
      default: {
        setup() {
          throw new Error("broken setup");
        },
        render: () => null,
      },
    }));
    await import("./main");
    await settle();
    expect(shown).toHaveBeenCalled();
    expect(calls("page_error")).toHaveLength(1);
    expect(calls("page_error")[0]?.text).toMatch(/^Error: broken setup/);
  });
});
