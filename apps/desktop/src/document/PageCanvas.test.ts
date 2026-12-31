import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { createApp, h, shallowReactive } from "vue";
import { strings } from "../strings";
import { later, PAGE } from "../test/document";
import PageCanvas from "./PageCanvas.vue";

type Args = Record<string, unknown>;

// Takes the place of the Rust side.
const invoke = vi.hoisted(() => vi.fn<(command: string, args?: Args) => Promise<unknown>>());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

// What the app says when it is asked for an image.
let answer: (width: number) => unknown;
let unmount = () => {};
const draw = vi.fn();
const close = vi.fn();
const decode = vi.fn<(blob: Blob) => Promise<unknown>>();

beforeEach(() => {
  answer = () => new ArrayBuffer(8);
  invoke.mockReset();
  invoke.mockImplementation(async (command, args) => {
    if (command === "page_error") return null;
    if (command !== "page_image") throw new Error(`unexpected command: ${command}`);
    return answer(args?.width as number);
  });
  draw.mockReset();
  close.mockReset();
  decode.mockReset();
  decode.mockImplementation(async () => ({ width: 60, height: 80, close }));
  vi.stubGlobal("createImageBitmap", decode);
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue({
    drawImage: draw,
  } as unknown as null);
});
afterEach(() => {
  unmount();
  unmount = () => {};
  document.body.replaceChildren();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

// Lets everything run that is waiting for an answer.
function settle() {
  return new Promise((resolve) => setTimeout(resolve));
}

// The arguments of each request.
function requests() {
  return invoke.mock.calls.filter(([name]) => name === "page_image").map(([, args]) => args);
}

// One or more pages that share a line, as in the document.
function mount(change: Partial<typeof defaults> = {}, pages = [1]) {
  const state = shallowReactive({ ...defaults, ...change });
  let last = Promise.resolve();
  const inTurn = (job: () => Promise<void>) => {
    last = last.then(job);
  };
  const root = document.createElement("div");
  document.body.append(root);
  const app = createApp({
    render: () =>
      pages.map((page) =>
        h(
          PageCanvas,
          { document: 4, page, count: 3, size: PAGE, inTurn, ...state },
          { default: () => h("input") },
        ),
      ),
  });
  app.mount(root);
  unmount = () => app.unmount();
  return { root, state, canvas: root.querySelector("canvas")! };
}
const defaults = { width: 600, ratio: 2, wanted: true, kept: true };

test("shows the image, and what is in the slot over it", async () => {
  const { root, canvas } = mount();
  expect(canvas.getAttribute("role")).toBe("img");
  expect(canvas.getAttribute("aria-label")).toBe(strings.page(1, 3));
  expect(root.querySelector<HTMLElement>(".page")?.style.height).toBe("800px");
  expect(root.querySelector(".page > input")).not.toBeNull();
  await settle();
  expect(requests()).toEqual([{ document: 4, page: 1, width: 1200 }]);
  expect(decode.mock.calls[0][0].type).toBe("image/png");
  expect([canvas.width, canvas.height]).toEqual([60, 80]);
  expect(draw).toHaveBeenCalledTimes(1);
  expect(close).toHaveBeenCalledTimes(1);
  // No address of any kind.
  expect(root.querySelector("img, [src]")).toBeNull();
});

test("asks for nothing without a width, or when it isn't wanted", async () => {
  const { state } = mount({ width: 0 });
  await settle();
  expect(requests()).toEqual([]);
  state.wanted = false;
  state.width = 600;
  await settle();
  expect(requests()).toEqual([]);
  state.wanted = true;
  await settle();
  expect(requests()).toHaveLength(1);
  // Nor again for the same size.
  state.wanted = false;
  await settle();
  state.wanted = true;
  await settle();
  expect(requests()).toHaveLength(1);
});

test("another size is another image, and the old answer is dropped", async () => {
  const first = later<ArrayBuffer>();
  answer = (width) => (width === 1200 ? first.promise : new ArrayBuffer(16));
  const { state } = mount();
  await settle();
  state.width = 500;
  await settle();
  // One at a time.
  expect(requests()).toHaveLength(1);
  first.resolve(new ArrayBuffer(8));
  await settle();
  expect(requests().map((request) => request?.width)).toEqual([1200, 1000]);
  expect(decode).toHaveBeenCalledTimes(1);
  expect(decode.mock.calls[0][0].size).toBe(16);
  expect(draw).toHaveBeenCalledTimes(1);
});

test("an image that gets old while it is decoded isn't drawn", async () => {
  const image = later<unknown>();
  decode.mockImplementationOnce(() => image.promise);
  const { state } = mount();
  await settle();
  state.kept = state.wanted = false;
  await settle();
  image.resolve({ width: 60, height: 80, close });
  await settle();
  expect(draw).not.toHaveBeenCalled();
  expect(close).toHaveBeenCalledTimes(1);
});

test("pages ask one after the other, and one that isn't wanted any more doesn't", async () => {
  const first = later<ArrayBuffer>();
  answer = () => first.promise;
  const { state } = mount({}, [1, 2]);
  await settle();
  expect(requests().map((request) => request?.page)).toEqual([1]);
  state.wanted = false;
  await settle();
  first.resolve(new ArrayBuffer(8));
  await settle();
  expect(requests().map((request) => request?.page)).toEqual([1]);
  state.wanted = true;
  await settle();
  expect(requests().map((request) => request?.page)).toEqual([1, 2]);
});

test("gives the memory back, and gets the image again later", async () => {
  const { state, canvas } = mount();
  await settle();
  state.kept = state.wanted = false;
  await settle();
  expect([canvas.width, canvas.height]).toEqual([0, 0]);
  state.kept = state.wanted = true;
  await settle();
  expect(requests()).toHaveLength(2);
  expect(canvas.width).toBe(60);
});

test.each(["tooLarge", "refused"])("%s: the page is too large", async (kind) => {
  answer = () => {
    throw { kind };
  };
  const { root } = mount();
  await settle();
  expect(root.textContent).toContain(strings.pageTooLarge);
  expect(root.querySelector("button")).toBeNull();
  // The inputs are still there.
  expect(root.querySelector("input")).not.toBeNull();
});

test("any other error can be tried again, and the focus isn't lost", async () => {
  answer = () => {
    throw { kind: "crashed" };
  };
  const { root, canvas } = mount();
  await settle();
  expect(root.textContent).toContain(strings.pageFailed);
  // Not by itself.
  expect(requests()).toHaveLength(1);
  answer = () => new ArrayBuffer(8);
  const button = root.querySelector("button")!;
  button.focus();
  button.click();
  await settle();
  expect(requests()).toHaveLength(2);
  expect(root.textContent).not.toContain(strings.pageFailed);
  expect(canvas.width).toBe(60);
  expect(document.activeElement).toBe(canvas);
  // The app has logged its own error.
  expect(invoke.mock.calls.filter(([name]) => name === "page_error")).toEqual([]);
});

test("an image that can't be decoded is an error too", async () => {
  decode.mockRejectedValueOnce(new Error("broken"));
  const { root } = mount();
  await settle();
  expect(root.textContent).toContain(strings.pageFailed);
});

test("without a document, it says nothing", async () => {
  answer = () => {
    throw { kind: "noDocument" };
  };
  const { root } = mount();
  await settle();
  expect(root.textContent?.trim()).toBe("");
});
