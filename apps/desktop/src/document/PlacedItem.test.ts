import { afterEach, describe, expect, test, vi } from "vitest";
import { createApp, h, nextTick, shallowReactive } from "vue";
import type { Placed, Rect } from "../api";
import { strings } from "../strings";
import { enter, PAGE } from "../test/document";
import { MIN_SIZE } from "./geometry";
import PlacedItem from "./PlacedItem.vue";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

const RECT: Rect = { x: 100, y: 200, width: 50, height: 40 };

let unmount = () => {};
afterEach(() => {
  unmount();
  unmount = () => {};
  document.body.replaceChildren();
});

// Shows an item on a page of 600 points and 1200 pixels, and keeps what it changes.
function mount(kind: Placed["kind"] = "check", rect = RECT, picture?: ImageBitmap) {
  const state = shallowReactive({
    item: { id: 1, page: 2, rect, kind },
    locked: false,
    unusable: false,
    picture,
  });
  const changes: Partial<Placed>[] = [];
  const removed = vi.fn();
  const root = document.createElement("div");
  document.body.append(root);
  const app = createApp({
    render: () =>
      h(PlacedItem, {
        ...state,
        size: PAGE,
        width: 1200,
        onChange: (change: Partial<Placed>) => {
          changes.push(change);
          state.item = { ...state.item, ...change };
        },
        onRemove: removed,
      }),
  });
  app.mount(root);
  unmount = () => app.unmount();

  const item = root.querySelector<HTMLElement>(".item")!;
  const press = async (key: string, held: KeyboardEventInit = {}, target: HTMLElement = item) => {
    const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...held });
    target.dispatchEvent(event);
    await nextTick();
    return event.defaultPrevented;
  };
  const point = async (type: string, x: number, y: number, target: HTMLElement = item) => {
    const place = { clientX: x, clientY: y, pointerId: 1, button: 0 };
    target.dispatchEvent(new PointerEvent(type, { bubbles: true, cancelable: true, ...place }));
    await nextTick();
  };
  return { root, item, state, changes, removed, press, point };
}

test("lies at its place, and says what it is", () => {
  const { item } = mount();
  expect(item.style.left).toBe("200px");
  expect(item.style.top).toBe("400px");
  expect(item.style.width).toBe("100px");
  expect(item.style.height).toBe("80px");
  expect(item.getAttribute("role")).toBe("group");
  expect(item.getAttribute("tabindex")).toBe("0");
  expect(item.getAttribute("aria-label")).toBe(strings.itemOn(strings.items.check, 2));
  expect(item.getAttribute("aria-description")).toBe(strings.itemKeys);
});

