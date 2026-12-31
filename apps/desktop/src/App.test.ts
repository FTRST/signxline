import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { createApp } from "vue";
import { reportError, type DocumentView, type Notice, type Placed, type UpdateState } from "./api";
import App from "./App.vue";
import { strings, server } from "./strings";
import { enter, later, openView, signatureField, textField, textValue } from "./test/document";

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
    connection: () => ({ current: null, choices: [], redirectAddresses: [], removalFailed: [] }),
    send_entries: () => ({ revision: 0, entries: null, unsaved: false, sent: false }),
    app_info: () => ({ version: "9.8.7", platform: "linux", updates: "off" }),
    get_settings: () => ({ autoCheck: true }),
    set_auto_check: () => null,
    page_ready: () => null,
    page_error: () => null,
    watch: () => null,
    document: () => null,
    seal_key: () => null,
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
      server.title,
      strings.sealKey.make,
      strings.sealKey.import,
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
    expect(calls("page_error")).toEqual([{ text: "unknown at app_info or get_settings" }]);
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

  function throwKind(kind: string): () => unknown {
    return () => {
      throw { kind };
    };
  }

  async function pass(time = 0) {
    await vi.advanceTimersByTimeAsync(time);
  }

  // The calls about the document, in order.
  function commands() {
    const others = [
      "app_info",
      "connection",
      "send_entries",
      "get_settings",
      "watch",
      "document",
      "get_update_state",
      "seal_key",
    ];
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
    const dialog = () => root.querySelector("dialog");
    return {
      root,
      find,
      press: async (label: string) => {
        find(label)!.focus();
        find(label)!.click();
        await pass();
      },
      dialog,
      title: () => dialog()?.querySelector("h2")?.textContent,
      // To the question that is open. Its first button is "no".
      answer: async (which: "yes" | "no") => {
        const [no, yes] = dialog()!.querySelectorAll("button");
        (which === "yes" ? yes : no).click();
        await pass();
      },
      // A button of the dialog, which can have the name of one of the page.
      pressInDialog: async (label: string) => {
        const buttons = [...dialog()!.querySelectorAll("button")];
        const button = buttons.find((it) => it.textContent?.trim() === label)!;
        button.focus();
        button.click();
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

  test("a value that cannot be sent is marked and gets focus after the dialog", async () => {
    answers.connection = () => ({
      current: { server: "example", accountName: "Team" },
      loggedIn: true, choices: [], removalFailed: [], redirectAddresses: [],
    });
    answers.send_entries = () => ({
      revision: 3,
      entries: {
        subject: "Letter", message: "", inOrder: false,
        signers: [{
          name: "Alice", email: "a@example.test",
          fields: [{ page: 1, kind: "signature", x: 1, y: 2 }],
        }],
      },
      unsaved: true,
    });
    answers.page_image = throwKind("tooLarge");
    answers.send_document = () => {
      throw { kind: "unusable", place: { group: "=name" } };
    };
    const page = await start();
    await page.press(server.start);
    await page.pressInDialog(server.summary);
    await page.pressInDialog(server.send);
    expect(page.dialog()).toBeNull();
    expect(page.input().getAttribute("aria-invalid")).toBe("true");
    expect(document.activeElement).toBe(page.input());
    expect(page.messages()).toContain(strings.unusable);
  });

  test.each(["close", "open", "file", "end"] as const)(
    "waits for a signer's name before asking about unsaved work (%s)",
    async (action) => {
      answers.connection = () => ({
        current: { server: "example", accountName: "Team" },
        loggedIn: true, choices: [], removalFailed: [], redirectAddresses: [],
      });
      const wait = later<void>();
      answers.set_send_entries = () => wait.promise;
      answers.page_image = throwKind("tooLarge");
      const page = await start();
      await page.press(server.start);
      enter(page.dialog()!.querySelector<HTMLInputElement>("#signer-0")!, "Alice");
      await page.pressInDialog(server.close);
      await acts[action](page);
      expect(page.dialog()).toBeNull();
      expect(calls("close_document")).toEqual([]);
      expect(calls("open_document")).toEqual([]);
      expect(calls("open_dropped")).toEqual([]);
      wait.resolve();
      await pass();
      expect(page.title()).toBe(strings.questions[action].title);
      expect(page.dialog()?.textContent).toContain(server.unsaved);
    },
  );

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
      const { find, press, arrive, askToClose, name, answer: reply } = mountPage();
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
      // The question about the end of the app comes first.
      expect(commands()).toEqual([]);
      await reply("no");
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
      const { root, press, name, messages, answer } = await start(null);
      current = contract(1, { unsaved: true });
      answers.open_document = () => "unsaved";
      await press(strings.openPdf);
      expect(name()).toBe("1.pdf");
      expect(messages()).toEqual([strings.unsaved, strings.loadedAgain]);
      await answer("no");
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
      const { arrive, name, messages, answer } = await start();
      await arrive("a");
      expect(messages()).toEqual([strings.unsaved]);
      await answer("no");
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
      const { arrive, press, messages, answer: reply } = await start();
      await press(strings.toolbar.save);
      await arrive("a");
      copy.reject({ kind: "unwritable" });
      await pass();
      expect(messages()).toEqual([...said, strings.saveErrors.unwritable]);
      // Only unsaved work is asked about.
      if (said.includes(strings.unsaved)) await reply("no");

      // Only until the next thing is done.
      answers.open_dropped = () => opened(3);
      await arrive("b");
      expect(messages()).toEqual([]);
    });

    test("refused values are said beside it only until the app accepts some", async () => {
      answers.set_values = throwKind("refused");
      answers.open_dropped = () => "unsaved";
      const { arrive, input, messages, press, answer: reply } = await start();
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
      await reply("no");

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
      const page = await start();
      const { arrive, askToClose, input, isLocked, messages, name, press, answer } = page;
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
      await answer("no");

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

  // Answers about closing and opening as the app does.
  function actAsTheApp() {
    const hasWork = () => current?.unsaved === true;
    answers.open_document = answers.open_dropped = () => (hasWork() ? "unsaved" : opened(2));
    answers.close_document = (args) => {
      if (hasWork() && !args?.force) return "unsaved";
      current = null;
      return "closed";
    };
    answers.document = () => current;
    answers.set_values = () => null;
    answers.save_copy = () => "saved";
  }

  function noAnswer(): never {
    throw "no answer from the app";
  }

  const withWork = () => contract(1, { unsaved: true });

  // The page with work that the app knows of.
  async function startWithWork() {
    actAsTheApp();
    const page = await start();
    current = withWork();
    return page;
  }

  // The page with work that the app doesn't know of.
  async function startUnheard() {
    actAsTheApp();
    const page = await start();
    answers.set_values = noAnswer;
    enter(page.input(), "new");
    await pass();
    invoke.mockClear();
    return page;
  }

  // Without the line in the log for each call that failed without a kind.
  function work() {
    return commands().filter((name) => name !== "page_error");
  }

  const forced = () => calls("close_document").map((args) => args?.force);

  type Kind = "end" | "close" | "open" | "file";
  const acts: Record<Kind, (page: Page) => Promise<void>> = {
    end: (page) => page.askToClose(),
    close: (page) => page.press(strings.toolbar.close),
    open: (page) => page.press(strings.openPdf),
    file: (page) => page.arrive("a"),
  };
  const kinds: Kind[] = ["end", "close", "open", "file"];

  // happy-dom draws nothing.
  function stubDrawing() {
    let text = "";
    const context = {
      clearRect: () => {},
      drawImage: () => {},
      fillText: (line: string) => {
        text = line;
      },
      measureText: (line: string) => ({ width: line.length * 120 }),
      getImageData: (_x: number, _y: number, width: number, height: number) => {
        // A box for what the font doesn't know.
        const isKnown = /^[a-z]+$/i.test(text);
        const data = new Uint8ClampedArray(width * height * 4).fill(isKnown ? 120 : 90);
        return { data, width, height };
      },
    };
    const prototype = HTMLCanvasElement.prototype;
    vi.spyOn(prototype, "getContext").mockReturnValue(context as unknown as null);
    vi.spyOn(prototype, "toBlob").mockImplementation((done) => done(new Blob(["png"])));
    vi.stubGlobal("createImageBitmap", async () => ({ width: 100, height: 50, close: () => {} }));
    answers.set_signature = () => null;
  }
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  async function makeSignature(page: Page) {
    await page.press(strings.editor.signature);
    enter(page.dialog()!.querySelector<HTMLInputElement>("input[type=text]")!, "Ada");
    await pass();
    await page.pressInDialog(strings.signature.use);
    expect(page.dialog()).toBeNull();
    expect(calls("set_signature")).toHaveLength(1);
  }

  describe("a question about unsaved work", () => {
    test.each<[Kind, string[], string[], string | undefined]>([
      ["end", [], ["close_document"], undefined],
      ["close", [], ["close_document"], undefined],
      ["open", ["open_document"], ["close_document", "open_document"], "2.pdf"],
      ["file", ["open_dropped"], ["close_document", "open_dropped"], "2.pdf"],
    ])("`yes` gives the work up (%s)", async (kind, before, after, name) => {
      const page = await startWithWork();
      await acts[kind](page);
      expect(page.title()).toBe(strings.questions[kind].title);
      expect(page.dialog()?.textContent).toContain(strings.questions[kind].text);
      expect(commands()).toEqual(before);
      expect(page.name()).toBe("1.pdf");
      expect(page.messages()).toEqual([strings.unsaved]);

      invoke.mockClear();
      await page.answer("yes");
      expect(commands()).toEqual(after);
      expect(forced()).toEqual([true]);
      expect(page.name()).toBe(name);
      expect(page.dialog()).toBeNull();
    });

    test.each<[Kind, string[]]>([
      // This is how the app gets to know it.
      ["end", ["close_document"]],
      ["close", []],
      ["open", []],
      ["file", []],
    ])("`no` keeps the document (%s)", async (kind, after) => {
      const page = await startWithWork();
      await acts[kind](page);
      invoke.mockClear();
      await page.answer("no");
      expect(commands()).toEqual(after);
      expect(forced()).toEqual(after.map(() => false));
      expect(page.dialog()).toBeNull();
      expect(page.name()).toBe("1.pdf");
      expect(page.input().value).toBe("value 1");
      expect(page.isLocked()).toBe(false);
      expect(page.messages()).toEqual([strings.unsaved]);
    });

    test.each<[Kind, string[], string[], string | undefined]>([
      ["end", [], ["close_document"], undefined],
      ["close", [], ["close_document"], undefined],
      ["open", [], ["close_document", "open_document"], "2.pdf"],
      // The values go first, as before a copy.
      ["file", ["set_values"], ["close_document", "open_dropped"], "2.pdf"],
    ])("`yes` also gives up what the app doesn't know (%s)", async (kind, before, after, name) => {
      const page = await startUnheard();
      await acts[kind](page);
      expect(page.title()).toBe(strings.questions[kind].title);
      expect(work()).toEqual(before);
      invoke.mockClear();
      await page.answer("yes");
      expect(work()).toEqual(after);
      expect(forced()).toEqual([true]);
      expect(page.name()).toBe(name);
    });

    test.each(kinds)("`no` keeps what the app doesn't know (%s)", async (kind) => {
      const page = await startUnheard();
      await acts[kind](page);
      invoke.mockClear();
      await page.answer("no");
      // After "no" to the end, they are sent again.
      expect(work()).toEqual(kind === "end" ? ["set_values"] : []);
      expect(page.dialog()).toBeNull();
      expect(page.name()).toBe("1.pdf");
      expect(page.input().value).toBe("new");
      expect(page.messages()).toEqual([strings.unsaved, strings.refused]);
    });

    test.each(["end", "file"] as const)("after `no`, the focus is where it was (%s)", async (kind) => {
      const page = await startWithWork();
      page.input().focus();
      await acts[kind](page);
      expect(page.dialog()!.contains(document.activeElement)).toBe(true);
      await page.answer("no");
      expect(document.activeElement).toBe(page.input());
    });

    test("the buttons of the page do nothing meanwhile", async () => {
      const page = await startWithWork();
      await page.askToClose();
      const { editor, sealKey, toolbar } = strings;
      for (const label of [
        strings.openPdf,
        toolbar.save,
        toolbar.close,
        editor.signature,
        sealKey.make,
      ]) {
        await page.press(label);
      }
      expect(commands()).toEqual([]);
      expect(page.root.querySelectorAll("dialog")).toHaveLength(1);
      expect(page.title()).toBe(strings.questions.end.title);
    });

    describe("without a document on the page", () => {
      test.each<Kind>(["end", "open", "file"])("it is shown before (%s)", async (kind) => {
        const page = await start(null);
        actAsTheApp();
        current = withWork();
        await acts[kind](page);
        expect(page.name()).toBe("1.pdf");
        expect(page.title()).toBe(strings.questions[kind].title);
        expect(page.dialog()?.textContent).toContain(strings.questions[kind].text);
        expect(page.messages()).toEqual([strings.unsaved, strings.loadedAgain]);
      });

      test.each<Kind>(["open", "file"])("nothing is asked if it can't be (%s)", async (kind) => {
        const page = await start(null);
        answers.document = throwKind("crashed");
        answers.open_document = answers.open_dropped = () => "unsaved";
        await acts[kind](page);
        expect(page.dialog()).toBeNull();
        expect(page.messages()).toEqual([strings.documentFailed]);
        expect(calls("close_document")).toEqual([]);
      });

      test("the end of the app is asked about all the same", async () => {
        const page = await start(null);
        answers.document = throwKind("crashed");
        await page.askToClose();
        expect(page.title()).toBe(strings.questions.end.title);
        expect(page.dialog()?.textContent).toContain(strings.endNotShown);
        expect(calls("close_document")).toEqual([]);
        await page.answer("yes");
        expect(forced()).toEqual([true]);
      });
    });

    describe("about a file", () => {
      const tokens = () => calls("open_dropped").map((args) => args?.token);

      test("the values that the app doesn't know go first", async () => {
        const page = await startUnheard();
        answers.set_values = () => {
          current = withWork();
          return null;
        };
        await page.arrive("a");
        expect(work()).toEqual(["set_values", "open_dropped"]);
        expect(page.title()).toBe(strings.questions.file.title);
      });

      test("values that are refused are known to the app too", async () => {
        const page = await startUnheard();
        answers.set_values = () => {
          current = withWork();
          throw { kind: "refused" };
        };
        await page.arrive("a");
        expect(work()).toEqual(["set_values", "open_dropped"]);
        expect(page.title()).toBe(strings.questions.file.title);
      });

      test("nobody is asked for a file that is gone", async () => {
        const page = await startUnheard();
        answers.set_values = () => null;
        answers.open_dropped = () => "gone";
        await page.arrive("a");
        expect(work()).toEqual(["set_values", "open_dropped"]);
        expect(page.dialog()).toBeNull();
        expect(page.name()).toBe("1.pdf");
        expect(page.messages()).toEqual([]);
      });

      test("one that is gone after `yes` is said", async () => {
        const page = await startWithWork();
        await page.arrive("a");
        answers.open_dropped = () => "gone";
        await page.answer("yes");
        expect(page.name()).toBeUndefined();
        expect(page.messages()).toEqual([strings.openFailed]);
      });

      test("the same token asks once, also while it is opened after `yes`", async () => {
        const page = await startWithWork();
        await page.arrive("a");
        await page.arrive("a");
        expect(tokens()).toEqual(["a"]);
        const answer = later<string>();
        answers.open_dropped = () => answer.promise;
        await page.answer("yes");
        await page.arrive("a");
        answer.resolve(opened(2));
        await pass();
        expect(tokens()).toEqual(["a", "a"]);
        expect(page.name()).toBe("2.pdf");
      });

      test("after `no`, the same token asks again", async () => {
        const page = await startWithWork();
        await page.arrive("a");
        await page.answer("no");
        expect(page.dialog()).toBeNull();
        await page.arrive("a");
        expect(tokens()).toEqual(["a", "a"]);
        expect(page.title()).toBe(strings.questions.file.title);
      });

      test("another token is the one that `yes` opens", async () => {
        const page = await startWithWork();
        await page.arrive("a");
        await page.arrive("b");
        expect(page.root.querySelectorAll("dialog")).toHaveLength(1);
        await page.answer("yes");
        expect(tokens()).toEqual(["a", "b", "b"]);
      });

      test("after `yes` and `updating`, it is opened without a second question", async () => {
        const page = await startWithWork();
        await page.arrive("a");
        update = { state: "installing" };
        answers.open_dropped = throwKind("updating");
        await page.answer("yes");
        await pass(2000);
        expect(page.messages()).toEqual([strings.updating]);
        expect(tokens()).toEqual(["a", "a"]);
        update = { state: "failed", error: { kind: "installFailed" } };
        answers.open_dropped = () => opened(2);
        await pass(1000);
        expect(tokens()).toEqual(["a", "a", "a"]);
        expect(page.dialog()).toBeNull();
        expect(page.name()).toBe("2.pdf");
      });
    });

    describe("one at a time", () => {
      test.each<Kind>(["close", "open", "file"])("the end of the app goes first (%s)", async (kind) => {
        const page = await startWithWork();
        await acts[kind](page);
        await page.askToClose();
        expect(page.title()).toBe(strings.questions.end.title);
        expect(page.root.querySelectorAll("dialog")).toHaveLength(1);
        expect(calls("close_document")).toEqual([]);
        await page.answer("no");
        // A file is asked about again, and what a button began isn't.
        const title = kind === "file" ? strings.questions.file.title : undefined;
        expect(page.title()).toBe(title);
      });

      test("a file takes the place of what a button began", async () => {
        const page = await startWithWork();
        await acts.close(page);
        await page.arrive("a");
        expect(page.title()).toBe(strings.questions.file.title);
        await page.answer("no");
        expect(page.dialog()).toBeNull();
        expect(calls("close_document")).toEqual([]);
      });

      test("during that about the end, a file waits, and a second end is nothing", async () => {
        const page = await startWithWork();
        await page.askToClose();
        const dialog = page.dialog();
        await page.arrive("a");
        await page.askToClose();
        expect(page.dialog()).toBe(dialog);
        expect(commands()).toEqual([]);
        await page.answer("no");
        expect(commands()).toEqual(["close_document", "open_dropped"]);
        expect(page.title()).toBe(strings.questions.file.title);
      });

      const info = { subject: "Ada", issuer: "Ada", notAfter: "2031-01-15T12:00:00Z" };
      test.each([
        ["the editor", strings.editor.signature, strings.dialog.close],
        ["the dialog for saving", strings.toolbar.save, strings.dialog.cancel],
        ["the form for a key", strings.sealKey.make, strings.sealKey.replace.no],
      ])("while %s is open, both wait, and it says so", async (_name, open, close) => {
        answers.seal_key = () => ({ ...info, selfSigned: true });
        const page = await startWithWork();
        await page.press(open);
        const title = page.title();
        expect(title).toBeDefined();
        const note = () => page.dialog()?.querySelector(".waiting")?.textContent;
        expect(note()).toBe("");
        await page.arrive("a");
        expect(note()).toBe(strings.waiting);
        await page.askToClose();
        expect(page.title()).toBe(title);
        expect(commands()).toEqual([]);
        await page.pressInDialog(close);
        expect(page.title()).toBe(strings.questions.end.title);
        expect(note()).toBe("");
        await page.answer("no");
        expect(page.title()).toBe(strings.questions.file.title);
      });

      test("the form after a question says too that something waits", async () => {
        answers.seal_key = () => ({ ...info, selfSigned: true });
        const page = await startWithWork();
        await page.press(strings.sealKey.make);
        const note = () => page.dialog()?.querySelector(".waiting")?.textContent;
        await page.arrive("a");
        expect(note()).toBe(strings.waiting);
        await page.pressInDialog(strings.sealKey.replace.yes);
        expect(page.title()).toBe(strings.sealKey.makeTitle);
        expect(note()).toBe(strings.waiting);
        await page.pressInDialog(strings.dialog.cancel);
        expect(page.title()).toBe(strings.questions.file.title);
        expect(note()).toBe("");
      });
    });
  });

  describe("the end of the app", () => {
    test("after `yes`, that is said, and a file that waited isn't opened", async () => {
      const page = await startWithWork();
      await page.askToClose();
      await page.arrive("a");
      await page.answer("yes");
      expect(commands()).toEqual(["close_document"]);
      expect(page.messages()).toEqual([strings.closedForEnd]);
      expect(document.activeElement).toBe(page.find(strings.openPdf));
    });

    test("without unsaved work, the same goes for `closed`", async () => {
      actAsTheApp();
      const page = await start();
      const answer = later<string>();
      answers.close_document = () => answer.promise;
      await page.askToClose();
      await page.arrive("a");
      answer.resolve("closed");
      await pass();
      expect(commands()).toEqual(["close_document"]);
      expect(page.messages()).toEqual([strings.closedForEnd]);
    });

    test("after the button to close, a file that waits is opened", async () => {
      actAsTheApp();
      const page = await start();
      const answer = later<string>();
      answers.close_document = () => answer.promise;
      await acts.close(page);
      await page.arrive("a");
      answer.resolve("closed");
      await pass();
      expect(commands()).toEqual(["close_document", "open_dropped"]);
      expect(page.name()).toBe("2.pdf");
    });

    const failures: [name: string, outcome: () => unknown, text: string][] = [
      ["saving", () => "saving", strings.saveErrors.saving],
      ["an error", throwKind("other"), strings.closeFailed],
    ];
    test.each(
      kinds.flatMap((kind) => [
        [kind, ...failures[0]] as const,
        [kind, ...failures[1]] as const,
      ]),
    )("after `yes` (%s), %s leaves the document", async (kind, _name, outcome, text) => {
      const page = await startWithWork();
      await acts[kind](page);
      if (kind === "end") await page.arrive("a");
      invoke.mockClear();
      answers.close_document = outcome;
      await page.answer("yes");
      expect(commands()).toEqual(["close_document"]);
      expect(page.dialog()).toBeNull();
      expect(page.name()).toBe("1.pdf");
      expect(page.isLocked()).toBe(false);
      expect(page.messages()).toEqual([text]);
    });

    // The document is unheard when the person says "no", and a file waits.
    async function startToSayNo() {
      const page = await startUnheard();
      await page.askToClose();
      await page.arrive("a");
      expect(work()).toEqual([]);
      return page;
    }

    test("`no`: the values are accepted, and `yes` to the file opens it", async () => {
      const page = await startToSayNo();
      answers.set_values = () => {
        current = withWork();
        return null;
      };
      await page.answer("no");
      expect(work()).toEqual(["set_values", "close_document", "open_dropped"]);
      expect(page.title()).toBe(strings.questions.file.title);
      await page.answer("yes");
      expect(work().slice(3)).toEqual(["close_document", "open_dropped"]);
      expect(forced()).toEqual([false, true]);
      expect(page.name()).toBe("2.pdf");
    });

    test("`no`: they aren't, but the app has unsaved work", async () => {
      const page = await startToSayNo();
      current = withWork();
      await page.answer("no");
      // The values go before the file once more, and aren't accepted either.
      expect(work()).toEqual(["set_values", "close_document", "set_values"]);
      expect(forced()).toEqual([false]);
      expect(page.title()).toBe(strings.questions.file.title);
    });

    test("`no`: they aren't, and the app knows of no work", async () => {
      const page = await startToSayNo();
      await page.answer("no");
      expect(work()).toEqual(["set_values"]);
      expect(page.dialog()).toBeNull();
      expect(page.messages()).toEqual([strings.unsaved, strings.refused]);
      expect(page.name()).toBe("1.pdf");
    });

    test("`no`: they are accepted, and there is no unsaved work", async () => {
      const page = await startToSayNo();
      answers.set_values = () => null;
      await page.answer("no");
      expect(work()).toEqual(["set_values", "open_dropped"]);
      expect(page.name()).toBe("2.pdf");
    });

    test("`no`: if the app can't be told, the file is forgotten", async () => {
      const page = await startWithWork();
      await page.askToClose();
      await page.arrive("a");
      answers.close_document = throwKind("other");
      await page.answer("no");
      expect(commands()).toEqual(["close_document"]);
      expect(page.dialog()).toBeNull();
      expect(page.messages()).toEqual([strings.unsaved]);
    });
  });

  describe("a wish to end that is left in the app", () => {
    // Without unsaved work, so that the app doesn't forget it.
    async function failCopy(page: Page) {
      const copy = later<string>();
      answers.save_copy = () => copy.promise;
      await page.press(strings.toolbar.save);
      await page.askToClose();
      copy.reject({ kind: "unwritable" });
      await pass();
      expect(calls("close_document")).toEqual([]);
    }

    // The page after such a copy. From now on, the app answers as it does.
    async function startWithWish(now = contract(1)) {
      actAsTheApp();
      const page = await start();
      await failCopy(page);
      actAsTheApp();
      current = now;
      invoke.mockClear();
      return page;
    }

    async function endWith(page: Page, answer: "yes" | "no") {
      await page.askToClose();
      await page.answer(answer);
    }

    test.each<[string, (page: Page) => Promise<void>]>([
      ["a failed copy", failCopy],
      [
        "`no` without unsaved work",
        async (page) => {
          answers.set_values = noAnswer;
          enter(page.input(), "new");
          await pass();
          await endWith(page, "no");
        },
      ],
      [
        "`yes` that `saving` answered",
        async (page) => {
          current = withWork();
          answers.close_document = () => "saving";
          await endWith(page, "yes");
        },
      ],
      [
        "`yes` that an error answered",
        async (page) => {
          current = withWork();
          answers.close_document = throwKind("other");
          await endWith(page, "yes");
        },
      ],
      [
        "a call to close that failed",
        async (page) => {
          answers.close_document = throwKind("other");
          await page.askToClose();
        },
      ],
      [
        "`no` when `document` didn't answer",
        async (page) => {
          answers.document = throwKind("crashed");
          await endWith(page, "no");
        },
      ],
    ])("is forgotten before the button to close closes: after %s", async (_name, leave) => {
      actAsTheApp();
      const page = await start();
      await leave(page);
      expect(page.dialog()).toBeNull();
      expect(page.name()).toBe("1.pdf");

      actAsTheApp();
      current = contract(1);
      invoke.mockClear();
      await acts.close(page);
      expect(work()).toEqual(["set_values", "close_document"]);
      expect(forced()).toEqual([false]);
      expect(page.name()).toBeUndefined();
      expect(page.messages()).toEqual([]);
    });

    test("with unsaved work, the app forgets it without any values", async () => {
      const page = await startWithWish(withWork());
      await acts.close(page);
      expect(forced()).toEqual([false]);
      expect(page.title()).toBe(strings.questions.close.title);
      await page.answer("yes");
      expect(commands()).toEqual(["close_document", "close_document"]);
      expect(forced()).toEqual([false, true]);
    });

    test("if that call fails, the values are sent", async () => {
      const page = await startWithWish(withWork());
      answers.close_document = (args) => {
        if (!args?.force) throw { kind: "other" };
        return "closed";
      };
      await acts.close(page);
      expect(commands()).toEqual(["close_document", "set_values"]);
      expect(page.title()).toBe(strings.questions.close.title);
      await page.answer("yes");
      expect(commands().slice(2)).toEqual(["close_document"]);
      expect(page.name()).toBeUndefined();
    });

    test("if the app doesn't say whether there is unsaved work, the values are sent", async () => {
      const page = await startWithWish(withWork());
      answers.document = throwKind("crashed");
      await acts.close(page);
      expect(commands()).toEqual(["set_values"]);
      // Nobody knows, so it is asked.
      expect(page.title()).toBe(strings.questions.close.title);
      await page.answer("yes");
      expect(forced()).toEqual([true]);
      expect(page.name()).toBeUndefined();
    });

    test("if that call closes the document, it is closed", async () => {
      const page = await startWithWish(withWork());
      answers.close_document = () => {
        current = null;
        return "closed";
      };
      await acts.close(page);
      expect(commands()).toEqual(["close_document"]);
      expect(page.name()).toBeUndefined();
      expect(page.messages()).toEqual([]);
    });

    test.each<[Kind, string]>([
      ["open", "open_document"],
      ["file", "open_dropped"],
    ])("is forgotten after `yes` too (%s)", async (kind, command) => {
      const page = await startWithWish(withWork());
      await acts[kind](page);
      await page.answer("yes");
      expect(commands()).toEqual([command, "close_document", "close_document", command]);
      expect(forced()).toEqual([false, true]);
      expect(page.name()).toBe("2.pdf");
      unmount();
      invoke.mockClear();

      // The same if the app has no unsaved work any more.
      const other = await startWithWish(withWork());
      await acts[kind](other);
      current = contract(1);
      await other.answer("yes");
      expect(commands()).toEqual([command, "set_values", "close_document", command]);
      expect(forced()).toEqual([true]);
      expect(other.name()).toBe("2.pdf");
    });

    test("is over once later values are accepted", async () => {
      const page = await startWithWish();
      enter(page.input(), "new");
      await pass();
      invoke.mockClear();
      await acts.close(page);
      expect(commands()).toEqual(["close_document"]);
    });

    test("is over once a document was opened", async () => {
      const page = await startWithWish();
      await acts.open(page);
      expect(page.name()).toBe("2.pdf");
      invoke.mockClear();
      await acts.close(page);
      expect(commands()).toEqual(["close_document"]);
    });

    test("is over with the next one, before which nothing is sent", async () => {
      const page = await startWithWish();
      await page.askToClose();
      expect(commands()).toEqual(["close_document"]);
      expect(forced()).toEqual([false]);
      expect(page.name()).toBeUndefined();
    });

    test("isn't over once an image is accepted", async () => {
      stubDrawing();
      const page = await startWithWish();
      await makeSignature(page);
      invoke.mockClear();
      await acts.close(page);
      expect(commands()).toEqual(["set_values", "close_document"]);
    });
  });

  describe("during a save", () => {
    // The page while a copy of document 1 is being saved.
    async function startSaving(open?: DocumentView) {
      actAsTheApp();
      const page = await start(open);
      const copy = later<string>();
      answers.save_copy = () => copy.promise;
      await page.press(strings.toolbar.save);
      invoke.mockClear();
      const finish = async (outcome: string) => {
        copy.resolve(outcome);
        await pass();
      };
      const refuseIt = async () => {
        copy.reject({ kind: "unwritable" });
        await pass();
      };
      return { ...page, finish, refuseIt };
    }

    test("nothing is asked, and after `saved` the app ends without a question", async () => {
      const page = await startSaving();
      current = withWork();
      await page.askToClose();
      await page.arrive("a");
      expect(page.dialog()).toBeNull();
      expect(commands()).toEqual([]);
      current = contract(1);
      await page.finish("saved");
      expect(page.dialog()).toBeNull();
      expect(commands()).toEqual(["close_document"]);
      expect(forced()).toEqual([false]);
      expect(page.messages()).toEqual([strings.closedForEnd]);
    });

    test("after a cancelled one, it asks if there is unsaved work", async () => {
      const page = await startSaving();
      current = withWork();
      await page.askToClose();
      await page.finish("cancelled");
      expect(page.title()).toBe(strings.questions.end.title);
      expect(commands()).toEqual([]);
    });

    test.each<Kind>(["end", "file"])("after a failed one, the question says why (%s)", async (kind) => {
      const page = await startSaving();
      current = withWork();
      await acts[kind](page);
      await page.refuseIt();
      expect(page.title()).toBe(strings.questions[kind].title);
      expect(page.dialog()?.textContent).toContain(strings.saveErrors.unwritable);
      expect(page.messages()).toEqual([strings.unsaved, strings.saveErrors.unwritable]);
      expect(calls("close_document")).toEqual([]);
    });

    test("the reason stays when the end of the app takes the place of a file", async () => {
      const page = await startSaving();
      current = withWork();
      await page.arrive("a");
      await page.refuseIt();
      await page.askToClose();
      expect(page.title()).toBe(strings.questions.end.title);
      expect(page.dialog()?.textContent).toContain(strings.saveErrors.unwritable);
    });

    test("whoever changes a value after the wish isn't asked", async () => {
      const page = await startSaving();
      await page.askToClose();
      enter(page.input(), "new");
      current = withWork();
      await page.finish("saved");
      expect(page.dialog()).toBeNull();
      expect(commands()).toEqual(["set_values", "close_document"]);
      expect(forced()).toEqual([false]);
      expect(page.name()).toBe("1.pdf");
      expect(page.messages()).toEqual([strings.savedNotAll]);
      // The next time, it is a new wish.
      await page.askToClose();
      expect(page.title()).toBe(strings.questions.end.title);
    });

    test("whoever changed it before the last wish is asked", async () => {
      const page = await startSaving();
      await page.askToClose();
      enter(page.input(), "new");
      await page.askToClose();
      current = withWork();
      await page.finish("saved");
      expect(page.title()).toBe(strings.questions.end.title);
      expect(calls("close_document")).toEqual([]);
    });

    test("whoever changes an image after the wish isn't asked", async () => {
      stubDrawing();
      const sign = { "=sign": { kind: "signature", value: true } as const };
      const change = { id: 1, name: "1.pdf", hasSignature: true };
      const page = await startSaving(openView([signatureField("sign")], sign, change));
      await page.askToClose();
      await makeSignature(page);
      current = withWork();
      await page.finish("saved");
      expect(page.dialog()).toBeNull();
      expect(commands()).toEqual(["set_signature", "close_document"]);
      expect(forced()).toEqual([false]);
    });

    test("a change doesn't matter if the app has no unsaved work", async () => {
      const page = await startSaving();
      await page.askToClose();
      enter(page.input(), "new");
      await page.finish("saved");
      expect(commands()).toEqual(["set_values", "close_document"]);
      expect(page.name()).toBeUndefined();
    });

    test("a file is asked about all the same", async () => {
      const page = await startSaving();
      await page.askToClose();
      await page.arrive("a");
      enter(page.input(), "new");
      current = withWork();
      await page.finish("saved");
      expect(commands()).toEqual(["set_values", "close_document", "open_dropped"]);
      expect(page.title()).toBe(strings.questions.file.title);
    });

    test("a copy that fails while the editor is open leaves the focus there", async () => {
      actAsTheApp();
      const page = await start();
      const copy = later<string>();
      answers.save_copy = () => copy.promise;
      await page.press(strings.toolbar.save);
      await page.press(strings.editor.signature);
      copy.reject({ kind: "unusable", field: "=name" });
      await pass();
      expect(page.title()).toBe(strings.signature.title.signature);
      expect(page.input().getAttribute("aria-invalid")).toBe("true");
      expect(page.dialog()!.contains(document.activeElement)).toBe(true);
      expect(page.messages()).toEqual([strings.unusable]);
      const [line] = page.root.querySelectorAll(".messages p");

      await page.pressInDialog(strings.dialog.close);
      // Said again: another element, or it wouldn't be announced.
      expect(page.messages()).toEqual([strings.unusable]);
      expect(page.root.querySelector(".messages p")).not.toBe(line);
      // Nor does the marked place get the focus later.
      expect(document.activeElement).toBe(page.find(strings.editor.signature));
    });
  });

  describe("without `showModal`", () => {
    const prototype = HTMLDialogElement.prototype;
    const own = Object.getOwnPropertyDescriptor(prototype, "showModal");
    afterEach(() => {
      unmount();
      unmount = () => {};
      if (own) Object.defineProperty(prototype, "showModal", own);
    });

    test.each<[string, (page: Page) => Promise<void>, string]>([
      ["a question", acts.end, strings.questions.end.no],
      ["the editor", (page) => page.press(strings.editor.signature), strings.dialog.close],
      ["the form for a key", (page) => page.press(strings.sealKey.make), strings.dialog.cancel],
    ])("nothing behind %s can be used", async (_name, open, close) => {
      Object.defineProperty(prototype, "showModal", { value: undefined, configurable: true });
      actAsTheApp();
      answers.app_info = () => ({ version: "1.0.0", platform: "macos", updates: "inPlace" });
      update = { state: "available", version: "1.3.0", notes: null };
      const placed = [{ page: 1, rect: { x: 10, y: 300, width: 14, height: 14 }, kind: "check" }];
      const change = { id: 1, name: "1.pdf", placed: placed as Placed[] };
      const page = await start(openView([textField("name", { required: true })], {}, change));
      const { root, find } = page;
      // Now "Save anyway" and "Go back" are there too.
      await page.press(strings.toolbar.save);
      current = withWork();
      const opener = page.input();
      opener.focus();
      await open(page);
      const title = page.title();
      expect(title).toBeDefined();
      expect(page.isLocked()).toBe(true);
      expect(page.dialog()!.contains(document.activeElement)).toBe(true);

      const item = root.querySelector<HTMLElement>(".item")!;
      item.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
      const box = root.querySelector<HTMLInputElement>("main > p input[type=checkbox]")!;
      expect(box.checked).toBe(true);
      box.click();
      // Vue ignores a click in the same millisecond in which the button was made.
      await pass(1);
      for (const label of [
        strings.toolbar.close,
        strings.openPdf,
        strings.missing.save,
        strings.missing.back,
        strings.sealKey.import,
        strings.updates.install,
        strings.licences.button,
      ]) {
        find(label)!.click();
      }
      await pass();
      expect(commands()).toEqual([]);
      expect(root.querySelectorAll("dialog")).toHaveLength(1);
      expect(page.title()).toBe(title);
      expect(box.checked).toBe(true);
      expect(root.textContent).toContain(strings.missing.question);
      expect(find(strings.licences.button)?.getAttribute("aria-expanded")).toBe("false");
      expect(page.dialog()!.contains(document.activeElement)).toBe(true);

      await page.pressInDialog(close);
      expect(page.dialog()).toBeNull();
      expect(page.isLocked()).toBe(false);
      expect(calls("set_values")).toEqual([]);
      if (title === strings.questions.end.title) expect(document.activeElement).toBe(opener);
      find(strings.licences.button)!.click();
      await pass();
      expect(calls("licences")).toHaveLength(1);
    });

    test("with it, the inputs aren't disabled", async () => {
      const page = await startWithWork();
      await page.askToClose();
      expect(page.dialog()).not.toBeNull();
      expect(page.isLocked()).toBe(false);
    });
  });

  describe("the images", () => {
    test("one from before the page was loaded again is used, and that is said", async () => {
      const page = await start(contract(1, { hasSignature: true }));
      expect(page.root.textContent).toContain(strings.signature.fromBefore.signature);
      expect(page.root.textContent).not.toContain(strings.signature.fromBefore.initials);
      await page.press(strings.items.signature);
      expect(page.root.querySelectorAll(".item")).toHaveLength(1);
      expect(page.dialog()).toBeNull();
    });

    test("without one, placing it opens the editor, and the item has the focus later", async () => {
      const page = await start();
      expect(page.root.textContent).not.toContain(strings.signature.fromBefore.signature);
      await page.press(strings.items.initials);
      expect(page.title()).toBe(strings.signature.title.initials);
      await page.pressInDialog(strings.dialog.close);
      expect(page.dialog()).toBeNull();
      expect(document.activeElement).toBe(page.root.querySelector(".item"));
      expect(calls("set_signature")).toEqual([]);
    });

    test("the buttons for them are only there with a document", async () => {
      const page = await start(null);
      const { signature, initials } = strings.editor;
      expect([page.find(signature), page.find(initials)]).toEqual([undefined, undefined]);
      await page.press(strings.openPdf);
      await page.press(initials);
      expect(page.title()).toBe(strings.signature.title.initials);
    });
  });

  describe("the seal key", () => {
    const info = { subject: "Ada", issuer: "Ada", notAfter: "2031-01-15T12:00:00Z" };

    test("is read at the start, after a command for it and after a sealed copy", async () => {
      answers.seal_key = () => ({ ...info, selfSigned: true });
      answers.delete_seal_key = () => "done";
      const page = await start();
      expect(calls("seal_key")).toHaveLength(1);
      expect(page.root.textContent).toContain(strings.sealKey.subject("Ada"));
      await page.press(strings.toolbar.save);
      enter(page.dialog()!.querySelector<HTMLInputElement>("input[type=password]")!, "passphrase");
      await page.pressInDialog(strings.saveDialog.save);
      expect(calls("save_copy")).toMatchObject([{ seal: true, passphrase: "passphrase" }]);
      expect(calls("seal_key")).toHaveLength(2);

      answers.seal_key = () => null;
      await page.press(strings.sealKey.delete);
      await page.pressInDialog(strings.sealKey.askDelete.yes);
      expect(calls("seal_key")).toHaveLength(3);
      expect(page.find(strings.sealKey.export)).toBeUndefined();
      // Without one, there is no dialog.
      await page.press(strings.toolbar.save);
      expect(page.dialog()).toBeNull();
      expect(calls("save_copy")[1]).toMatchObject({ seal: false, passphrase: null });
    });

    test("until the app has said whether there is one, a copy waits for it", async () => {
      const key = later<unknown>();
      answers.seal_key = () => key.promise;
      answers.save_copy = () => "saved";
      const page = await start();
      await page.press(strings.toolbar.save);
      await page.press(strings.toolbar.save);
      expect(calls("save_copy")).toEqual([]);
      expect(page.dialog()).toBeNull();
      key.resolve({ ...info, selfSigned: true });
      await pass();
      expect(page.title()).toBe(strings.saveDialog.title);
      expect(calls("save_copy")).toEqual([]);
    });

    // The wish comes some steps after the answer about the key, with which the copy goes on.
    test("a copy that waited never begins beside a question, whose `no` is heard", async () => {
      const ways = new Set<string>();
      for (let steps = 0; steps < 40; steps++) {
        invoke.mockClear();
        const key = later<unknown>();
        answers.seal_key = () => key.promise;
        const page = await startWithWork();
        const copy = later<string>();
        answers.save_copy = () => copy.promise;
        await page.press(strings.toolbar.save);
        key.resolve(null);
        for (let step = 0; step < steps; step++) await Promise.resolve();
        await page.askToClose();
        const isCopied = calls("save_copy").length > 0;
        const isAsked = page.title() === strings.questions.end.title;
        ways.add(isCopied ? "copied" : "asked");
        expect([steps, isAsked]).toEqual([steps, !isCopied]);
        copy.resolve("cancelled");
        await pass();
        expect(page.title()).toBe(strings.questions.end.title);
        await page.answer("no");
        expect([steps, forced()]).toEqual([steps, [false]]);
        unmount();
      }
      unmount = () => {};
      expect(ways).toEqual(new Set(["asked", "copied"]));
    });

    test("nor one whose key is known only after the wish", async () => {
      const titles = new Set<string | undefined>();
      for (let steps = 0; steps < 40; steps++) {
        invoke.mockClear();
        const key = later<unknown>();
        answers.seal_key = () => key.promise;
        const page = await startWithWork();
        await page.press(strings.toolbar.save);
        const asked = page.askToClose();
        for (let step = 0; step < steps; step++) await Promise.resolve();
        // The question is being prepared, or it is there.
        titles.add(page.title());
        key.resolve(null);
        await asked;
        expect([steps, page.title()]).toEqual([steps, strings.questions.end.title]);
        await page.answer("no");
        // The copy isn't made later either.
        expect([steps, commands()]).toEqual([steps, ["close_document"]]);
        expect(forced()).toEqual([false]);
        unmount();
      }
      unmount = () => {};
      expect(titles).toEqual(new Set([undefined, strings.questions.end.title]));
    });

    test("nor one whose key is known only after the `no`, until that is heard", async () => {
      const ways = new Set<number>();
      for (let steps = 0; steps < 40; steps++) {
        invoke.mockClear();
        const key = later<unknown>();
        answers.seal_key = () => key.promise;
        const page = await startWithWork();
        const copy = later<string>();
        answers.save_copy = () => copy.promise;
        await page.press(strings.toolbar.save);
        await page.askToClose();
        const answered = page.answer("no");
        for (let step = 0; step < steps; step++) await Promise.resolve();
        key.resolve(null);
        await answered;
        const copies = calls("save_copy").length;
        ways.add(copies);
        const wanted = ["close_document", "save_copy"].slice(0, 1 + copies);
        expect([steps, commands()]).toEqual([steps, wanted]);
        expect(forced()).toEqual([false]);
        copy.resolve("cancelled");
        await pass();
        expect(page.title()).toBeUndefined();
        unmount();
      }
      unmount = () => {};
      expect(ways).toEqual(new Set([0, 1]));
    });

    test("one that is deleted while the dialog for saving opens is missed there", async () => {
      answers.seal_key = () => ({ ...info, selfSigned: true });
      const deleted = later<string>();
      answers.delete_seal_key = () => deleted.promise;
      const page = await start();
      await page.press(strings.sealKey.delete);
      await page.pressInDialog(strings.sealKey.askDelete.yes);
      await page.press(strings.toolbar.save);
      expect(page.title()).toBe(strings.saveDialog.title);
      const alert = () => page.dialog()?.querySelector("[role=alert]")?.textContent;
      expect(alert()).toBe("");
      answers.seal_key = () => null;
      deleted.resolve("done");
      await pass();
      expect(alert()).toBe(strings.sealErrors.noKey);
      expect(calls("save_copy")).toEqual([]);
      await page.pressInDialog(strings.saveDialog.save);
      expect(calls("save_copy")).toMatchObject([{ seal: false, passphrase: null }]);
    });

    test("one with another certificate than was shown is asked about again", async () => {
      answers.seal_key = () => ({ ...info, selfSigned: true });
      const page = await start();
      const type = () => {
        const input = page.dialog()!.querySelector<HTMLInputElement>("input[type=password]")!;
        enter(input, "a long passphrase");
      };
      await page.press(strings.toolbar.save);
      expect(page.dialog()?.textContent).toContain(strings.saveDialog.key(info.subject));
      answers.save_copy = () => {
        answers.seal_key = () => ({ ...info, subject: "Somebody else", selfSigned: true });
        throw { kind: "sealKey", error: { kind: "otherCertificate" } };
      };
      type();
      await page.pressInDialog(strings.saveDialog.save);
      const text = page.dialog()?.textContent;
      expect(text).toContain(strings.saveDialog.key("Somebody else"));
      expect(text).toContain(strings.sealErrors.otherCertificate);
      answers.save_copy = () => "saved";
      type();
      await page.pressInDialog(strings.saveDialog.save);
      expect(page.dialog()).toBeNull();
      expect(calls("save_copy")).toHaveLength(2);
    });

    test("one whose certificate can't be read any more is asked about again", async () => {
      answers.seal_key = () => ({ ...info, selfSigned: true });
      const page = await start();
      const type = () => {
        const input = page.dialog()!.querySelector<HTMLInputElement>("input[type=password]")!;
        enter(input, "a long passphrase");
      };
      await page.press(strings.toolbar.save);
      answers.save_copy = () => {
        answers.seal_key = () => {
          throw { kind: "unusable" };
        };
        throw { kind: "sealKey", error: { kind: "otherCertificate" } };
      };
      type();
      await page.pressInDialog(strings.saveDialog.save);
      const text = page.dialog()?.textContent;
      expect(text).toContain(strings.saveDialog.keyUnusable);
      expect(text).not.toContain(strings.saveDialog.key(info.subject));
      expect(text).toContain(strings.sealErrors.otherCertificate);
      // The app doesn't seal with a key that it couldn't show. Now it can read it again.
      const copy = later<string>();
      answers.save_copy = () => copy.promise;
      type();
      await page.pressInDialog(strings.saveDialog.save);
      // Both refusals have the same text, so the first one has to go before the second.
      const alert = () => page.dialog()?.querySelector("[role=alert]")?.textContent;
      expect(alert()).toBe("");
      answers.seal_key = () => ({ ...info, selfSigned: true });
      copy.reject({ kind: "sealKey", error: { kind: "otherCertificate" } });
      await pass();
      expect(page.dialog()?.textContent).toContain(strings.saveDialog.key(info.subject));
      expect(page.dialog()?.textContent).not.toContain(strings.saveDialog.keyUnusable);
      expect(alert()).toBe(strings.sealErrors.otherCertificate);
      const sealed = { seal: true, passphrase: "a long passphrase" };
      expect(calls("save_copy")).toMatchObject([sealed, sealed]);
      answers.save_copy = () => "saved";
      type();
      await page.pressInDialog(strings.saveDialog.save);
      expect(page.dialog()).toBeNull();
      expect(calls("save_copy")).toMatchObject([sealed, sealed, sealed]);
    });

    test("while it is read again, no key can be made and no copy is saved", async () => {
      answers.import_seal_key = () => "done";
      answers.save_copy = () => "saved";
      const page = await start();
      await page.press(strings.sealKey.import);
      const key = later<unknown>();
      answers.seal_key = () => key.promise;
      const inputs = page.dialog()!.querySelectorAll<HTMLInputElement>("input[type=password]");
      for (const input of [...inputs].slice(1)) enter(input, "a long passphrase");
      await page.pressInDialog(strings.sealKey.importButton);
      expect(page.dialog()).toBeNull();
      // The page still has the answer from before: that there is none.
      await page.press(strings.sealKey.make);
      expect(page.dialog()).toBeNull();
      await page.press(strings.toolbar.save);
      expect(calls("save_copy")).toEqual([]);
      key.resolve({ ...info, selfSigned: true });
      await pass();
      expect(page.title()).toBe(strings.saveDialog.title);
      await page.pressInDialog(strings.dialog.cancel);
      await page.press(strings.sealKey.make);
      expect(page.title()).toBe(strings.sealKey.replace.title);
    });

    test("one that the app can't describe can still be exported", async () => {
      answers.seal_key = throwKind("unusable");
      const page = await start();
      expect(page.root.textContent).toContain(strings.sealKey.unusable);
      expect(page.find(strings.sealKey.export)).toBeDefined();
    });

    test("after an error of the key, a question has the reason too", async () => {
      answers.seal_key = () => ({ ...info, selfSigned: true });
      const page = await startWithWork();
      const copy = later<string>();
      answers.save_copy = () => copy.promise;
      await page.press(strings.toolbar.save);
      enter(page.dialog()!.querySelector<HTMLInputElement>("input[type=password]")!, "wrong");
      await page.pressInDialog(strings.saveDialog.save);
      await page.askToClose();
      copy.reject({ kind: "sealKey", error: { kind: "wrongPassphrase" } });
      await pass();
      expect(page.title()).toBe(strings.saveDialog.title);
      await page.pressInDialog(strings.dialog.cancel);
      expect(page.title()).toBe(strings.questions.end.title);
      expect(page.dialog()?.textContent).toContain(strings.sealErrors.wrongPassphrase);
    });
  });

  test("no update is installed over work that the app may not know of", async () => {
    answers.app_info = () => ({ version: "1.0.0", platform: "macos", updates: "inPlace" });
    answers.install_update = () => null;
    update = { state: "available", version: "1.3.0", notes: null };
    const page = await startUnheard();
    // Vue ignores a click in the same millisecond in which the button was made.
    await pass(1);
    await page.press(strings.updates.install);
    expect(calls("install_update")).toEqual([]);
    expect(page.messages()).toEqual([strings.unsaved, strings.refused]);

    answers.set_values = () => null;
    enter(page.input(), "newer");
    await page.press(strings.updates.install);
    expect(calls("install_update")).toEqual([{ version: "1.3.0" }]);
  });

  describe("while an update is installed", () => {
    beforeEach(() => {
      answers.app_info = () => ({ version: "1.0.0", platform: "macos", updates: "inPlace" });
      update = { state: "available", version: "1.3.0", notes: null };
    });

    // Vue ignores a click in the same millisecond in which the button was made.
    async function startWithUpdate(open?: DocumentView | null) {
      const page = await start(open);
      await pass(1);
      return page;
    }

    test("nothing can be changed, from before the last values are sent", async () => {
      const sent = later<null>();
      answers.set_values = () => sent.promise;
      const installation = later<null>();
      answers.install_update = () => {
        update = { state: "downloading", percent: null };
        return installation.promise;
      };
      const page = await startWithUpdate();
      const before = page.input();
      enter(before, "typed");
      await page.press(strings.updates.install);
      expect(page.isLocked()).toBe(true);
      expect(calls("install_update")).toEqual([]);
      sent.resolve(null);
      await pass();
      expect(calls("install_update")).toHaveLength(1);
      expect(page.isLocked()).toBe(true);

      const edit = page.find(strings.editor.signature)!;
      expect(edit.getAttribute("aria-disabled")).toBe("true");
      await page.press(strings.editor.signature);
      expect(page.dialog()).toBeNull();
      await page.press(strings.toolbar.save);
      expect(calls("save_copy")).toEqual([]);

      // The app has refused it.
      update = { state: "failed", error: { kind: "installFailed" } };
      installation.reject({ kind: "installFailed" });
      await pass();
      expect(page.isLocked()).toBe(false);
      expect(edit.getAttribute("aria-disabled")).toBe("false");
      // Nothing was lost or sent twice.
      expect(page.input()).toBe(before);
      expect(before.value).toBe("typed");
      expect(calls("set_values")).toHaveLength(1);
    });

    test("it stays locked until the app starts again, or says that it failed", async () => {
      answers.install_update = () => {
        update = { state: "installing" };
        return null;
      };
      const page = await startWithUpdate();
      await page.press(strings.updates.install);
      await pass(5000);
      expect(calls("install_update")).toHaveLength(1);
      expect(page.isLocked()).toBe(true);
      update = { state: "failed", error: { kind: "installFailed" } };
      await pass(1000);
      expect(page.isLocked()).toBe(false);
    });

    test("a newer one than the one that was shown leaves nothing locked", async () => {
      const page = await startWithUpdate();
      update = { state: "available", version: "1.4.0", notes: null };
      await page.press(strings.updates.install);
      expect(calls("install_update")).toEqual([]);
      expect(page.isLocked()).toBe(false);
    });

    test("an automatic check that comes in between keeps nothing locked", async () => {
      const page = await startWithUpdate();
      update = { state: "checking" };
      await page.press(strings.updates.install);
      await pass();
      expect(calls("install_update")).toEqual([]);
      expect(page.isLocked()).toBe(false);
    });

    test("none is begun over work that the app knows of, so that it can be saved", async () => {
      const page = await startWithUpdate();
      current = withWork();
      await page.press(strings.updates.install);
      await pass();
      expect(calls("install_update")).toEqual([]);
      expect(page.messages()).toEqual([strings.unsaved]);
      expect(page.isLocked()).toBe(false);

      // Nor if nobody knows whether there is work.
      answers.document = noAnswer;
      await page.press(strings.updates.install);
      await pass();
      expect(calls("install_update")).toEqual([]);
      expect(page.isLocked()).toBe(false);
    });

    test.each(["downloading", "installing"] as const)(
      "a page that was loaded again meanwhile is locked too: %s",
      async (state) => {
        update = state === "downloading" ? { state, percent: 5 } : { state };
        const page = await start();
        await pass();
        expect(page.isLocked()).toBe(true);
        update = { state: "failed", error: { kind: "installFailed" } };
        await pass(1000);
        expect(page.isLocked()).toBe(false);
      },
    );

    test("none is begun before the app has said which document is open", async () => {
      const answer = later<DocumentView | null>();
      answers.document = () => answer.promise;
      const page = mountPage();
      await pass(1);
      await page.press(strings.updates.install);
      expect(calls("install_update")).toEqual([]);

      // The document is shown then, and can be changed and saved.
      answer.resolve(withWork());
      await pass();
      expect(page.name()).toBe("1.pdf");
      expect(page.isLocked()).toBe(false);
      expect(calls("install_update")).toEqual([]);
    });

    test("none is begun over the work of a document that couldn't be shown", async () => {
      answers.document = throwKind("crashed");
      const page = await startWithUpdate(null);
      expect(page.messages()).toEqual([strings.documentFailed]);
      // Nobody knows whether there is work.
      await page.press(strings.updates.install);
      expect(calls("install_update")).toEqual([]);
      expect(page.messages()).toEqual([strings.documentFailed]);

      // Now the app says so, and it is shown, so that it can be saved.
      answers.document = withWork;
      await page.press(strings.updates.install);
      expect(calls("install_update")).toEqual([]);
      expect(page.name()).toBe("1.pdf");
      expect(page.messages()).toEqual([strings.unsaved, strings.loadedAgain]);
      expect(page.isLocked()).toBe(false);
    });

    test("one can be installed without a document", async () => {
      answers.install_update = () => null;
      const page = await startWithUpdate(null);
      await page.press(strings.updates.install);
      expect(calls("install_update")).toEqual([{ version: "1.3.0" }]);
    });

    test("no seal key is made, replaced, exported or deleted", async () => {
      const notAfter = "2031-01-15T12:00:00Z";
      answers.seal_key = () => ({ subject: "Ada", issuer: "Ada", notAfter, selfSigned: true });
      answers.install_update = () => {
        update = { state: "installing" };
        return null;
      };
      const { make, import: bring, export: give, delete: remove } = strings.sealKey;
      const labels = [make, bring, give, remove];
      const page = await startWithUpdate();
      const held = () => labels.map((label) => page.find(label)!.getAttribute("aria-disabled"));
      expect(held()).toEqual(labels.map(() => "false"));
      await page.press(strings.updates.install);
      expect(held()).toEqual(labels.map(() => "true"));
      for (const label of labels) await page.press(label);
      expect(page.dialog()).toBeNull();
      expect(commands()).toEqual(["install_update"]);

      update = { state: "failed", error: { kind: "installFailed" } };
      await pass(1000);
      expect(held()).toEqual(labels.map(() => "false"));
    });

    test("none is installed behind a dialog, whose work would be lost", async () => {
      const page = await startWithUpdate();
      await page.press(strings.editor.signature);
      expect(page.dialog()).not.toBeNull();
      await page.press(strings.updates.install);
      expect(calls("install_update")).toEqual([]);
      expect(page.isLocked()).toBe(false);
    });
  });

  type Page = ReturnType<typeof mountPage>;
});

describe("a logged error", () => {
  const FRAMES =
    "run@tauri://localhost/assets/index-B_x1.js:1:23\nrun@tauri://localhost/assets/b.js:4:5";
  // So it is in the web view of Windows, after the name and the message.
  const LINES = `    at <anonymous>
    at run (http://tauri.localhost/assets/index-B_x1.js:1:23)
    at run (http://tauri.localhost/assets/b.js:4:5)`;

  function withStack<E extends Error>(error: E, stack: string | undefined): E {
    error.stack = stack;
    return error;
  }

  const logged = () => calls("page_error").map((args) => args?.text);

  test.each([
    "secret-text",
    "can't load https://example.com/private.js now",
    "can't load tauri://localhost/a",
    "can't load blob:tauri://localhost/a",
    "can't load data:text/html,private",
    "can't open /home/anna/My contract.pdf",
    "can't open '/a/b'",
    "/a/b: not found",
    "can't open C:\\Users\\Anna\\My contract.pdf",
    "can't open c:/Users/Anna",
    "can't open \\\\server\\share\\a",
    "first line\n/a/b\nlast line",
    "https://example.com/a and /b/c",
    "read and/or write failed: 1 / 2",
    "TypeError: a is undefined",
    // Like a place in the bundle.
    "at /assets/secret.js:1:2",
    "x".repeat(1_000_000),
  ])("has its kind and its place, but no text: sample %#", async (text) => {
    await reportError(text, "command");
    await reportError(withStack(new Error(text), FRAMES), "command");
    await reportError(withStack(new TypeError(text), `TypeError: ${text}\n${LINES}`), "command");
    // The stack still has the message of before.
    for (const message of ["", "other", "/assets/other.js:3:4"]) {
      for (const stack of [`Error: ${text}\n${LINES}`, `Error: ${text}`]) {
        const changed = withStack(new Error(text), stack);
        changed.message = message;
        await reportError(changed, "command");
      }
    }
    expect(logged()).toEqual([
      "unknown at command",
      "Error at index-B_x1.js:1:23",
      "TypeError at index-B_x1.js:1:23",
      ...Array(6).fill("Error at command"),
    ]);
  });

  test("a message that was cut doesn't give away the rest, which doesn't look like a frame", async () => {
    const text = "first line\n/assets/secret.js:1:2";
    const error = withStack(new Error(text), `Error: ${text}\n${LINES}`);
    error.message = "first line";
    await reportError(error, "command");
    expect(logged()).toEqual(["Error at command"]);
  });

  test("without a message, it has its place too", async () => {
    await reportError(withStack(new Error(), `Error\n${LINES}`), "command");
    expect(logged()).toEqual(["Error at index-B_x1.js:1:23"]);
  });

  test("without a place in the bundle, it has the name of where it was caught", async () => {
    for (const stack of [undefined, "", "run@file:///home/anna/secret-text.js:1:2"]) {
      await reportError(withStack(new RangeError("secret-text"), stack), "command");
    }
    expect(logged()).toEqual(Array(3).fill("RangeError at command"));
  });

  test.each([null, undefined, 1, { content: "secret-text" }])("%j is unknown", async (value) => {
    await reportError(value, "command");
    expect(logged()).toEqual(["unknown at command"]);
  });

  test("one that can't be described is no other error", async () => {
    const error = new Error("secret-text");
    Object.defineProperty(error, "stack", {
      get: () => {
        throw new Error("secret-text");
      },
    });
    await reportError(error, "command");
    expect(calls("page_error")).toEqual([]);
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

    const error = new TypeError("broken");
    expect(await reported("error", { error, message: "unused" })).toBe("TypeError at window error");
    expect(await reported("error", { error: null, message: "only text" })).toBe(
      "unknown at window error",
    );
    expect(await reported("unhandledrejection", { reason: error })).toBe(
      "TypeError at unhandled rejection",
    );
    expect(await reported("unhandledrejection", { reason: "refused" })).toBe(
      "unknown at unhandled rejection",
    );
    const reason = { content: "private" };
    expect(await reported("unhandledrejection", { reason })).toBe("unknown at unhandled rejection");

    const violation = (blockedURI: string) =>
      reported("securitypolicyviolation", { effectiveDirective: "script-src-elem", blockedURI });
    expect(await violation("inline")).toBe("csp script-src-elem");
    expect(await violation("https://example.com/private.js")).toBe("csp script-src-elem");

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
    expect(calls("page_error")[0]?.text).toBe("Error at component");
  });
});
