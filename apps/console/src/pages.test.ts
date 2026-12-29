import { createApp, h, nextTick, shallowRef } from "vue";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { imageWidth, pagePoint, scale } from "../../page-layout/index.ts";
import vectors from "../../page-layout/vectors.json";
import { accept, clearSession, type PageInfo, type Session, type Snapshot } from "./api";
import { plan, windowOf } from "./pages";
import Pages from "./Pages.vue";

const page = (number: number, more: Partial<PageInfo> = {}): PageInfo =>
  ({ number, width: 612, height: 792, widths: [480, 960, 1600], ...more });

it("same_box keeps a field where it is through both ways", () => {
  expect(pagePoint(170, 20, 600, 300, 10)).toBe(290);
  expect(vectors.map(v => v.rotate)).toEqual([0, 90, 180, 270]);
  for (const { width, height, box } of vectors) {
    for (const [edge, factor] of [[20, 0.5], [-340.5, 1.75], [0, 96 / 72]]) {
      const shown = scale(box, factor);
      const back = (at: number, extent: number) => pagePoint(at + edge + 3, edge, extent, extent * factor, 3 / factor);
      expect(back(shown.x, width)).toBeCloseTo(box.x, 9);
      expect(back(shown.y, height)).toBeCloseTo(box.y, 9);
      expect(shown.width / factor).toBeCloseTo(box.width, 9);
      expect(shown.height / factor).toBeCloseTo(box.height, 9);
    }
  }
  expect([imageWidth(480, 1), imageWidth(480, 2), imageWidth(481, 2)]).toEqual([480, 960, 1600]);
});

it("pages plans the shown page first and stays in the budget", () => {
  const letters = [1, 2, 3].map(n => page(n));
  expect(plan(letters, 2, 1600).map(p => [p.page, p.width])).toEqual([[2, 1600], [3, 1600], [1, 1600]]);
  // A longer page leaves less for its neighbours, then nothing.
  const long = [page(1), page(2, { height: 2400 }), page(3)];
  expect(plan(long, 2, 960).map(p => [p.page, p.width])).toEqual([[2, 960], [3, 960], [1, 960]]);
  expect(plan(long, 2, 1600)).toEqual([{ page: 2, width: 960 }, { page: 3, width: 1600 }, { page: 1, width: 960 }]);
  const strip = page(1, { width: 100, height: 1700, widths: [480] });
  expect(plan([strip, page(2)], 1, 1600)).toEqual([{ page: 1, width: 480 }, { page: 2, width: 1600 }]);
  expect(plan([page(1, { widths: [] }), page(2)], 1, 960)).toEqual([]);
  expect([1, 100, 101, 200, 201].map(windowOf)).toEqual([1, 1, 101, 101, 201]);
});

const field = { id: "f", source: "ordinary", ownerId: "1", type: "signHere", documentId: "1", page: 7, label: "Here", box: { x: 72, y: 144, width: 60, height: 30 } };
const snap = (revision: string, more: object = {}) => ({ id: "a", revision, people: [{ id: "1", name: "Mina" }], missing: [], fields: [field], fieldTypes: [],
  documents: [{ id: "1", name: "Terms", revision: "d1", state: "ready", pages: 130 }], ...more }) as unknown as Snapshot;

let root: HTMLElement;
let app: ReturnType<typeof createApp> | undefined;
let asked: { url: URL; signal: AbortSignal; answer: (r: unknown) => void }[];
const shown = shallowRef<Snapshot>(snap("1"));
const events = { lost: vi.fn(), stale: vi.fn() };
const images = () => asked.filter(a => a.url.pathname.endsWith("/image"));
const numbers = () => images().map(a => Number(a.url.searchParams.get("page")));
const png = { ok: true, status: 200, blob: async () => new Blob(["x"]) };
const settle = async () => { await new Promise(done => setTimeout(done)); await nextTick(); };
let refuseWindow = 0;
const select = async (name: string, value: string) => {
  const input = root.querySelector<HTMLInputElement>(`[name=${name}]`)!;
  input.value = value;
  input.dispatchEvent(new Event("change"));
  await settle();
};
const open = async (s = snap("1")) => {
  shown.value = s;
  app = createApp({ render: () => h(Pages, { snapshot: shown.value, onLost: events.lost, onStale: events.stale }) });
  app.mount(root);
  await settle();
};

