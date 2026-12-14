import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { createApp } from "vue";
import Licences from "./Licences.vue";
import { strings } from "./strings";

// Takes the place of the Rust side.
const invoke = vi.hoisted(() => vi.fn<(command: string) => Promise<unknown>>());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

const texts = strings.licences;

// What the app says when it is asked for the texts.
let answer: () => unknown;
let unmount = () => {};

beforeEach(() => {
  answer = () => "The texts";
  invoke.mockReset();
  invoke.mockImplementation(async (command) => {
    if (command !== "licences") throw new Error(`unexpected command: ${command}`);
    return answer();
  });
});

afterEach(() => {
  unmount();
  unmount = () => {};
  document.body.replaceChildren();
});

function refuse(): never {
  throw "refused";
}

interface Question {
  resolve: (text: string | null) => void;
  reject: (reason: unknown) => void;
}

// Answers that come when the test says so, one for each question.
function later() {
  const questions: Question[] = [];
  answer = () => new Promise((resolve, reject) => questions.push({ resolve, reject }));
  return questions;
}

// Lets everything run that is waiting for an answer.
function settle() {
  return new Promise((resolve) => setTimeout(resolve));
}

function mount() {
  const root = document.createElement("div");
  document.body.append(root);
  const vue = createApp(Licences);
  vue.mount(root);
  unmount = () => vue.unmount();

  const button = root.querySelector("button")!;
  return {
    root,
    button,
    status: root.querySelector("[role=status]")!,
    shown: () => root.querySelector(".notes"),
    expanded: () => button.getAttribute("aria-expanded"),
    press: async () => {
      button.click();
      await settle();
    },
  };
}

test("opens and closes, and asks once", async () => {
  const { status, shown, expanded, press } = mount();
  await settle();
  expect(invoke).not.toHaveBeenCalled();
  expect(shown()).toBeNull();
  expect(expanded()).toBe("false");

  for (let time = 0; time < 2; time++) {
    await press();
    expect(shown()?.textContent).toBe("The texts");
    expect(expanded()).toBe("true");
    // The texts aren't read out.
    expect(status.textContent).toBe("");

    await press();
    expect(shown()).toBeNull();
    expect(expanded()).toBe("false");
  }
  expect(invoke.mock.calls).toEqual([["licences"]]);
});

test("the texts are plain text", async () => {
  const text = '<img src="x" onerror="alert(1)">\n\n  <b>bold</b> &amp; {{ 1 + 1 }}';
  answer = () => text;
  const { root, shown, press } = mount();
  await press();
  expect(shown()?.textContent).toBe(text);
  expect(shown()?.childElementCount).toBe(0);
  expect(root.querySelector("img, b")).toBeNull();
});

test("a build without the texts says so", async () => {
  answer = () => null;
  const { root, status, shown, press } = mount();
  for (let time = 0; time < 2; time++) {
    await press();
    expect(status.textContent).toBe(texts.none);
    expect(shown()).toBeNull();
    // Gone in between, so that it is announced again.
    await press();
    expect(status.textContent).toBe("");
  }
  expect(root.querySelector("[role=status]")).toBe(status);
  expect(invoke).toHaveBeenCalledTimes(1);
});

test("a failure is shown, and the next opening tries again", async () => {
  answer = refuse;
  const { root, status, shown, expanded, press } = mount();
  await press();
  expect(status.textContent).toBe(texts.failed);
  expect(shown()).toBeNull();
  expect(expanded()).toBe("true");
  await press();
  expect(status.textContent).toBe("");
  expect(invoke).toHaveBeenCalledTimes(1);

  const questions = later();
  await press();
  // Not the old failure while nobody knows yet.
  expect(status.textContent).toBe("");
  questions[0].resolve("The texts");
  await settle();
  expect(status.textContent).toBe("");
  expect(shown()?.textContent).toBe("The texts");
  expect(root.querySelector("[role=status]")).toBe(status);
  expect(invoke).toHaveBeenCalledTimes(2);
});

test("two quick presses ask once", async () => {
  const questions = later();
  const { button, shown, expanded, press } = mount();
  button.click();
  button.click();
  await settle();
  expect(expanded()).toBe("false");
  // Open again, and still without an answer.
  await press();
  expect(expanded()).toBe("true");
  expect(questions).toHaveLength(1);

  questions[0].resolve("The texts");
  await settle();
  expect(shown()?.textContent).toBe("The texts");
  expect(invoke).toHaveBeenCalledTimes(1);
});

test("an answer after the closing opens nothing", async () => {
  const questions = later();
  const { status, shown, press } = mount();
  await press();
  await press();
  questions[0].reject("refused");
  await settle();
  expect(status.textContent).toBe("");

  await press();
  await press();
  questions[1].resolve("The texts");
  await settle();
  expect(shown()).toBeNull();
  await press();
  expect(shown()?.textContent).toBe("The texts");
  expect(invoke).toHaveBeenCalledTimes(2);
});

test("a screen reader and the keyboard can use it", async () => {
  const { root, button, status, shown, press } = mount();
  // There from the start, or a change in it wouldn't be announced.
  expect(status).not.toBeNull();
  expect(status.textContent).toBe("");
  expect(root.querySelectorAll("button")).toHaveLength(1);
  expect(button.type).toBe("button");
  expect(button.textContent?.trim()).toBe(texts.button);
  const controlled = document.getElementById(button.getAttribute("aria-controls")!);
  expect(controlled?.contains(status)).toBe(true);

  await press();
  const region = shown()!;
  expect(controlled?.contains(region)).toBe(true);
  expect(status.contains(region)).toBe(false);
  expect(region.getAttribute("role")).toBe("region");
  expect(region.getAttribute("tabindex")).toBe("0");
  const name = document.getElementById(region.getAttribute("aria-labelledby")!);
  expect(name?.textContent?.trim()).toBe(texts.button);
});
