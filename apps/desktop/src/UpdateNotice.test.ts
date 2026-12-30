import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { createApp, h, shallowRef } from "vue";
import { parse } from "vue/compiler-sfc";
import type { AppInfo, UpdateError, UpdateState } from "./api";
import { strings } from "./strings";
import UpdateNotice from "./UpdateNotice.vue";

// Takes the place of the Rust side.
const invoke = vi.hoisted(() =>
  vi.fn<(command: string, args?: Record<string, unknown>) => Promise<unknown>>(),
);
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

const texts = strings.updates;
const available: UpdateState = { state: "available", version: "1.3.0", notes: "What changed" };
const newer: UpdateState = { state: "available", version: "1.4.0", notes: null };

// What the app says when it is asked.
let app: UpdateState;
let answers: Record<string, () => unknown>;
let unmount = () => {};

beforeEach(() => {
  vi.useFakeTimers();
  app = { state: "idle" };
  answers = {
    get_update_state: () => app,
    check_for_update: () => null,
    install_update: () => null,
    open_download_page: () => null,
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
  vi.useRealTimers();
});

function count(command: string) {
  return invoke.mock.calls.filter(([name]) => name === command).length;
}

// An answer that comes when the test says so.
function later<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

// Lets everything run that is waiting for an answer. No time passes.
async function settle() {
  await vi.advanceTimersByTimeAsync(0);
}

// Until the next question for the state was asked and answered.
async function nextPoll() {
  await vi.advanceTimersByTimeAsync(1000);
}

async function mount(updates?: AppInfo["updates"], beforeInstall?: () => Promise<boolean>) {
  const root = document.createElement("div");
  document.body.append(root);
  const mode = shallowRef(updates);
  const vue = createApp({
    render: () => h(UpdateNotice, { updates: mode.value, beforeInstall }),
  });
  vue.mount(root);
  unmount = () => vue.unmount();

  const status = root.querySelector<HTMLElement>("[role=status]")!;
  const heading = root.querySelector<HTMLElement>("h2")!;
  const labels = () =>
    [...root.querySelectorAll("button")].map((button) => button.textContent?.trim());
  const button = (label: string) => {
    const found = [...root.querySelectorAll("button")].find(
      (button) => button.textContent?.trim() === label,
    );
    if (!found) throw new Error(`no button: ${label}`);
    return found;
  };
  const press = async (label: string) => {
    // Vue ignores a click in the same millisecond in which the button was made.
    await vi.advanceTimersByTimeAsync(1);
    button(label).click();
    await settle();
  };
  const show = async (state: UpdateState) => {
    app = state;
    await nextPoll();
  };
  await settle();
  return { root, mode, status, heading, labels, button, press, show };
}

describe("each state", () => {
  test("off", async () => {
    const { root, status } = await mount("off");
    expect(status.textContent).toBe("This build doesn't update itself.");
    expect(root.querySelector("button")).toBeNull();
    await vi.advanceTimersByTimeAsync(10_000);
    expect(invoke).not.toHaveBeenCalled();
  });

  test("not known yet", async () => {
    const { root, mode, status, labels } = await mount();
    await nextPoll();
    expect(invoke).not.toHaveBeenCalled();
    expect(root.querySelector("button")).toBeNull();
    app = available;
    mode.value = "inPlace";
    await settle();
    expect(status.textContent).toBe(texts.available("1.3.0"));
    expect(labels()).toEqual([texts.check, texts.install]);
  });

  test("idle", async () => {
    const { status, labels } = await mount("inPlace");
    expect(status.textContent).toBe("");
    expect(labels()).toEqual([texts.check]);
  });

  test("up to date, after the user's own check", async () => {
    const { status, press, show } = await mount("inPlace");
    await press(texts.check);
    expect(count("check_for_update")).toBe(1);
    expect(status.textContent).toBe(texts.newest);
    await nextPoll();
    expect(status.textContent).toBe(texts.newest);

    // It is gone during the next check.
    const answer = later<null>();
    answers.check_for_update = () => answer.promise;
    await press(texts.check);
    expect(status.textContent).toBe(texts.checking);
    answer.resolve(null);
    await settle();
    expect(status.textContent).toBe(texts.newest);

    // Any other state ends it.
    await show({ state: "checking" });
    expect(status.textContent).toBe(texts.checking);
    await show({ state: "idle" });
    expect(status.textContent).toBe("");
  });

  test("checking", async () => {
    const { status, button, press, show } = await mount("inPlace");
    await show({ state: "checking" });
    expect(status.textContent).toBe(texts.checking);
    expect(button(texts.check).getAttribute("aria-disabled")).toBe("true");
    await press(texts.check);
    expect(count("check_for_update")).toBe(0);
    await show({ state: "idle" });
    expect(button(texts.check).getAttribute("aria-disabled")).toBe("false");
  });

  test("available in place", async () => {
    app = available;
    const { root, status, labels, press } = await mount("inPlace");
    expect(status.textContent).toBe(texts.available("1.3.0"));
    expect(root.querySelector(".notes")?.textContent).toBe("What changed");
    expect(labels()).toEqual([texts.check, texts.install]);
    expect(count("install_update")).toBe(0);
    await press(texts.install);
    expect(count("install_update")).toBe(1);
    // The app installs only the version the user agreed to.
    expect(invoke).toHaveBeenCalledWith("install_update", { version: "1.3.0" });
  });

  test("linux_offers_the_download_page", async () => {
    app = available;
    const { status, labels, press } = await mount("notice");
    expect(status.textContent).toBe(texts.available("1.3.0"));
    expect(labels()).toEqual([texts.check, texts.openPage]);
    await press(texts.openPage);
    expect(count("open_download_page")).toBe(1);
    expect(count("install_update")).toBe(0);
  });

  test("downloading", async () => {
    app = { state: "downloading", percent: null };
    const { root, status, labels, show } = await mount("inPlace");
    const progress = root.querySelector("progress")!;
    expect(status.textContent).toBe(texts.downloading);
    expect(progress.hasAttribute("value")).toBe(false);
    expect(progress.getAttribute("aria-label")).toBe(texts.progress);
    expect(labels()).toEqual([texts.check]);

    await show({ state: "downloading", percent: 0 });
    expect(progress.getAttribute("value")).toBe("0");
    await show({ state: "downloading", percent: 42 });
    expect(progress.getAttribute("value")).toBe("42");
    expect(progress.getAttribute("max")).toBe("100");
    await show({ state: "downloading", percent: null });
    expect(progress.hasAttribute("value")).toBe(false);
    expect(progress.isConnected).toBe(true);
  });

  test("installing", async () => {
    app = { state: "installing" };
    const { root, status, button } = await mount("inPlace");
    expect(status.textContent).toBe(texts.installing);
    expect(root.querySelector("progress")).toBeNull();
    expect(button(texts.check).getAttribute("aria-disabled")).toBe("true");
  });

  const errors: [UpdateError, string, boolean][] = [
    [{ kind: "offline" }, strings.updateErrors.offline, false],
    [{ kind: "badSignature" }, strings.updateErrors.badSignature, false],
    [{ kind: "tooLarge" }, strings.updateErrors.tooLarge, true],
    [{ kind: "insecure" }, strings.updateErrors.insecure, false],
    [{ kind: "busy" }, strings.updateErrors.busy, false],
    [{ kind: "installFailed" }, strings.updateErrors.installFailed, true],
    [{ kind: "appMoved", path: "/a/<b>" }, strings.updateErrors.appMoved("/a/<b>"), true],
    [{ kind: "other" }, strings.updateErrors.other, true],
  ];
  test.each(errors)("failed: %j", async (error, text, page) => {
    app = { state: "failed", error };
    const { status, labels, press } = await mount("inPlace");
    expect(text).not.toBe("");
    expect(status.textContent).toBe(text);
    expect(labels()).toEqual(page ? [texts.checkAgain, texts.openPage] : [texts.checkAgain]);
    await press(texts.checkAgain);
    expect(count("check_for_update")).toBe(1);
  });

  test("every error has its own text", () => {
    expect(errors.map(([error]) => error.kind).sort()).toEqual(
      Object.keys(strings.updateErrors).sort(),
    );
    expect(new Set(errors.map(([, text]) => text)).size).toBe(errors.length);
    expect(strings.updateErrors.appMoved("/a/b")).toContain("/a/b");
  });

  test("unfinished", async () => {
    app = { state: "unfinished" };
    const { status, labels, press } = await mount("inPlace");
    expect(status.textContent).toBe(texts.unfinished);
    expect(labels()).toEqual([texts.checkAgain, texts.openPage]);
    await press(texts.openPage);
    expect(count("open_download_page")).toBe(1);
  });
});

describe("the notes", () => {
  test("notes_are_plain_text", async () => {
    const notes = '<img src="x" onerror="alert(1)">\n<b>bold</b> &amp; {{ 1 + 1 }}';
    app = { state: "available", version: "1.3.0", notes };
    const { root } = await mount("inPlace");
    const shown = root.querySelector(".notes")!;
    expect(shown.textContent).toBe(notes);
    expect(shown.childElementCount).toBe(0);
    expect(root.querySelector("img, b")).toBeNull();
  });

  test.each([null, "", " \n"])("are left out if there are none: %j", async (notes) => {
    app = { state: "available", version: "1.3.0", notes };
    const { root, status } = await mount("inPlace");
    expect(status.textContent).toBe(texts.available("1.3.0"));
    expect(root.querySelector(".notes, h3")).toBeNull();
  });

  test("are cut, but not in the middle of a character", async () => {
    app = { state: "available", version: "1.3.0", notes: "x".repeat(6000) };
    const { root, show } = await mount("inPlace");
    expect(root.querySelector(".notes")?.textContent).toBe("x".repeat(5000));
    await show({ state: "available", version: "1.3.0", notes: "x".repeat(4999) + "😀" });
    expect(root.querySelector(".notes")?.textContent).toBe("x".repeat(4999));
  });
});

describe("installing", () => {
  test("install_is_pressed_once", async () => {
    const answer = later<null>();
    answers.install_update = () => answer.promise;
    app = available;
    const { root, button, labels, press, show } = await mount("inPlace");
    const install = button(texts.install);
    await vi.advanceTimersByTimeAsync(1);
    // The second click comes before the page could show that it is disabled.
    install.click();
    install.click();
    await settle();
    expect(install.disabled).toBe(true);
    await press(texts.install);
    await press(texts.check);
    expect(count("install_update")).toBe(1);
    expect(count("check_for_update")).toBe(0);

    await show({ state: "downloading", percent: 1 });
    expect(root.querySelector("progress")).not.toBeNull();
    expect(labels()).toEqual([texts.check]);

    // The app may not close now, so the update stays, and can be tried again.
    app = available;
    answer.reject({ kind: "other" });
    await settle();
    expect(button(texts.install).disabled).toBe(false);
    expect(count("page_error")).toBe(0);
  });

  test("asks for the state directly before", async () => {
    app = available;
    const { press } = await mount("inPlace");
    invoke.mockClear();
    await press(texts.install);
    const commands = invoke.mock.calls.map(([command]) => command);
    expect(commands).toEqual(["get_update_state", "install_update", "get_update_state"]);
  });

  test.each<[string, UpdateState, string]>([
    ["a newer version", newer, texts.available("1.4.0")],
    ["a check", { state: "checking" }, texts.checking],
    ["nothing", { state: "idle" }, ""],
    ["an error", { state: "failed", error: { kind: "offline" } }, strings.updateErrors.offline],
  ])("doesn't install what the user hasn't seen: %s", async (_, state, text) => {
    app = available;
    const { status, press } = await mount("inPlace");
    // Not asked for yet, so the page still shows the old one.
    app = state;
    expect(status.textContent).toBe(texts.available("1.3.0"));
    await press(texts.install);
    expect(count("install_update")).toBe(0);
    expect(status.textContent).toBe(text);
  });

  test("the newer version can be installed after it was shown", async () => {
    app = available;
    const { press } = await mount("inPlace");
    app = newer;
    await press(texts.install);
    expect(count("install_update")).toBe(0);
    await press(texts.install);
    expect(count("install_update")).toBe(1);
    expect(invoke).toHaveBeenCalledWith("install_update", { version: "1.4.0" });
  });

  test("nothing is installed while the app may lack work", async () => {
    app = available;
    let answer = later<boolean>();
    const beforeInstall = vi.fn(() => answer.promise);
    const { button, press } = await mount("inPlace", beforeInstall);
    invoke.mockClear();
    await press(texts.install);
    await press(texts.install);
    // It waits for this answer, before anything else.
    expect(beforeInstall).toHaveBeenCalledTimes(1);
    expect(invoke).not.toHaveBeenCalled();
    expect(button(texts.install).disabled).toBe(true);
    answer.resolve(false);
    await settle();
    expect(invoke).not.toHaveBeenCalled();
    expect(button(texts.install).disabled).toBe(false);

    answer = later<boolean>();
    await press(texts.install);
    answer.resolve(true);
    await settle();
    expect(beforeInstall).toHaveBeenCalledTimes(2);
    expect(count("install_update")).toBe(1);
  });

  test("doesn't install if the state can't be asked for", async () => {
    app = available;
    const { button, press } = await mount("inPlace");
    answers.get_update_state = () => {
      throw "refused";
    };
    await press(texts.install);
    expect(count("install_update")).toBe(0);
    expect(button(texts.install).disabled).toBe(false);
  });
});

describe("errors of the commands", () => {
  test("busy is ignored", async () => {
    const { status, press } = await mount("inPlace");
    answers.check_for_update = () => {
      app = { state: "checking" };
      throw { kind: "busy" };
    };
    await press(texts.check);
    expect(status.textContent).toBe(texts.checking);
    expect(count("page_error")).toBe(0);
  });

  test("a failed check isn't up to date", async () => {
    const { status, press } = await mount("inPlace");
    answers.check_for_update = () => {
      throw { kind: "offline" };
    };
    await press(texts.check);
    expect(status.textContent).toBe("");
  });

  test("anything else is logged", async () => {
    const { button, press } = await mount("inPlace");
    answers.check_for_update = () => {
      throw "not allowed";
    };
    await press(texts.check);
    expect(invoke).toHaveBeenCalledWith("page_error", {
      text: "unknown at check_for_update",
    });
    expect(button(texts.check).getAttribute("aria-disabled")).toBe("false");
  });

  test("a download page that doesn't open is shown", async () => {
    app = available;
    const { status, press } = await mount("notice");
    answers.open_download_page = () => {
      throw "refused";
    };
    await press(texts.openPage);
    expect(status.textContent).toContain(texts.openPageFailed);
    answers.open_download_page = () => null;
    await press(texts.openPage);
    expect(status.textContent).toBe(texts.available("1.3.0"));
  });

  test("a download page that didn't open is shown until the state is another", async () => {
    app = available;
    const { status, press, show } = await mount("notice");
    answers.open_download_page = () => {
      throw "refused";
    };
    await press(texts.openPage);
    expect(status.textContent).toContain(texts.openPageFailed);
    // A new object each time, as from the app.
    await show({ ...available });
    expect(status.textContent).toContain(texts.openPageFailed);

    // Each of these offers the page too, so the text isn't only hidden.
    const others: [UpdateState, string][] = [
      [newer, texts.available("1.4.0")],
      [{ state: "failed", error: { kind: "other" } }, strings.updateErrors.other],
      [{ state: "failed", error: { kind: "tooLarge" } }, strings.updateErrors.tooLarge],
      [{ state: "unfinished" }, texts.unfinished],
    ];
    for (const [state, text] of others) {
      await show(state);
      expect(status.textContent).toBe(text);
      await press(texts.openPage);
      expect(status.textContent).toContain(texts.openPageFailed);
    }
  });

  test("the same failure again is announced again", async () => {
    app = { state: "failed", error: { kind: "offline" } };
    const { status, press } = await mount("inPlace");
    expect(status.textContent).toBe(strings.updateErrors.offline);
    const answer = later<null>();
    answers.check_for_update = () => answer.promise;
    await press(texts.checkAgain);
    // A change of the text, also if the page never sees another state.
    expect(status.textContent).toBe(texts.checking);
    answer.reject({ kind: "offline" });
    await settle();
    expect(status.textContent).toBe(strings.updateErrors.offline);
  });
});

describe("asking for the state", () => {
  test("goes on once a second, also while an update is shown", async () => {
    app = available;
    const { status, show } = await mount("inPlace");
    expect(count("get_update_state")).toBe(1);
    await vi.advanceTimersByTimeAsync(999);
    expect(count("get_update_state")).toBe(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(count("get_update_state")).toBe(2);
    await show(newer);
    expect(status.textContent).toBe(texts.available("1.4.0"));
  });

  test("is one request at a time", async () => {
    const answer = later<UpdateState>();
    answers.get_update_state = () => answer.promise;
    const { press } = await mount("inPlace");
    await vi.advanceTimersByTimeAsync(5000);
    // This wants the state too, and has to wait.
    await press(texts.check);
    expect(count("check_for_update")).toBe(1);
    expect(count("get_update_state")).toBe(1);

    answers.get_update_state = () => app;
    answer.resolve({ state: "idle" });
    await settle();
    expect(count("get_update_state")).toBe(2);
    await nextPoll();
    expect(count("get_update_state")).toBe(3);
  });

  test("goes on after a failure, which is logged once", async () => {
    answers.get_update_state = () => {
      throw "refused";
    };
    const { status } = await mount("inPlace");
    await vi.advanceTimersByTimeAsync(5000);
    expect(count("get_update_state")).toBe(6);
    expect(count("page_error")).toBe(1);

    app = available;
    answers.get_update_state = () => app;
    await nextPoll();
    expect(status.textContent).toBe(texts.available("1.3.0"));
  });

  test("stops when the notice is gone", async () => {
    await mount("inPlace");
    await nextPoll();
    expect(count("get_update_state")).toBe(2);
    unmount();
    await vi.advanceTimersByTimeAsync(5000);
    expect(count("get_update_state")).toBe(2);
  });

  test("stops when the notice goes away during a request", async () => {
    const answer = later<UpdateState>();
    answers.get_update_state = () => answer.promise;
    await mount("inPlace");
    unmount();
    answer.resolve({ state: "idle" });
    await vi.advanceTimersByTimeAsync(5000);
    expect(count("get_update_state")).toBe(1);
  });
});

describe("for everyone", () => {
  test("notice_is_announced", async () => {
    const { root, mode, status, show } = await mount();
    expect(status.textContent).toBe("");
    mode.value = "inPlace";
    const states: UpdateState[] = [
      available,
      { state: "downloading", percent: 1 },
      { state: "failed", error: { kind: "offline" } },
      { state: "unfinished" },
    ];
    for (const state of states) {
      await show(state);
      // The same element as before, or it wouldn't be announced.
      expect(root.querySelector("[role=status]")).toBe(status);
      expect(status.textContent).not.toBe("");
      expect(status.querySelector("progress, .notes, button")).toBeNull();
    }
    expect(root.querySelectorAll("[role=status], [role=alert], [aria-live]")).toHaveLength(1);
  });

  test("a percentage isn't announced", async () => {
    app = { state: "downloading", percent: 1 };
    const { status, show } = await mount("inPlace");
    const [paragraph] = status.children;
    const before = status.innerHTML;
    await show({ state: "downloading", percent: 2 });
    expect(status.innerHTML).toBe(before);
    expect(status.children[0]).toBe(paragraph);
  });

  test("keyboard_reaches_everything", async () => {
    const { root, mode, show } = await mount("inPlace");
    const states: UpdateState[] = [
      { state: "idle" },
      available,
      { state: "downloading", percent: 1 },
      { state: "failed", error: { kind: "installFailed" } },
      { state: "unfinished" },
    ];
    for (const updates of ["inPlace", "notice"] as const) {
      mode.value = updates;
      for (const state of states) {
        await show(state);
        const buttons = [...root.querySelectorAll("button")];
        expect(buttons.length).toBeGreaterThan(0);
        for (const button of buttons) {
          expect(button.textContent?.trim()).not.toBe("");
          expect(button.hasAttribute("tabindex")).toBe(false);
        }
        // Nothing that only looks like a control.
        expect(root.querySelector("a, [role=button], [role=link], [onclick]")).toBeNull();
        // The notes can be scrolled, and the heading only takes the focus.
        const others = [...root.querySelectorAll("[tabindex]")];
        expect(others.map((element) => element.getAttribute("tabindex"))).toEqual(
          state === available ? ["-1", "0"] : ["-1"],
        );
        for (const element of root.querySelectorAll("[aria-labelledby]")) {
          const label = document.getElementById(element.getAttribute("aria-labelledby")!);
          expect(label?.textContent).not.toBe("");
          expect(label).not.toBeNull();
        }
      }
    }
  });

  test("the focus goes to the heading when the pressed button goes away", async () => {
    const answer = later<null>();
    answers.install_update = () => answer.promise;
    app = available;
    const { heading, press, show } = await mount("inPlace");
    await press(texts.install);
    expect(document.activeElement).toBe(heading);
    await show({ state: "downloading", percent: 1 });
    expect(document.activeElement).toBe(heading);
  });

  test("the focus goes to the heading when the app takes a button away", async () => {
    app = available;
    const { button, heading, show } = await mount("notice");
    button(texts.openPage).focus();
    await show({ state: "checking" });
    expect(document.activeElement).toBe(heading);
  });

  test("the focus stays where it can", async () => {
    const answer = later<null>();
    answers.check_for_update = () => answer.promise;
    const { button, press, show } = await mount("inPlace");
    const check = button(texts.check);
    await press(texts.check);
    await show({ state: "checking" });
    expect(document.activeElement).toBe(check);
    app = available;
    answer.resolve(null);
    await settle();
    expect(document.activeElement).toBe(check);

    // Nor is it taken from the rest of the page.
    const outside = document.createElement("button");
    document.body.append(outside);
    outside.focus();
    await show({ state: "installing" });
    expect(document.activeElement).toBe(outside);
  });
});

// The parts of Vue's syntax tree that are used here.
interface Part {
  type: number;
  name?: string;
  content?: string | { content: string };
  value?: { content: string };
  arg?: { content: string };
  exp?: { content: string };
  children?: Part[];
  props?: Part[];
  loc: { source: string };
}

const READ_OUT = ["aria-label", "aria-description", "aria-valuetext", "title", "alt", "placeholder"];

// The text in the template of a .vue file that isn't from strings.ts: between
// tags, in an attribute that people read, or quoted in an expression for one.
function ownTexts(source: string): string[] {
  const { descriptor, errors } = parse(source);
  const tree = descriptor.template?.ast as unknown as Part | undefined;
  if (errors.length > 0 || !tree) throw new Error("the file has no template that can be read");

  const hasText = (code?: { content: string }) => /["'`]/.test(code?.content ?? "");
  const isOwnText = (part: Part) => {
    switch (part.type) {
      case 2: // text
        return part.loc.source.trim() !== "";
      case 5: // {{ … }}
        return hasText(part.content as { content: string });
      case 6: // an attribute
        return READ_OUT.includes(part.name!) && !!part.value?.content.trim();
      case 7: // a directive
        return (
          (["text", "html"].includes(part.name!) ||
            (part.name === "bind" && (!part.arg || READ_OUT.includes(part.arg.content)))) &&
          hasText(part.exp)
        );
      default:
        return false;
    }
  };
  const search = (part: Part): string[] => [
    ...(isOwnText(part) ? [part.loc.source.trim()] : []),
    ...[...(part.props ?? []), ...(part.children ?? [])].flatMap(search),
  ];
  return search(tree);
}

describe("strings_are_in_one_file", () => {
  const files = import.meta.glob("./**/*.vue", { eager: true, query: "?raw", import: "default" });

  test("finds the files", () => {
    expect(Object.keys(files)).toEqual(
      expect.arrayContaining(["./App.vue", "./Licences.vue", "./UpdateNotice.vue"]),
    );
  });

  test.each(Object.entries(files))("%s", (_, source) => {
    expect(ownTexts(source)).toEqual([]);
  });

  // Shows that the search finds something.
  test.each([
    ["<p>Hello</p>", "Hello"],
    ["<p>{{ strings.a }} and more</p>", "and more"],
    ["<div v-if=\"a\"><p><b>Hello</b></p></div>", "Hello"],
    ["<template v-if=\"a\">Hello</template>", "Hello"],
    ["<p>&copy;</p>", "&copy;"],
    ["<p>{{ a ? 'Yes' : b }}</p>", "{{ a ? 'Yes' : b }}"],
    ["<p>{{ `Hello` }}</p>", "{{ `Hello` }}"],
    ['<a aria-label="Hello" />', 'aria-label="Hello"'],
    ['<a title="Hello" />', 'title="Hello"'],
    ['<img alt="Hello" />', 'alt="Hello"'],
    ['<input placeholder="Hello" />', 'placeholder="Hello"'],
    ["<a :title=\"'Hello'\" />", ":title=\"'Hello'\""],
    ["<a v-bind=\"{ title: 'Hello' }\" />", "v-bind=\"{ title: 'Hello' }\""],
    ["<a v-text=\"'Hello'\" />", "v-text=\"'Hello'\""],
  ])("finds the text in %s", (template, text) => {
    expect(ownTexts(`<template><main>${template}</main></template>`)).toEqual([text]);
  });

  test("allows everything else", () => {
    const template = `<main id="a" class="b">
      <!-- A comment -->
      <p v-if="a === 'b'" role="status">{{ strings.a }} {{ strings.b(c) }}</p>
      <img alt="" :title="strings.a" :class="'c'" />
    </main>`;
    expect(ownTexts(`<template>${template}</template>`)).toEqual([]);
  });
});