beforeEach(() => {
  asked = [];
  app = undefined;
  refuseWindow = 0;
  events.lost.mockClear();
  events.stale.mockClear();
  root = document.body.appendChild(document.createElement("div"));
  let urls = 0;
  vi.spyOn(URL, "createObjectURL").mockImplementation(() => "blob:" + ++urls);
  vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => {});
  vi.stubGlobal("fetch", vi.fn((path: string, { signal }: RequestInit) => {
    const url = new URL(path, "https://host.test");
    if (url.pathname.endsWith("/pages")) {
      asked.push({ url, signal: signal!, answer: () => {} });
      if (refuseWindow) return Promise.resolve({ ok: false, status: refuseWindow, json: async () => ({}) });
      const start = Number(url.searchParams.get("start"));
      const pages = Array.from({ length: Math.min(100, 131 - start) }, (_, i) =>
        page(start + i, start + i === 9 ? { widths: [] } : {}));
      return Promise.resolve({ ok: true, status: 200, json: async () => ({ pages }) });
    }
    return new Promise((answer, reject) => {
      asked.push({ url, signal: signal!, answer });
      signal!.addEventListener("abort", () => reject(new Error("aborted")));
    });
  }));
  accept({ account: "42", scope: "one", csrf: "t", rights: ["list"] } as unknown as Session);
});
afterEach(() => {
  app?.unmount();
  root.remove();
  clearSession();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

it("pages loads two at a time, keeps three and stops the rest", async () => {
  await open();
  expect(numbers()).toEqual([1, 2]);
  expect(images()[0].url.searchParams.get("revision")).toBe("d1");
  // The place is kept before the image is there.
  expect(parseFloat(root.querySelector<HTMLElement>(".sheet")!.style.height)).toBeCloseTo(600 * 792 / 612, 3);
  images()[0].answer(png);
  await settle();
  expect(root.querySelector("img")!.getAttribute("src")).toBe("blob:1");
  await select("page", "50");
  expect(images()[1].signal.aborted).toBe(true);
  expect(URL.revokeObjectURL).toHaveBeenCalledWith("blob:1");
  expect(numbers()).toEqual([1, 2, 50, 51]);
  images()[2].answer(png);
  await settle();
  expect(numbers()).toEqual([1, 2, 50, 51, 49]);
  images()[3].answer(png);
  images()[4].answer(png);
  await settle();
  // The next page is there already.
  [...root.querySelectorAll("button")].find(b => b.textContent === "Next page")!.click();
  await settle();
  expect(root.querySelector("img")!.getAttribute("src")).toBe("blob:3");
  expect(numbers()).toEqual([1, 2, 50, 51, 49, 52]);
  app?.unmount();
  expect(images()[5].signal.aborted).toBe(true);
  expect(URL.revokeObjectURL).toHaveBeenCalledTimes(4);
  app = undefined;
});

it("pages waits as long as a busy server says, without neighbours", async () => {
  await open();
  vi.useFakeTimers();
  images()[0].answer({ ok: false, status: 503, headers: new Headers({ "retry-after": "5" }), json: async () => { throw new Error(); } });
  await vi.advanceTimersByTimeAsync(4900);
  expect(images()[1].signal.aborted).toBe(true);
  expect(numbers()).toEqual([1, 2]);
  await vi.advanceTimersByTimeAsync(200);
  expect(numbers()).toEqual([1, 2, 1]);
  expect(events.stale).not.toHaveBeenCalled();
});

it("pages shows fields, refuses what can't be shown and follows changes", async () => {
  await open(snap("1", { missing: [{ id: "m", personId: "1", kind: "signHere", query: "Sign here", required: true }] }));
  expect(root.textContent).toContain("Preparation failed because a required text was missing. It may be “Sign here”");
  root.querySelector<HTMLElement>("li button")!.click();
  await settle();
  expect(root.querySelector<HTMLInputElement>("[name=page]")!.value).toBe("7");
  const box = root.querySelector<HTMLElement>(".marked")!;
  expect(parseFloat(box.style.left)).toBeCloseTo(72 * 600 / 612, 3);
  expect(root.textContent).toMatch(/Signature · Mina\s*· Here\s*· Page 7 · 1.00 in from the left/);
  await select("zoom", "100");
  expect(root.querySelector<HTMLElement>(".marked")!.style.left).toBe("96px");
  expect(root.textContent).toContain("8.50 × 11.00 in");
  const before = numbers().length;
  await select("page", "9");
  expect(root.textContent).toContain("too long or too narrow");
  expect(numbers()).toHaveLength(before);
  await select("page", "101");
  expect(asked.filter(a => a.url.pathname.endsWith("/pages")).map(a => a.url.searchParams.get("start"))).toEqual(["1", "101"]);
  // A new version of the file: nothing of the old one stays.
  shown.value = snap("2", { documents: [{ id: "1", name: "Terms", revision: "d2", state: "ready", pages: 3 }] });
  await settle();
  await settle();
  expect(root.querySelector<HTMLInputElement>("[name=page]")!.value).toBe("3");
  expect(images().filter(a => !a.signal.aborted).map(a => a.url.searchParams.get("revision"))).toContain("d2");
  shown.value = snap("3", { documents: [{ id: "1", name: "Terms", revision: "d3", state: "waiting", pages: 0 }] });
  await settle();
  expect(root.querySelector(".sheet")).toBeNull();
  expect(images().every(a => a.signal.aborted || a.url.searchParams.get("revision") !== "d2")).toBe(true);
});

it("pages asks for the current envelope when the file has changed", async () => {
  await open();
  images()[0].answer({ ok: false, status: 412, json: async () => ({ errorCode: "REVISION_CHANGED" }) });
  await settle();
  expect(events.stale).toHaveBeenCalledTimes(1);
  expect(root.querySelector("[role=alert]")!.textContent).toContain("Could not load the page.");
  app?.unmount();
  refuseWindow = 401;
  await open();
  expect(events.lost).toHaveBeenCalledTimes(1);
});
