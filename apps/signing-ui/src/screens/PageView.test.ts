import { expect, test, vi } from "vitest";
import { ID, refused, at, field, openApp, opened, pages, press, settle, SESSION } from "../test/server.ts";

test.each([[1, 480], [2, 960], [3, 1600]])("far pages have no image and the image fits the screen at %sx", async (ratio, width) => {
  vi.stubGlobal("innerWidth", 390);
  vi.stubGlobal("devicePixelRatio", ratio);
  const { place, calls } = await openApp("/s/t", opened(at("fields")), { body: pages([], 200) });
  expect(place.querySelectorAll("h2")).toHaveLength(200);
  expect(place.querySelectorAll("img").length).toBeLessThanOrEqual(7);
  expect(place.querySelector("img")?.getAttribute("src")).toBe(`${SESSION}/documents/7/pages/1/image?width=${width}`);
  expect(calls).toHaveLength(2);
});

test.each([390, 320])("dense rows stay on their marks at %i px", async width => {
  vi.stubGlobal("innerWidth", width);
  const body = pages(Array.from({ length: 12 }, (_, i) => {
    const row = field(String(i));
    Object.assign(row.places[0], { width: 400, y: 100 + 24 * i });
    return row;
  }));
  Object.assign(body.documents[0].pages[0], { width: 612, height: 792 });
  const { place } = await openApp("/s/t", opened(at("fields")), { body });
  const rows = place.querySelectorAll<HTMLElement>(".target");
  expect(rows).toHaveLength(12);
  let end = 0;
  const scale = width / 612;
  rows.forEach(({ style }, i) => {
    const top = (100 + i * 24) * scale;
    expect(parseFloat(style.top)).toBeCloseTo(top);
    expect(parseFloat(style.left)).toBeCloseTo(20 * scale);
    expect(parseFloat(style.width)).toBeCloseTo(400 * scale);
    expect(parseFloat(style.height)).toBeCloseTo(20 * scale);
    const above = parseFloat(style.getPropertyValue("--above"));
    const below = parseFloat(style.getPropertyValue("--below"));
    expect(top - above).toBeGreaterThanOrEqual(end - 1e-8);
    expect(above).toBeGreaterThan(0);
    end = top + 20 * scale + below;
  });
});

test("read_only can leave and makes no statement about a signature", async () => {
  const redirect = "https://back.example/?event=viewing_complete";
  const { place, calls, replace } = await openApp("/signing/view/t", opened(at("read_only")),
    { body: pages() }, { body: { redirect } });
  expect(place.querySelector("input")?.readOnly).toBe(true);
  expect(place.textContent).not.toMatch(/nothing has been signed|finish|decline/i);
  await press(place, "Close");
  expect(calls[2].path).toBe(SESSION + "/later");
  expect(replace).toHaveBeenCalledWith(redirect);
});

test("measure the column before requesting an image, even on a wide screen", async () => {
  vi.stubGlobal("innerWidth", 1400);
  vi.stubGlobal("devicePixelRatio", 1);
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(928);
  const requests: string[] = [];
  const ImageElement = window.Image;
  vi.stubGlobal("Image", class extends ImageElement {
    override set src(value: string) {
      requests.push(value);
      super.src = value;
    }
  });
  await openApp("/s/t", opened(at("fields")), { body: pages() });
  expect(requests).toEqual([SESSION + "/documents/7/pages/1/image?width=960"]);
});

test("Next brings a far page into the window and drops the first image", async () => {
  const far = field("End");
  far.places[0].page = 200;
  const { place } = await openApp("/s/t", opened(at("fields")), { body: pages([far], 200) });
  await press(place, "Next");
  expect(place.querySelector('[data-page="0"] img')).toBeNull();
  expect(place.querySelector('[data-page="199"] img')).toBeTruthy();
  expect(place.querySelectorAll("img").length).toBeLessThanOrEqual(7);
  expect(document.activeElement).toBe(place.querySelector("input"));
});