describe("keys", () => {
  test.each<[string, KeyboardEventInit, Partial<Rect>]>([
    ["ArrowLeft", {}, { x: 99 }],
    ["ArrowRight", {}, { x: 101 }],
    ["ArrowUp", {}, { y: 199 }],
    ["ArrowDown", {}, { y: 201 }],
    ["ArrowLeft", { shiftKey: true }, { x: 90 }],
    ["ArrowDown", { shiftKey: true }, { y: 210 }],
    ["ArrowRight", { shiftKey: true, altKey: true }, { width: 51 }],
    ["ArrowLeft", { shiftKey: true, altKey: true }, { width: 49 }],
    ["ArrowDown", { shiftKey: true, altKey: true }, { height: 41 }],
    ["ArrowUp", { shiftKey: true, altKey: true }, { height: 39 }],
  ])("%s with %j", async (key, held, expected) => {
    const { changes, press } = mount();
    expect(await press(key, held)).toBe(true);
    expect(changes).toEqual([{ rect: { ...RECT, ...expected } }]);
  });

  test("it stays on its page", async () => {
    const corner = { x: 545, y: 755, width: 50, height: 40 };
    const { changes, press } = mount("check", corner);
    await press("ArrowRight", { shiftKey: true });
    await press("ArrowDown", { shiftKey: true });
    const last = { ...corner, x: 550, y: 760 };
    expect(changes[1]).toEqual({ rect: last });
    // Neither moves nor grows any further, and a growing one doesn't move.
    await press("ArrowRight");
    await press("ArrowRight", { shiftKey: true, altKey: true });
    await press("ArrowDown", { shiftKey: true, altKey: true });
    expect(changes).toHaveLength(2);
  });

  test("it doesn't get too small", async () => {
    const { changes, press } = mount("check", { ...RECT, width: MIN_SIZE });
    await press("ArrowLeft", { shiftKey: true, altKey: true });
    expect(changes).toEqual([]);
  });

  test("Delete and the button delete it", async () => {
    const { root, removed, press } = mount();
    expect(await press("Delete")).toBe(true);
    expect(removed).toHaveBeenCalledTimes(1);
    const button = root.querySelector("button")!;
    expect(button.getAttribute("aria-label")).toBe(strings.removeItem(strings.items.check));
    button.click();
    expect(removed).toHaveBeenCalledTimes(2);
  });

  test("other keys, and keys in the text, are left alone", async () => {
    const { root, changes, removed, press } = mount({ text: { value: "a", multiline: true } });
    expect(await press("a")).toBe(false);
    expect(await press("Tab")).toBe(false);
    expect(await press("ArrowLeft", { altKey: true })).toBe(false);
    expect(await press("ArrowLeft", { ctrlKey: true })).toBe(false);
    const input = root.querySelector("textarea")!;
    expect(await press("ArrowLeft", {}, input)).toBe(false);
    expect(await press("Delete", {}, input)).toBe(false);
    expect(await press("Delete", {}, root.querySelector("button")!)).toBe(false);
    expect(changes).toEqual([]);
    expect(removed).not.toHaveBeenCalled();
  });
});

describe("text", () => {
  test("is edited in place", async () => {
    const { root, changes } = mount({ text: { value: "a", multiline: true } });
    const input = root.querySelector("textarea")!;
    expect(input.value).toBe("a");
    expect(input.getAttribute("aria-label")).toBe(strings.items.text);
    enter(input, "a\nb");
    await nextTick();
    expect(changes).toEqual([{ kind: { text: { value: "a\nb", multiline: true } } }]);
    expect(input.value).toBe("a\nb");
  });

  test("a date has one line", () => {
    const { root, item, changes } = mount({ text: { value: "2026-12-29", multiline: false } });
    const input = root.querySelector("input")!;
    expect(item.getAttribute("aria-label")).toBe(strings.itemOn(strings.items.date, 2));
    expect(input.getAttribute("aria-label")).toBe(strings.items.date);
    enter(input, "29.12.2026");
    expect(changes).toEqual([{ kind: { text: { value: "29.12.2026", multiline: false } } }]);
  });
});

describe("the image", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  test.each(["signature", "initials"] as const)("is drawn for the %s", async (kind) => {
    const drawImage = vi.fn();
    const getContext = vi.spyOn(HTMLCanvasElement.prototype, "getContext");
    getContext.mockReturnValue({ drawImage } as unknown as null);
    const { root, item, state } = mount(kind);
    expect(root.querySelector("canvas")).toBeNull();
    expect(root.querySelector(".sign")?.textContent).toBe(strings.items[kind]);

    const picture = { width: 40, height: 20 } as unknown as ImageBitmap;
    state.picture = picture;
    await nextTick();
    const canvas = root.querySelector("canvas")!;
    expect(canvas.getAttribute("aria-hidden")).toBe("true");
    expect([canvas.width, canvas.height]).toEqual([40, 20]);
    expect(drawImage).toHaveBeenLastCalledWith(picture, 0, 0);
    expect(root.querySelector(".sign")).toBeNull();
    // A screen reader hears the same as before.
    expect(item.getAttribute("aria-label")).toBe(strings.itemOn(strings.items[kind], 2));

    state.picture = undefined;
    await nextTick();
    expect(root.querySelector(".sign")?.textContent).toBe(strings.items[kind]);
  });

  test("is for no other kind", () => {
    const { root } = mount("check", RECT, { width: 40, height: 20 } as unknown as ImageBitmap);
    expect(root.querySelector("canvas")).toBeNull();
    expect(root.querySelector(".sign")?.textContent).toBe(strings.checked);
  });
});

