import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { createApp, h } from "vue";
import type { UpdateState } from "../api";
import { strings } from "../strings";
import { enter, later } from "../test/document";
import { choices, missingGlyph } from "./fonts";
import { crop, scale, toPng } from "./image";
import { useImages, type Which } from "./images";
import SignatureEditor from "./SignatureEditor.vue";
import { redraw } from "./strokes";

type Args = Record<string, unknown>;

// Takes the place of the Rust side.
const invoke = vi.hoisted(() => vi.fn<(command: string, args?: Args) => Promise<unknown>>());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

const texts = strings.signature;

let state: UpdateState;
let set: () => unknown;
let unmount = () => {};

// happy-dom draws nothing. Each PNG has another number, so that a test can tell them apart.
let pngs = 0;
let hasInk = true;
const decode = vi.fn<(blob: Blob) => Promise<unknown>>();
// A font is loaded once, by the first test that needs it, so this isn't emptied.
const addedFonts: { name: string; source: string }[] = [];

function newContext() {
  let text = "";
  return {
    font: "",
    strokeStyle: "",
    fillStyle: "",
    lineWidth: 0,
    clearRect: vi.fn(),
    beginPath: vi.fn(),
    arc: vi.fn(),
    fill: vi.fn(),
    stroke: vi.fn(),
    moveTo: vi.fn(),
    lineTo: vi.fn(),
    quadraticCurveTo: vi.fn(),
    drawImage: vi.fn(),
    fillText: vi.fn<(line: string, x: number, y: number) => void>((line) => {
      text = line;
    }),
    // Half as wide as high, for 240 pixels.
    measureText: (line: string) => ({ width: line.length * 120 }),
    getImageData: (_x: number, _y: number, width: number, height: number) => {
      // A box, which the font draws for what it doesn't know.
      const isUnknown = text === "☃" || text === "\u{10fffd}" || /\p{Cn}/u.test(text);
      const data = new Uint8ClampedArray(width * height * 4);
      if (hasInk) data.fill(isUnknown ? 90 : 120);
      return { data, width, height };
    },
  };
}
let context: ReturnType<typeof newContext>;