test("the hit areas still contain their original check marks", async () => {
  vi.stubGlobal("innerWidth", 390);
  const fields = [80, 92].map(x => {
    const one = field(String(x), "checkbox", x);
    Object.assign(one.places[0], { width: 12, height: 12 });
    return one;
  });
  const { place } = await openApp("/s/t", opened(at("fields")), { body: pages(fields) });
  const boxes = place.querySelectorAll<HTMLElement>(".target");
  for (const [i, mark] of [40, 46].entries()) {
    const left = parseFloat(boxes[i].style.left);
    expect(left).toBe(mark);
    expect(boxes[i].style.width).toBe("6px");
    expect(boxes[i].style.getPropertyValue(i ? "--before" : "--after")).toBe("0px");
  }
});

test("retry replaces the broken image and loading renews the idle clock", async () => {
  vi.useFakeTimers();
  const { place } = await openApp("/s/t", opened(at("fields")), { body: pages() });
  const { answered } = await import("../api.ts");
  const image = place.querySelector("img")!;
  image.dispatchEvent(new Event("error"));
  await settle();
  vi.advanceTimersByTime(1000);
  const sent = Date.now();
  await press(place, "Try again");
  const retry = place.querySelector("img")!;
  expect(retry).toBeTruthy();
  expect(retry).not.toBe(image);
  vi.advanceTimersByTime(500);
  retry.dispatchEvent(new Event("load"));
  expect(answered.value).toEqual({ sent, received: Date.now() });
});

test("keyboard focus scrolls the field clear of the bar", async () => {
  const { place } = await openApp("/s/t", opened(at("fields")), { body: pages() });
  const scroll = vi.spyOn(place.querySelector(".target")!, "scrollIntoView");
  place.querySelector("input")!.focus();
  await vi.waitFor(() => expect(scroll).toHaveBeenCalledWith({ block: "center" }));
});

test.each([320, 390, 1280])("multiline values signal more and show every line on focus at %i", async width => {
  vi.stubGlobal("innerWidth", width);
  const body = pages();
  vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockReturnValue(60);
  const value = "first\nsecond\nthird";
  Object.values(body.values)[0].value = value;
  const { place } = await openApp("/s/t", opened(at("fields")), { body });
  expect(place.querySelector(".target .more")?.textContent).toBe("…");
  place.querySelector("textarea")!.focus();
  await settle();
  expect(place.querySelector(".target .full")?.textContent).toBe(value);
});

const pointer = (type: string) => new Event(type, { bubbles: true });
const later = () => new Promise(resolve => setTimeout(resolve));

test("the page doesn't move between a finger and its click", async () => {
  const { place } = await openApp("/s/t", opened(at("fields")), { body: pages() });
  const scroll = vi.spyOn(place.querySelector(".target")!, "scrollIntoView");
  const input = place.querySelector("input")!;
  // A browser gives a tap in this order.
  input.dispatchEvent(pointer("pointerdown"));
  input.dispatchEvent(pointer("pointerup"));
  input.focus();
  input.click();
  expect(scroll).not.toHaveBeenCalled();
  await later();
  expect(scroll).toHaveBeenCalledTimes(1);
});

test.each(["pointercancel", "blur"])("a press that ends in %s leaves nothing behind", async type => {
  const { place } = await openApp("/s/t", opened(at("fields")), { body: pages() });
  const scroll = vi.spyOn(place.querySelector(".target")!, "scrollIntoView");
  const input = place.querySelector("input")!;
  input.dispatchEvent(pointer("pointerdown"));
  input.focus();
  window.dispatchEvent(new Event(type));
  window.dispatchEvent(new Event("pointerup"));
  await later();
  expect(scroll).not.toHaveBeenCalled();
  input.blur();
  input.focus();
  await later();
  expect(scroll).toHaveBeenCalledTimes(1);
});

test("pointer focus scrolls only after release", async () => {
  const { place } = await openApp("/s/t", opened(at("fields")), { body: pages() });
  const target = place.querySelector<HTMLElement>(".target")!;
  const scroll = vi.spyOn(target, "scrollIntoView");
  const input = place.querySelector("input")!;
  input.dispatchEvent(pointer("pointerdown"));
  input.focus();
  await later();
  expect(scroll).not.toHaveBeenCalled();
  input.dispatchEvent(pointer("pointerup"));
  await later();
  expect(scroll).toHaveBeenCalledWith({ block: "center" });
});

