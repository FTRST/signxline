import { expect, it } from "vitest";

import vectors from "../../../page-layout/vectors.json";
import type { Field } from "../api.ts";
import { layout } from "./layout.ts";

// The console and the finished PDF are tested with the same vectors.
it("puts a field where the console shows it", () => {
  for (const { width, height, box } of vectors) {
    const item = { field: {} as Field, place: { document: 1, page: 1, ...box } };
    const [{ style }] = layout({ width, height, items: [item] } as never, width / 2).targets;
    expect([style.left, style.top, style.width, style.height])
      .toEqual([box.x, box.y, box.width, box.height].map(n => `${n / 2}px`));
  }
});