beforeEach(() => {
  vi.useFakeTimers();
  state = { state: "idle" };
  set = () => null;
  invoke.mockReset();
  invoke.mockImplementation(async (command) => {
    if (command === "set_signature") return set();
    if (command === "get_update_state") return state;
    if (command === "page_error") return null;
    throw new Error(`unexpected command: ${command}`);
  });

  pngs = 0;
  hasInk = true;
  context = newContext();
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(context as unknown as null);
  vi.spyOn(HTMLCanvasElement.prototype, "toBlob").mockImplementation((done) => {
    pngs += 1;
    done(new Blob([new Uint8Array([pngs])], { type: "image/png" }));
  });
  decode.mockReset();
  decode.mockImplementation(async () => ({ width: 100, height: 50, close: vi.fn() }));
  vi.stubGlobal("createImageBitmap", decode);
  vi.stubGlobal(
    "FontFace",
    class {
      constructor(
        readonly name: string,
        readonly source: string,
      ) {}
      async load() {
        return this;
      }
    },
  );
  Object.defineProperty(document, "fonts", { value: { add: (face: (typeof addedFonts)[number]) => addedFonts.push(face) }, configurable: true });
});
afterEach(() => {
  unmount();
  unmount = () => {};
  document.body.replaceChildren();
  Reflect.deleteProperty(document, "fonts");
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

// The number of each PNG that was sent.
function sent() {
  const calls = invoke.mock.calls.filter(([name]) => name === "set_signature");
  return calls.map(([, args]) => [args?.which, ...(args?.png as number[])]);
}

// The number of the PNG that was decoded last, for the preview.
async function previewed() {
  const all = decode.mock.calls;
  return [...new Uint8Array(await all[all.length - 1][0].arrayBuffer())];
}

// Lets everything run that is waiting for an answer. No time passes.
async function settle() {
  await vi.advanceTimersByTimeAsync(0);
}

function bitmap() {
  return { width: 40, height: 20, close: vi.fn() } as unknown as ImageBitmap;
}

function refuse(kind: string) {
  return () => {
    throw { kind };
  };
}

async function mount(images = useImages(), which: Which = "signature") {
  const onClose = vi.fn();
  const root = document.createElement("div");
  document.body.append(root);
  const app = createApp({ render: () => h(SignatureEditor, { which, images, onClose }) });
  app.mount(root);
  unmount = () => app.unmount();
  await settle();
  const button = (label: string) => {
    const buttons = [...root.querySelectorAll("button")];
    const found = buttons.find((button) => button.textContent?.trim() === label);
    if (!found) throw new Error(`no button: ${label}`);
    return found;
  };
  const current = root.querySelector<HTMLElement>(".current")!;
  return {
    root,
    images,
    onClose,
    button,
    dialog: root.querySelector("dialog")!,
    fieldset: root.querySelector("fieldset")!,
    preview: root.querySelector<HTMLElement>(".preview canvas")!,
    showsCurrent: () => !current.parentElement!.hidden,
    input: () => root.querySelector<HTMLInputElement>("input")!,
    select: () => root.querySelector("select")!,
    pad: () => root.querySelector<HTMLCanvasElement>(".draw canvas")!,
    type: async (text: string) => {
      enter(root.querySelector<HTMLInputElement>("input")!, text);
      await settle();
    },
    press: async (label: string) => {
      button(label).focus();
      button(label).click();
      await settle();
    },
    alerts: () =>
      [...root.querySelectorAll("[role=alert]")].map((alert) => alert.textContent).join(""),
    statuses: () =>
      [...root.querySelectorAll("[role=status]")].map((status) => status.textContent).join(""),
  };
}

function pointer(type: string, change: PointerEventInit = {}) {
  return new PointerEvent(type, { pointerId: 1, button: 0, bubbles: true, ...change });
}

async function stroke(pad: HTMLCanvasElement) {
  pad.dispatchEvent(pointer("pointerdown"));
  pad.dispatchEvent(pointer("pointermove", { button: -1, clientX: 5 }));
  pad.dispatchEvent(pointer("pointerup"));
  await settle();
}

// ------------------------------------------------------------------------------ typing

test("typing is the first way, and what the preview shows is sent", async () => {
  const { root, images, onClose, button, preview, type, press } = await mount();
  expect(root.querySelector("h2")?.textContent).toBe(texts.title.signature);
  expect(button(texts.typed).getAttribute("aria-pressed")).toBe("true");
  expect(button(texts.drawn).getAttribute("aria-pressed")).toBe("false");
  expect(preview.hidden).toBe(true);
  expect(button(texts.use).getAttribute("aria-disabled")).toBe("true");
  await press(texts.use);
  expect(sent()).toEqual([]);

  await type("Ada");
  expect(context.fillText).toHaveBeenLastCalledWith("Ada", 800, 300);
  expect(context.fillStyle).toBe("#000000");
  expect(preview.hidden).toBe(false);
  expect(button(texts.use).getAttribute("aria-disabled")).toBe("false");
  await type("Ada L");
  const shown = await previewed();
  await press(texts.use);
  expect(sent()).toEqual([["signature", ...shown]]);
  expect(images.picture.signature).toBe(await decode.mock.results[1].value);
  expect(onClose).toHaveBeenCalledTimes(1);
});

test("the initials are another image", async () => {
  const { root, images, type, press } = await mount(useImages(), "initials");
  expect(root.querySelector("h2")?.textContent).toBe(texts.title.initials);
  await type("AL");
  await press(texts.use);
  expect(sent()).toEqual([["initials", 1]]);
  expect([images.has("initials"), images.has("signature")]).toEqual([true, false]);
});

test("an older image never takes the place of a newer one", async () => {
  const { type, press, images } = await mount();
  const [older, newer] = [bitmap(), bitmap()];
  const first = later<unknown>();
  decode.mockReturnValueOnce(first.promise).mockResolvedValueOnce(newer);
  await type("Old");
  await type("New");
  first.resolve(older);
  await settle();
  expect(older.close).toHaveBeenCalledTimes(1);
  await press(texts.use);
  expect(sent()).toEqual([["signature", 2]]);
  expect(images.picture.signature).toBe(newer);
});

test("an image that isn't used is closed, and one that is used isn't", async () => {
  const { type, press } = await mount();
  const all = [bitmap(), bitmap(), bitmap()];
  for (const image of all) decode.mockResolvedValueOnce(image);
  await type("One");
  await type("Two");
  expect(all[0].close).toHaveBeenCalledTimes(1);
  await press(texts.use);
  await type("Three");
  unmount();
  unmount = () => {};
  expect(all[1].close).not.toHaveBeenCalled();
  expect(all[2].close).toHaveBeenCalledTimes(1);
});

test.each([
  ["W".repeat(135), texts.shorter],
  ["A☃B", texts.missing],
  ["\u200b", texts.visible],
])("typed text that can't be used is said (%#)", async (text, message) => {
  const { type, alerts, preview, press } = await mount();
  await type("Ada");
  await type(text);
  expect(alerts()).toBe(message);
  expect(preview.hidden).toBe(true);
  await press(texts.use);
  expect(sent()).toEqual([]);
  await type("Ada");
  expect(alerts()).toBe("");
  expect(preview.hidden).toBe(false);
});

test("a long name is on two lines", async () => {
  const { type, preview } = await mount();
  const name = "María del Carmen Fernández de la Vega Rodríguez";
  await type(name);
  const lines = context.fillText.mock.calls.slice(-2);
  expect(lines.map(([line]) => line).join(" ")).toBe(name);
  const size = parseFloat(context.font);
  expect((lines[1][2] - lines[0][2]) / size).toBeCloseTo(1.2);
  expect(preview.hidden).toBe(false);
});

test("the script fonts are of the app, and only for what they can draw", async () => {
  const { select, type } = await mount();
  expect(addedFonts.map((face) => face.name)).toEqual([
    "Pacifico",
    "Sacramento",
    "Yellowtail",
  ]);
  for (const face of addedFonts) {
    expect(face.source).toContain(`${face.name}.woff2`);
    // The content policy allows neither.
    expect(face.source).not.toMatch(/data:|blob:|https?:/);
  }
  const offered = () => [...select().options].map((option) => option.value);
  await type("Ada");
  expect(offered()).toEqual(["Pacifico", "Sacramento", "Yellowtail", "sans-serif", "serif"]);
  select().value = "Pacifico";
  select().dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
  expect(context.font).toMatch(/px Pacifico$/);

  // Nothing is drawn in a font that lacks it.
  await type("Nguyễn");
  expect(offered()).toEqual(["sans-serif", "serif"]);
  expect(select().value).toBe("sans-serif");
  expect(context.font).toMatch(/px sans-serif$/);
  expect(choices("Nguyễn", ["Pacifico"])).toEqual(["sans-serif", "serif"]);
});

test("a character that the font leaves blank is missing, but not a mark", () => {
  const draw = (alphaOf: (character: string) => number) => {
    context.getImageData = () => {
      const [character] = context.fillText.mock.calls[context.fillText.mock.calls.length - 1];
      const data = new Uint8ClampedArray([0, 0, 0, alphaOf(character)]);
      return { width: 1, height: 1, data };
    };
  };
  draw((character) => (character === "A" ? 3 : 0));
  expect(missingGlyph("AB", "serif")).toBe(true);
  expect(missingGlyph("A\u0301\u200d ", "serif")).toBe(false);
  draw((character) => (character === "\uffff" ? 0 : 255));
  expect(missingGlyph("☃", "serif")).toBe(true);
});

// ----------------------------------------------------------------------------- drawing

test("drawing with no stroke is refused", async () => {
  const { button, press, preview } = await mount();
  await press(texts.drawn);
  expect(button(texts.drawn).getAttribute("aria-pressed")).toBe("true");
  expect(preview.hidden).toBe(true);
  expect(button(texts.use).getAttribute("aria-disabled")).toBe("true");
  await press(texts.use);
  expect(sent()).toEqual([]);

  hasInk = false;
  await expect(toPng(document.createElement("canvas"))).rejects.toThrow("empty");
});

test("a stroke gives an image, and the next one or `Clear` takes it away", async () => {
  const { pad, press, preview, onClose } = await mount();
  await press(texts.drawn);
  await stroke(pad());
  expect(context.stroke).toHaveBeenCalled();
  // Not the colour of the text, which is light in the dark scheme.
  expect(context.strokeStyle).toBe("#000000");
  expect(preview.hidden).toBe(false);

  pad().dispatchEvent(pointer("pointerdown"));
  await settle();
  expect(preview.hidden).toBe(true);
  pad().dispatchEvent(pointer("pointerup"));
  await settle();
  expect(preview.hidden).toBe(false);

  await press(texts.clear);
  expect(preview.hidden).toBe(true);
  await press(texts.use);
  expect(sent()).toEqual([]);

  await stroke(pad());
  const shown = await previewed();
  await press(texts.use);
  expect(sent()).toEqual([["signature", ...shown]]);
  expect(onClose).toHaveBeenCalledTimes(1);
});

test("only the main button and one pointer draw", async () => {
  const { pad, press } = await mount();
  await press(texts.drawn);
  pad().dispatchEvent(pointer("pointerdown", { button: 2 }));
  pad().dispatchEvent(pointer("pointerup", { button: 2 }));
  await settle();
  expect(pngs).toBe(0);
  pad().dispatchEvent(pointer("pointerdown"));
  pad().dispatchEvent(pointer("pointerdown", { pointerId: 2 }));
  pad().dispatchEvent(pointer("pointerup", { pointerId: 2 }));
  await settle();
  expect(pngs).toBe(0);
  pad().dispatchEvent(pointer("pointerup"));
  await settle();
  expect(pngs).toBe(1);
});

test("another way to make it begins without an image", async () => {
  const { type, press, preview, pad, input } = await mount();
  await type("Ada");
  await press(texts.drawn);
  expect(preview.hidden).toBe(true);
  await stroke(pad());
  await press(texts.typed);
  expect(preview.hidden).toBe(true);
  expect(input().value).toBe("");
});

test("the strokes keep their form when the pad gets another size", () => {
  const pad = document.createElement("canvas");
  const strokes = [[{ x: 0.5, y: 0.25 }]];
  redraw(pad, strokes, 358, 200);
  expect(context.arc.mock.lastCall?.slice(0, 2)).toEqual([179, 89.5]);
  redraw(pad, strokes, 800, 300);
  expect(context.arc.mock.lastCall?.slice(0, 2)).toEqual([400, 200]);
  expect([pad.width, pad.height]).toEqual([800, 300]);
});

test("an image has only the part with ink, and at most 1600 by 600 pixels", () => {
  const data = new Uint8ClampedArray(20 * 10 * 4);
  data[(20 * 2 + 4) * 4 + 3] = 255;
  data[(20 * 6 + 11) * 4 + 3] = 1;
  const image = { data, width: 20, height: 10 } as unknown as ImageData;
  expect(crop(image)).toEqual({ left: 4, top: 2, width: 8, height: 5 });
  expect(scale(800, 100)).toEqual([800, 100]);
  expect(scale(3200, 800)).toEqual([1600, 400]);
  expect(scale(800, 1600)).toEqual([300, 600]);
});

// -------------------------------------------------------------------------- the answers

test("shows the image that is used now", async () => {
  const images = useImages();
  const before = bitmap();
  await images.set("signature", new Uint8Array([9]), before);
  const { root, showsCurrent } = await mount(images);
  expect(showsCurrent()).toBe(true);
  expect(context.drawImage).toHaveBeenCalledWith(before, 0, 0);
  expect(root.textContent).not.toContain(texts.fromBefore.signature);
  unmount();
  expect((await mount(images, "initials")).showsCurrent()).toBe(false);
});

test("says that an image from before the page was loaded again is used", async () => {
  const images = useImages();
  images.noteDocument({ hasSignature: true, hasInitials: false });
  const { root, showsCurrent } = await mount(images);
  expect(root.textContent).toContain(texts.fromBefore.signature);
  expect(showsCurrent()).toBe(false);
});

test("a refused image keeps it open, and there is no image any more", async () => {
  const images = useImages();
  await images.set("signature", new Uint8Array([9]), bitmap());
  const { onClose, type, press, preview, showsCurrent, alerts, button } = await mount(images);
  await type("Ada");
  set = refuse("refused");
  await press(texts.use);
  expect(onClose).not.toHaveBeenCalled();
  expect(alerts()).toBe(texts.refused.signature);
  expect(showsCurrent()).toBe(false);
  expect(preview.hidden).toBe(true);
  expect(images.picture.signature).toBeUndefined();
  expect(document.activeElement).toBe(button(texts.use));
  // The same one isn't sent again.
  await press(texts.use);
  expect(sent()).toHaveLength(2);

  set = () => null;
  await type("Ada L");
  expect(alerts()).toBe("");
  await press(texts.use);
  expect(onClose).toHaveBeenCalledTimes(1);
});

test("after a failure, the same image can be sent again", async () => {
  const { onClose, type, press, alerts, preview } = await mount();
  await type("Ada");
  set = () => {
    throw "private";
  };
  await press(texts.use);
  expect(onClose).not.toHaveBeenCalled();
  expect(alerts()).toBe(texts.unheard);
  expect(preview.hidden).toBe(false);
  set = () => null;
  await press(texts.use);
  expect(sent()).toEqual([
    ["signature", 1],
    ["signature", 1],
  ]);
  expect(onClose).toHaveBeenCalledTimes(1);
});

test("while the answer is out, nothing can be changed, sent or closed", async () => {
  const answer = later<null>();
  set = () => answer.promise;
  const { dialog, fieldset, onClose, type, press, statuses } = await mount();
  await type("Ada");
  await press(texts.use);
  expect(fieldset.disabled).toBe(true);
  expect(statuses()).toBe(strings.dialog.wait);
  await press(texts.use);
  await press(strings.dialog.close);
  dialog.dispatchEvent(new Event("cancel", { cancelable: true }));
  expect(onClose).not.toHaveBeenCalled();
  expect(sent()).toHaveLength(1);
  answer.resolve(null);
  await settle();
  expect(onClose).toHaveBeenCalledTimes(1);
  expect(fieldset.disabled).toBe(false);
  expect(statuses()).toBe("");
});

test("nothing can be drawn while the answer is out", async () => {
  const answer = later<null>();
  set = () => answer.promise;
  const { pad, press, preview } = await mount();
  await press(texts.drawn);
  await stroke(pad());
  await press(texts.use);
  await stroke(pad());
  expect(pngs).toBe(1);
  expect(preview.hidden).toBe(false);
  answer.resolve(null);
  await settle();
});

test("after `updating`, it is sent again only once the update has failed", async () => {
  state = { state: "installing" };
  set = refuse("updating");
  const { images, onClose, type, press, statuses } = await mount();
  await type("Ada");
  await press(texts.use);
  expect(statuses()).toBe(strings.updating);
  // What a copy waits for.
  const copy: { hasAll?: boolean } = {};
  void images
    .readyToCopy(() => true)
    .then((hasAll) => {
      copy.hasAll = hasAll;
    });
  await vi.advanceTimersByTimeAsync(5000);
  expect(sent()).toHaveLength(1);
  expect(copy.hasAll).toBeUndefined();
  await press(strings.dialog.close);
  expect(onClose).not.toHaveBeenCalled();

  state = { state: "failed", error: { kind: "installFailed" } };
  set = () => null;
  await vi.advanceTimersByTimeAsync(1000);
  expect(sent()).toHaveLength(2);
  expect(copy.hasAll).toBe(true);
  expect(onClose).toHaveBeenCalledTimes(1);
});

test("closing it changes nothing", async () => {
  const images = useImages();
  const before = bitmap();
  await images.set("signature", new Uint8Array([9]), before);
  const { dialog, onClose, type, press } = await mount(images);
  await type("Ada");
  await press(strings.dialog.close);
  dialog.dispatchEvent(new Event("cancel", { cancelable: true }));
  expect(onClose).toHaveBeenCalledTimes(2);
  expect(sent()).toHaveLength(1);
  expect(images.picture.signature).toBe(before);
  expect(images.changes("signature")).toBe(1);
});