test("the visible radio mark carries the invalid colour", async () => {
  const { readFileSync } = await import("node:fs");
  const source = readFileSync("src/screens/PageView.vue", "utf8");
  expect(source.match(/input\[type=radio\]\[aria-invalid=true\]::before\)\s*\{[^}]+/u)?.[0]).toContain("var(--danger)");
});

test("focused outputs and selects can exceed the mark width", async () => {
  const { default: source } = await import("./PageView.vue?raw");
  expect(source.match(/:is\(input:not[^{}]*select, output[^{}]*\{[^}]+/)?.[0]).toContain("max-width: none");
});

test("fields near the sheet foot open upwards", async () => {
  vi.stubGlobal("innerWidth", 390);
  vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockReturnValue(300);
  const body = pages();
  body.fields[0].places[0].y = 735;
  const { place } = await openApp("/s/t", opened(at("fields")), { body });
  place.querySelector("input")!.focus();
  await settle();
  expect(place.querySelector(".target.up")).toBeTruthy();
});

test("expanded text lets a tap reach the control underneath", async () => {
  const { default: source } = await import("./PageView.vue?raw");
  expect(source.match(/\.target :deep\(\.full\)\s*\{[^}]+/)?.[0]).toContain("pointer-events: none");
});

test("a lower field that still fits expands down", async () => {
  const body = pages();
  body.fields[0].places[0].y = 600;
  vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockReturnValue(50);
  const { place } = await openApp("/s/t", opened(at("fields")), { body });
  place.querySelector("input")!.focus();
  await settle();
  expect(place.querySelector(".target.up")).toBeNull();
});

test("usable waits for the first page image and a paint", async () => {
  const { place } = await openApp("/s/t", opened(at("fields")), { body: pages([field("First")], 2) });
  const mark = vi.spyOn(performance, "mark");
  const frames: FrameRequestCallback[] = [];
  vi.stubGlobal("requestAnimationFrame", (fn: FrameRequestCallback) => frames.push(fn));
  const images = place.querySelectorAll("img");
  images[1].dispatchEvent(new Event("load"));
  expect(frames).toHaveLength(0);
  images[0].dispatchEvent(new Event("load"));
  expect(mark).not.toHaveBeenCalledWith("usable");
  expect(frames).toHaveLength(1);
  frames.shift()!(0);
  expect(mark).not.toHaveBeenCalledWith("usable");
  frames.shift()!(1);
  expect(mark).toHaveBeenCalledWith("usable");
});

test("a frame fetches page and signature images with its secret and releases both", async () => {
  const create = vi.spyOn(URL, "createObjectURL").mockReturnValueOnce("blob:one").mockReturnValueOnce("blob:two");
  const revoke = vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => {});
  const body = pages([field("mark", "signHere")]);
  body.values.mark.value = { adopted: "ink" };
  const { place, calls, run } = await openApp("/signing/view/t",
    { body: { id: ID, secret: "frame-key", state: at("fields") } },
    { body }, { body: "image" }, { body: "image" });
  await settle();
  expect(calls.slice(2).map(c => c.path).sort()).toEqual([
    expect.stringContaining(SESSION + "/documents/7/pages/1/image?width="), SESSION + "/signatures/ink",
  ]);
  for (const call of calls.slice(2)) expect(call.headers.get("authorization")).toBe("Bearer frame-key");
  expect(create).toHaveBeenCalledTimes(2);
  expect([...place.querySelectorAll("img")].map(img => img.src).sort()).toEqual(["blob:one", "blob:two"]);
  await run(async () => at("done"));
  await settle();
  expect(revoke).toHaveBeenCalledWith("blob:one");
  expect(revoke).toHaveBeenCalledWith("blob:two");
});

test("an expired frame clears its secret even when an image is the first refusal", async () => {
  const { state } = await openApp("/signing/view/t",
    { body: { id: ID, secret: "frame-key", state: at("fields") } },
    { body: pages() }, refused(401, "session_over"));
  await settle();
  expect(state.value.step).toBe("over");
  expect(sessionStorage.getItem(SESSION)).toBeNull();
});
