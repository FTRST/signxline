import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { createApp } from "vue";
import { logError } from "./api";
import App from "./App.vue";
import { strings } from "./strings";

type Args = Record<string, unknown>;

// Takes the place of the Rust side.
const invoke = vi.hoisted(() => vi.fn<(command: string, args?: Args) => Promise<unknown>>());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

let answers: Record<string, (args?: Args) => unknown>;

beforeEach(() => {
  answers = {
    app_info: () => ({ version: "9.8.7", platform: "linux", updates: "off" }),
    get_settings: () => ({ autoCheck: true }),
    set_auto_check: () => null,
    page_ready: () => null,
    page_error: () => null,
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
    expect(buttons.map((button) => button.textContent?.trim())).toEqual([strings.licences.button]);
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
