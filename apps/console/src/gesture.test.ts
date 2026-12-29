import { createApp, h, nextTick } from "vue";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Box } from "../../page-layout/index.ts";
import { accept, clearSession, type PlaceEdit, type Session, type Snapshot } from "./api";
import { commitBox, dragged, pointOn, stepped } from "./gesture";
import Pages from "./Pages.vue";
import { enqueue, fields, flush, keep, placeable, ready, track, work } from "./queue";

const letter = { width: 612, height: 792 };
const box: Box = { x: 100, y: 200, width: 140, height: 40 };

it("gesture rounds once and only at the end", () => {
  expect(commitBox({ ...box, x: 10.49, y: 10.5 }, letter)).toEqual({ ...box, x: 10, y: 11 });
  expect(commitBox({ ...box, x: 472 }, letter)).toEqual({ ...box, x: 472 });
  for (const bad of [{ x: 473 }, { y: 753 }, { x: -1 }, { width: 0 }]) expect(commitBox({ ...box, ...bad }, letter)).toBeUndefined();
});

it("gesture finds the same place at every zoom and scroll", () => {
  for (const factor of [0.5, 1, 1.75]) {
    for (const [left, top] of [[0, 0], [-300, -951.5]]) {
      const sheet = { left, top, width: letter.width * factor, height: letter.height * factor };
      const at = (x: number, y: number) => pointOn({ x: left + x * factor, y: top + y * factor }, sheet, letter);
      const moved = dragged(box, "move", at(110, 210), at(130, 215));
      expect(commitBox(moved, letter)).toEqual({ ...box, x: 120, y: 205 });
      expect(commitBox(dragged(box, "size", at(240, 240), at(310, 0), 40 / 140), letter)).toEqual({ ...box, width: 210, height: 60 });
    }
  }
  expect(stepped(box, "ArrowRight", false)).toEqual({ ...box, x: 101 });
  expect(stepped(box, "ArrowRight", true)).toEqual({ ...box, x: 110 });
  expect(stepped(box, "ArrowUp", true)).toEqual({ ...box, y: 190 });
  expect(stepped(box, "a", false)).toBeUndefined();
});

const field = { id: "f", type: "signHere", ownerId: "1", documentId: "1", page: 1, label: "Here", source: "ordinary", props: { required: true, scale: 1 }, box };
const anchor = { ...field, id: "g", source: "anchor", query: "Sign", box: { ...box, y: 400 } };
const none = { defaults: true, remind: false, delay: 0, repeat: 0, expire: false, days: 0, warn: 0 };
const people = [["1", "Mina", true], ["2", "Jo", true], ["3", "Copy", false]].map(([id, name, eligible]) => ({ id, name, eligible }));
const snap = (revision: string, all: object[]) => ({ id: "a", revision, version: revision, rights: ["save", "place"], subject: "", message: "",
  notice: none, defaults: none, people, missing: [], dependencies: [], held: [], locks: [], fields: all,
  documents: [{ id: "1", name: "Terms", revision: "d1", state: "ready", pages: 2 }],
  fieldTypes: [{ type: "signHere", width: 140, height: 40, scaled: true }, { type: "text", width: 120, height: 17, scaled: false }],
}) as unknown as Snapshot;

let root: HTMLElement;
let app: ReturnType<typeof createApp>;
let batches: PlaceEdit[][];
let hold: Promise<void> | undefined;
let now: object[];
// The server lists them in reading order.
let reorder = false;
const settle = async () => { await new Promise(done => setTimeout(done)); await nextTick(); };
const find = <T extends HTMLElement>(css: string) => root.querySelector<T>(css)!;
const button = (text: string) => [...root.querySelectorAll("button")].find(b => b.textContent!.startsWith(text))!;
const overlay = () => find<HTMLButtonElement>(".sheet button.field");
// The page is shown at 100 %, 4/3 CSS pixels to a unit, scrolled up by 90.
const at = (x: number, y: number) => ({ clientX: 30 + x * 4 / 3, clientY: -90 + y * 4 / 3 });
const pointer = async (on: Element, name: string, x: number, y: number, pointerType = "mouse") => {
  on.dispatchEvent(new PointerEvent("pointer" + name, { bubbles: true, button: 0, pointerId: 1, pointerType, ...at(x, y) }));
  await nextTick();
};
const press = async (on: Element, key: string, shiftKey = false) => {
  on.dispatchEvent(new KeyboardEvent("keydown", { key, shiftKey, bubbles: true, cancelable: true }));
  await settle();
};
const said = () => find("[role=status]").textContent;

