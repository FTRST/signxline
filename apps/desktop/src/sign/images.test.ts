import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { computed } from "vue";
import type { UpdateState } from "../api";
import { later } from "../test/document";
import { drawPicture, useImages, type Answer, type Which } from "./images";

type Args = Record<string, unknown>;

// Takes the place of the Rust side.
const invoke = vi.hoisted(() => vi.fn<(command: string, args?: Args) => Promise<unknown>>());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

let state: UpdateState;
let set: (which: Which) => unknown;

beforeEach(() => {
  vi.useFakeTimers();
  state = { state: "idle" };
  set = () => null;
  invoke.mockReset();
  invoke.mockImplementation(async (command, args) => {
    if (command === "set_signature") return set(args?.which as Which);
    if (command === "get_update_state") return state;
    if (command === "page_error") return null;
    throw new Error(`unexpected command: ${command}`);
  });
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

const both = () => true;
const neither = () => false;
const only = (kind: Which) => (which: Which) => which === kind;

function count(command: string) {
  return invoke.mock.calls.filter(([name]) => name === command).length;
}

// Which image was sent, for each call.
function sent() {
  const calls = invoke.mock.calls.filter(([name]) => name === "set_signature");
  return calls.map(([, args]) => [args?.which, ...(args?.png as number[])]);
}

// An image of one byte, so that a test can tell them apart.
const png = (byte: number) => new Uint8Array([byte]);
function bitmap() {
  return { width: 40, height: 20, close: vi.fn() } as unknown as ImageBitmap;
}

// Lets everything run that is waiting for an answer. No time passes.
async function settle() {
  await vi.advanceTimersByTimeAsync(0);
}

// What a promise gave. Undefined if it hasn't yet.
function result<T>(promise: Promise<T>) {
  const seen: { value?: T } = {};
  void promise.then((value) => {
    seen.value = value;
  });
  return seen;
}

function refuse(kind: string) {
  return () => {
    throw { kind };
  };
}
function fail() {
  throw "private";
}

test("an image is sent, shown and counted", async () => {
  const images = useImages();
  // As a template sees it.
  const seen = computed(() => [images.has("signature"), images.changes("signature")]);
  expect(seen.value).toEqual([false, 0]);
  expect(await images.settled(both)).toBe(true);
  const picture = bitmap();
  const answer = images.set("signature", png(7), picture);
  expect(images.picture.signature).toBe(picture);
  expect(seen.value).toEqual([true, 1]);
  expect(await answer).toBe("accepted");
  expect(sent()).toEqual([["signature", 7]]);
  expect(await images.settled(both)).toBe(true);
  expect(images.has("initials")).toBe(false);
  expect(images.changes("initials")).toBe(0);
  expect(images.picture.initials).toBeUndefined();
});

test("quick changes send at most two calls, and the last image wins", async () => {
  const first = later<null>();
  set = () => first.promise;
  const images = useImages();
  const last = bitmap();
  const answers = [
    result(images.set("signature", png(1), bitmap())),
    result(images.set("signature", png(2), bitmap())),
    result(images.set("signature", png(3), last)),
  ];
  await settle();
  expect(sent()).toEqual([["signature", 1]]);
  const second = later<null>();
  set = () => second.promise;
  first.resolve(null);
  await settle();
  expect(sent()).toEqual([
    ["signature", 1],
    ["signature", 3],
  ]);
  // The answer about the first one isn't one about the last.
  expect(answers.map(({ value }) => value)).toEqual([undefined, undefined, undefined]);
  second.resolve(null);
  await settle();
  expect(answers.map(({ value }) => value)).toEqual(["accepted", "accepted", "accepted"]);
  expect(images.picture.signature).toBe(last);
});

test("one call at a time, over both images", async () => {
  const first = later<null>();
  set = () => first.promise;
  const images = useImages();
  void images.set("initials", png(1), bitmap());
  void images.set("signature", png(2), bitmap());
  const seen = result(images.settled(both));
  await settle();
  expect(sent()).toEqual([["initials", 1]]);
  set = () => null;
  first.resolve(null);
  expect(seen.value).toBeUndefined();
  await settle();
  expect(sent()).toEqual([
    ["initials", 1],
    ["signature", 2],
  ]);
  expect(seen.value).toBe(true);
});

test("an image set exactly when a call ends isn't lost", async () => {
  // In each step between the answer and the end of the loop.
  for (let steps = 0; steps < 10; steps++) {
    invoke.mockClear();
    const answer = later<null>();
    set = () => answer.promise;
    const images = useImages();
    void images.set("signature", png(1), bitmap());
    set = () => null;
    answer.resolve(null);
    for (let step = 0; step < steps; step++) await Promise.resolve();
    expect(await images.set("signature", png(2), bitmap())).toBe("accepted");
    expect(await images.settled(both)).toBe(true);
    const all = sent();
    expect(all[all.length - 1]).toEqual(["signature", 2]);
  }
});

test("after `refused` there is none, neither the new one nor the one before", async () => {
  const images = useImages();
  await images.set("signature", png(1), bitmap());
  await images.set("initials", png(2), bitmap());
  set = refuse("refused");
  expect(await images.set("signature", png(3), bitmap())).toBe("refused");
  expect(images.picture.signature).toBeUndefined();
  expect(images.has("signature")).toBe(false);
  expect(images.isFromBefore("signature")).toBe(false);
  expect(images.isUnheard(both)).toBe(false);
  expect(images.locked).toBe(false);
  // The app knows that too, and will say it.
  expect(await images.settled(both)).toBe(true);
  // Nothing is left to send again.
  set = () => null;
  expect(await images.readyToCopy(both)).toBe(true);
  expect(sent()).toHaveLength(3);
  // The other one stays.
  expect(images.has("initials")).toBe(true);
  expect(images.picture.initials).toBeDefined();
  expect(count("page_error")).toBe(0);
});

test("a refused one doesn't take a newer one away", async () => {
  const answer = later<null>();
  set = () => answer.promise;
  const images = useImages();
  const first = result(images.set("signature", png(1), bitmap()));
  await settle();
  const newer = bitmap();
  const second = result(images.set("signature", png(2), newer));
  set = () => null;
  answer.reject({ kind: "refused" });
  await settle();
  expect(images.picture.signature).toBe(newer);
  expect(images.has("signature")).toBe(true);
  expect([first.value, second.value]).toEqual(["accepted", "accepted"]);
});

test("after a failure without a kind, no copy until the app has it", async () => {
  const images = useImages();
  set = fail;
  const picture = bitmap();
  expect(await images.set("signature", png(1), picture)).toBe("failed");
  // The app can still have the one before, or this one.
  expect(images.has("signature")).toBe(true);
  expect(images.picture.signature).toBe(picture);
  expect(await images.settled(only("signature"))).toBe(false);
  expect(images.isUnheard(only("signature"))).toBe(true);
  expect(images.locked).toBe(false);
  // Not by itself.
  await vi.advanceTimersByTimeAsync(10_000);
  expect(sent()).toHaveLength(1);
  // It is logged, but not what it says.
  expect(count("page_error")).toBe(1);
  expect(JSON.stringify(invoke.mock.calls)).not.toContain("private");

  // Only for a document that uses it.
  expect(images.isUnheard(only("initials"))).toBe(false);
  expect(await images.settled(only("initials"))).toBe(true);
  expect(await images.readyToCopy(only("initials"))).toBe(true);
  expect(await images.readyToCopy(neither)).toBe(true);
  expect(sent()).toHaveLength(1);

  expect(await images.readyToCopy(both)).toBe(false);
  expect(sent()).toHaveLength(2);
  set = () => null;
  expect(await images.readyToCopy(both)).toBe(true);
  expect(sent()).toEqual([
    ["signature", 1],
    ["signature", 1],
    ["signature", 1],
  ]);
  expect(images.isUnheard(both)).toBe(false);
  // Sending it again is no change.
  expect(images.changes("signature")).toBe(1);
  // What the app has isn't sent.
  expect(await images.readyToCopy(both)).toBe(true);
  expect(sent()).toHaveLength(3);
});

test("a copy waits for what is in flight, and doesn't send it twice", async () => {
  const answer = later<null>();
  set = () => answer.promise;
  const images = useImages();
  void images.set("signature", png(1), bitmap());
  const seen = result(images.readyToCopy(both));
  await settle();
  expect(seen.value).toBeUndefined();
  answer.resolve(null);
  await settle();
  expect(seen.value).toBe(true);
  expect(sent()).toHaveLength(1);
});

test("a copy sends the one that failed, also while the other is in flight", async () => {
  const images = useImages();
  set = fail;
  await images.set("signature", png(1), bitmap());
  // Until that call is over, the signature would only go first again.
  await settle();
  const answer = later<null>();
  set = () => answer.promise;
  void images.set("initials", png(2), bitmap());
  const seen = result(images.readyToCopy(both));
  set = () => null;
  answer.resolve(null);
  await settle();
  expect(sent()).toEqual([
    ["signature", 1],
    ["initials", 2],
    ["signature", 1],
  ]);
  expect(seen.value).toBe(true);
});

test.each(["downloading", "installing"] as const)(
  "after `updating`, nothing is sent while the update is %s",
  async (running) => {
    state = running === "downloading" ? { state: running, percent: 1 } : { state: running };
    set = refuse("updating");
    const images = useImages();
    const isLocked = computed(() => images.locked);
    expect(isLocked.value).toBe(false);
    const answer: { value?: Answer } = result(images.set("signature", png(1), bitmap()));
    const seen = result(images.readyToCopy(both));
    await settle();
    expect(isLocked.value).toBe(true);
    expect(images.has("signature")).toBe(true);
    expect(images.isUnheard(both)).toBe(false);

    await vi.advanceTimersByTimeAsync(3000);
    expect(count("get_update_state")).toBe(3);
    expect(sent()).toHaveLength(1);
    expect([answer.value, seen.value]).toEqual([undefined, undefined]);

    // The update has failed. It is locked until the image is accepted.
    state = { state: "failed", error: { kind: "installFailed" } };
    const last = later<null>();
    set = () => last.promise;
    await vi.advanceTimersByTimeAsync(1000);
    expect(sent()).toEqual([
      ["signature", 1],
      ["signature", 1],
    ]);
    expect(isLocked.value).toBe(true);
    expect([answer.value, seen.value]).toEqual([undefined, undefined]);
    last.resolve(null);
    await settle();
    expect(isLocked.value).toBe(false);
    expect([answer.value, seen.value]).toEqual(["accepted", true]);
  },
);

test("it stays locked until the app has taken the image that it didn't take", async () => {
  const images = useImages();
  set = refuse("updating");
  void images.set("initials", png(1), bitmap());
  await settle();
  // This one is sent first after the update.
  void images.set("signature", png(2), bitmap());
  const answer = later<null>();
  set = (which) => (which === "initials" ? answer.promise : null);
  await vi.advanceTimersByTimeAsync(1000);
  expect(sent()).toEqual([
    ["initials", 1],
    ["signature", 2],
    ["initials", 1],
  ]);
  expect(images.locked).toBe(true);
  answer.resolve(null);
  await settle();
  expect(images.locked).toBe(false);
});

test("an image that is refused after an update is given up", async () => {
  const images = useImages();
  set = refuse("updating");
  const answer = result(images.set("signature", png(1), bitmap()));
  await settle();
  set = refuse("refused");
  await vi.advanceTimersByTimeAsync(1000);
  expect(answer.value).toBe("refused");
  expect(images.locked).toBe(false);
  expect(images.has("signature")).toBe(false);
});

test("an image from before the page was loaded is known, but can't be shown", async () => {
  const images = useImages();
  images.noteDocument({ hasSignature: true, hasInitials: false });
  expect([images.has("signature"), images.isFromBefore("signature")]).toEqual([true, true]);
  expect([images.has("initials"), images.isFromBefore("initials")]).toEqual([false, false]);
  expect(images.picture.signature).toBeUndefined();
  expect(images.changes("signature")).toBe(0);
  expect(await images.readyToCopy(both)).toBe(true);
  expect(sent()).toHaveLength(0);

  await images.set("signature", png(1), bitmap());
  expect([images.has("signature"), images.isFromBefore("signature")]).toEqual([true, false]);
  // What the page has set, it knows better.
  images.noteDocument({ hasSignature: true, hasInitials: true });
  expect(images.isFromBefore("signature")).toBe(false);
  expect(images.isFromBefore("initials")).toBe(true);

  set = refuse("refused");
  await images.set("initials", png(2), bitmap());
  images.noteDocument({ hasSignature: false, hasInitials: true });
  expect(images.has("signature")).toBe(true);
  expect([images.has("initials"), images.isFromBefore("initials")]).toEqual([false, false]);
});

test("a picture that a place may still draw isn't closed", async () => {
  const images = useImages();
  const first = bitmap();
  await images.set("signature", png(1), first);
  await images.set("signature", png(2), bitmap());
  expect(first.close).not.toHaveBeenCalled();
});

test("a canvas gets the size of the picture, or none", () => {
  const drawImage = vi.fn();
  const getContext = vi.spyOn(HTMLCanvasElement.prototype, "getContext");
  getContext.mockReturnValue({ drawImage } as unknown as null);
  const canvas = document.createElement("canvas");
  const picture = bitmap();
  drawPicture(canvas, picture);
  expect([canvas.width, canvas.height]).toEqual([40, 20]);
  expect(drawImage).toHaveBeenCalledWith(picture, 0, 0);
  drawPicture(canvas, undefined);
  expect([canvas.width, canvas.height]).toEqual([0, 0]);
  expect(drawImage).toHaveBeenCalledTimes(1);

  getContext.mockReturnValue(null);
  drawPicture(canvas, picture);
  drawPicture(null, picture);
  expect(canvas.width).toBe(0);
});