describe("the pointer", () => {
  test("moves it, and changes the values once at the end", async () => {
    const { item, changes, point } = mount();
    const capture = vi.spyOn(item, "setPointerCapture");
    await point("pointerdown", 10, 10);
    expect(capture).toHaveBeenCalledWith(1);
    await point("pointermove", 30, 50);
    expect(item.style.left).toBe("220px");
    expect(item.style.top).toBe("440px");
    expect(changes).toEqual([]);
    await point("pointerup", 50, 50);
    expect(changes).toEqual([{ rect: { ...RECT, x: 120, y: 220 } }]);
    expect(item.style.left).toBe("240px");
    // It is over.
    await point("pointermove", 90, 90);
    await point("pointerup", 90, 90);
    expect(changes).toHaveLength(1);
    expect(item.style.left).toBe("240px");
  });

  test("a drag that is cancelled changes nothing", async () => {
    const { item, changes, point } = mount();
    await point("pointerdown", 10, 10);
    await point("pointermove", 30, 50);
    await point("pointercancel", 30, 50);
    expect(item.style.left).toBe("200px");
    await point("pointerup", 30, 50);
    expect(changes).toEqual([]);
  });

  test("a click changes nothing", async () => {
    const { changes, point } = mount();
    await point("pointerdown", 10, 10);
    await point("pointerup", 10, 10);
    expect(changes).toEqual([]);
  });

  test("the corner changes the size, up to the edge of the page", async () => {
    const { root, changes, point } = mount();
    const corner = root.querySelector<HTMLElement>(".corner")!;
    expect(corner.getAttribute("aria-hidden")).toBe("true");
    await point("pointerdown", 0, 0, corner);
    await point("pointerup", 20, -40);
    expect(changes).toEqual([{ rect: { ...RECT, width: 60, height: 20 } }]);
    await point("pointerdown", 0, 0, corner);
    await point("pointerup", 5000, 0);
    expect(changes[1]).toEqual({ rect: { ...RECT, width: 500, height: 20 } });
  });

  test("in the text and on the button, nothing is dragged", async () => {
    const { root, changes, point } = mount({ text: { value: "a", multiline: true } });
    for (const selector of ["textarea", "button"]) {
      await point("pointerdown", 0, 0, root.querySelector<HTMLElement>(selector)!);
      await point("pointerup", 50, 50);
    }
    expect(changes).toEqual([]);
  });
});

test("while it is locked, nothing changes it, and it keeps the focus", async () => {
  const { item, state, changes, removed, press, point } = mount();
  item.focus();
  await point("pointerdown", 0, 0);
  await point("pointermove", 20, 20);
  state.locked = true;
  await nextTick();
  // The drag is over too.
  expect(item.style.left).toBe("200px");
  await point("pointerup", 20, 20);
  await point("pointerdown", 0, 0);
  await point("pointerup", 20, 20);
  await press("ArrowLeft");
  await press("Delete");
  expect(changes).toEqual([]);
  expect(removed).not.toHaveBeenCalled();
  expect(item.getAttribute("aria-disabled")).toBe("true");
  expect(document.activeElement).toBe(item);
});

test("one that can't be drawn has a mark", async () => {
  const { root, item, state } = mount({ text: { value: "\u0001", multiline: true } });
  expect(root.querySelector(".mark")).toBeNull();
  state.unusable = true;
  await nextTick();
  expect(root.querySelector(".mark")?.textContent).toBe(strings.unusableMark);
  expect(root.querySelector("textarea")?.getAttribute("aria-invalid")).toBe("true");
  expect(item.getAttribute("aria-description")).toContain(strings.unusableHint);
});