beforeEach(async () => {
  batches = [];
  hold = undefined;
  reorder = false;
  now = [field, anchor];
  root = document.body.appendChild(document.createElement("div"));
  vi.stubGlobal("fetch", vi.fn(async (path: string, options: RequestInit) => {
    const url = new URL(path, "https://host.test");
    const json = (value: unknown) => ({ ok: true, status: 200, json: async () => value });
    if (url.pathname.endsWith("/pages")) return json({ pages: [1, 2].map(number => ({ number, ...letter, widths: [480] })) });
    if (url.pathname.endsWith("/image")) return { ok: true, status: 200, blob: async () => new Blob(["x"]) };
    await hold;
    const { edits } = JSON.parse(options.body as string) as { edits: PlaceEdit[] };
    batches.push(edits);
    for (const { op: _, ...edit } of edits) {
      const id = edit.id ?? "n" + batches.length;
      const old = now.find(f => (f as typeof field).id === id) ?? { label: "", source: "ordinary", props: {} };
      const made = { ...old, ...edit, id };
      now = now.includes(old) && !reorder ? now.map(f => f === old ? made : f) : [...now.filter(f => f !== old), made];
    }
    const revision = String(batches.length + 1);
    return json({ ref: { kind: "envelope", id: "a", revision }, snapshot: snap(revision, now) });
  }));
  accept({ account: "42", scope: "one", csrf: "t", rights: ["list"] } as unknown as Session);
  keep("one", 60000);
  track(snap("1", now));
  app = createApp({ render: () => h(Pages, { snapshot: work("a")!.base!, work: work("a")! }) });
  app.mount(root);
  await settle();
  const zoom = find<HTMLSelectElement>("[name=zoom]");
  zoom.value = "100";
  zoom.dispatchEvent(new Event("change"));
  await settle();
  find(".sheet").getBoundingClientRect = () => ({ left: 30, top: -90, width: 816, height: 1056 }) as DOMRect;
});
afterEach(() => {
  app.unmount();
  root.remove();
  keep();
  clearSession();
  vi.unstubAllGlobals();
});

it("gesture saves a drag once, when it ends", async () => {
  await pointer(overlay(), "down", 110, 210);
  for (let i = 1; i <= 20; i++) await pointer(overlay(), "move", 110 + i, 210.2);
  expect(batches).toEqual([]);
  expect(parseFloat(overlay().style.left)).toBeCloseTo(160, 3);
  await pointer(overlay(), "up", 130.4, 210.2);
  await settle();
  expect(batches).toEqual([[{ op: "place", id: "f", type: "signHere", ownerId: "1", documentId: "1", page: 1, box: { ...box, x: 120 } }]]);
  expect(said()).toContain("Signature: Page 1, 1.67 in from the left");

  // Escape drops it, and so does a place where it doesn't fit.
  await pointer(overlay(), "down", 130, 210);
  for (let i = 1; i <= 20; i++) await pointer(overlay(), "move", 130 + i, 300);
  await press(overlay(), "Escape");
  await pointer(overlay(), "up", 200, 300);
  await pointer(overlay(), "down", 130, 210);
  await pointer(overlay(), "up", 130, 210);
  expect(said()).toContain("Cancelled");
  await pointer(overlay(), "down", 130, 210);
  await pointer(overlay(), "move", 600, 210);
  await pointer(overlay(), "up", 600, 210);
  await settle();
  expect(said()).toContain("doesn't fit");
  expect(batches).toHaveLength(1);
  expect(overlay().style.left).toBe("160px");
});

it("gesture lets a finger scroll and drag by the handle", async () => {
  await pointer(overlay(), "down", 110, 210, "touch");
  await pointer(overlay(), "move", 150, 210, "touch");
  await pointer(overlay(), "up", 150, 210, "touch");
  expect(batches).toEqual([]);
  overlay().click();
  await nextTick();
  const [move, size] = root.querySelectorAll(".handles button");
  await pointer(move, "down", 100, 245, "touch");
  await pointer(move, "move", 105, 250, "touch");
  await pointer(move, "up", 105, 250, "touch");
  await settle();
  await pointer(size, "down", 200, 260, "touch");
  await pointer(size, "move", 270, 260, "touch");
  await pointer(size, "up", 270, 260, "touch");
  await settle();
  expect(batches.map(([e]) => e.box)).toEqual([{ ...box, x: 105, y: 205 }, { x: 105, y: 205, width: 210, height: 60 }]);
});

