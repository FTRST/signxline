import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { createApp, type App } from "vue";

import Sample from "./Sample.vue";
import TextSample from "./TextSample.vue";
import tree from "./tree.json";

const page = {
  name: "A page",
  width: 960,
  height: 1358,
  fields: [{ id: 1, label: "Field 1", left: 8, top: 6, width: 36, height: 2 }],
};

let answer: () => void;
let place: HTMLElement;
let app: App;

beforeEach(() => {
  performance.clearMarks();
  const fields = new Promise((resolve) => {
    answer = () => resolve({ json: async () => page });
  });
  vi.stubGlobal("fetch", () => fields);
  place = document.createElement("div");
  app = createApp(Sample);
  app.mount(place);
});

afterEach(() => {
  app.unmount();
  vi.unstubAllGlobals();
});

const marked = () => performance.getEntriesByName("usable").length;
const later = () => new Promise((resolve) => setTimeout(resolve, 60));

test("usable is marked once the fields and the image are there", async () => {
  await later();
  expect(marked()).toBe(0);

  answer();
  await vi.waitFor(() => expect(place.querySelectorAll("input")).toHaveLength(1));
  await later();
  expect(marked()).toBe(0);

  place.querySelector("img")?.dispatchEvent(new Event("load"));
  // The next paint comes first.
  expect(marked()).toBe(0);
  await vi.waitFor(() => expect(marked()).toBe(1));
});

test("an image that fails marks nothing", async () => {
  answer();
  await vi.waitFor(() => expect(place.querySelectorAll("input")).toHaveLength(1));
  place.querySelector("img")?.dispatchEvent(new Event("error"));
  await later();
  expect(marked()).toBe(0);
});

test("the text sample is marked usable once its fields are drawn and painted", async () => {
  let give = () => {};
  vi.stubGlobal("fetch", () => new Promise((resolve) => {
    give = () => resolve({ json: async () => tree });
  }));
  performance.clearMarks();
  const where = document.createElement("div");
  const text = createApp(TextSample);
  text.mount(where);
  try {
    await later();
    expect(marked()).toBe(0);
    give();
    await vi.waitFor(() => expect(where.querySelectorAll("input")).toHaveLength(50));
    expect(where.querySelector("[lang='en'] h3")?.textContent).toBe("Sample agreement");
    await vi.waitFor(() => expect(marked()).toBe(1));
  } finally {
    text.unmount();
  }
});