it("gesture moves with the keyboard and keeps what is typed during a save", async () => {
  reorder = true;
  let open = () => {};
  hold = new Promise(done => { open = done; });
  overlay().focus();
  await press(overlay(), "ArrowRight");
  await press(overlay(), "ArrowRight", true);
  await press(overlay(), "ArrowRight");
  expect(batches).toEqual([]);
  expect(fields(work("a")!)[0].box.x).toBe(112);
  expect([placeable(work("a")!), ready(work("a")!)]).toEqual([true, false]);
  open();
  await vi.waitFor(() => expect(work("a")!.state).toBe("saved"));
  expect(batches.map(([e]) => e.box.x)).toEqual([101, 112]);
  await settle();
  // It comes after the other one now, and keeps the focus.
  expect(document.activeElement).toBe(root.querySelectorAll(".sheet button.field")[1]);
  await press(root.querySelectorAll(".sheet button.field")[0], "ArrowRight");
  expect(batches).toHaveLength(2);
});

it("gesture adds by tap, by drag and in the middle", async () => {
  const type = find<HTMLSelectElement>("[name=type]");
  type.value = "text";
  type.dispatchEvent(new Event("change"));
  const who = find<HTMLSelectElement>("[name=for]");
  expect([...who.options].map(o => o.value)).toEqual(["1", "2"]);
  who.value = "2";
  who.dispatchEvent(new Event("change"));
  await nextTick();
  button("Drag onto").click();
  await nextTick();
  expect(said()).toContain("Now choose a place");
  find(".sheet").dispatchEvent(new MouseEvent("click", { bubbles: true, ...at(160, 108.5) }));
  await settle();
  const text = { op: "place", type: "text", ownerId: "2", documentId: "1", page: 1 };
  expect(batches[0]).toEqual([{ ...text, box: { x: 100, y: 100, width: 120, height: 17 } }]);
  expect(find(".marked").textContent).toBe("Text");

  const palette = button("Drag onto");
  await pointer(palette, "down", 300, -40);
  await pointer(palette, "move", 300, 300);
  expect(find(".ghost").textContent).toBe("Text");
  await pointer(palette, "up", 300, 308.5);
  palette.click();
  await settle();
  expect(batches[1][0].box).toEqual({ x: 240, y: 300, width: 120, height: 17 });
  // The click after the drag didn't start another one.
  find(".sheet").dispatchEvent(new MouseEvent("click", { bubbles: true, ...at(300, 300) }));
  await pointer(palette, "down", 300, -40);
  await pointer(palette, "move", 300, -30);
  await pointer(palette, "up", 300, -30);
  await settle();
  expect(batches).toHaveLength(2);
  button("Add in the middle").click();
  await settle();
  expect(batches[2][0].box).toEqual({ x: 246, y: 388, width: 120, height: 17 });
});

it("gesture takes exact numbers and leaves placed texts alone", async () => {
  const [first, second] = root.querySelectorAll<HTMLElement>("li button");
  second.click();
  await settle();
  expect(root.querySelector("fieldset")).toBeNull();
  expect(root.textContent).toContain("Placed at the text “Sign”");
  first.click();
  await settle();
  expect(find<HTMLInputElement>("[name=height]").disabled).toBe(true);
  for (const [name, value] of [["on", "2"], ["x", "7"], ["width", "70"]]) {
    const input = find<HTMLInputElement>(`[name=${name}]`);
    input.value = value;
    input.dispatchEvent(new Event(input.tagName === "SELECT" ? "change" : "input"));
  }
  button("Apply").click();
  await settle();
  expect(batches[0][0]).toMatchObject({ id: "f", ownerId: "1", page: 2, box: { x: 7, y: 200, width: 70 } });
  expect(find<HTMLInputElement>("[name=page]").value).toBe("2");
});

it("gesture waits for changes that move fields themselves", async () => {
  enqueue("a", [{ op: "removePerson", id: "2", deleteIds: [], assign: [] }]);
  await nextTick();
  expect(placeable(work("a")!)).toBe(false);
  expect(root.textContent).not.toContain("Add in the middle");
  await flush("a");
});
