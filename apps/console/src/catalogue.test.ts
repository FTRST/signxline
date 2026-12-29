import { expect, test } from "vitest";
import { message } from "./strings";
import { pointOn } from "./gesture";
import { visible } from "./switch";

test("catalogue English fallback uses English plural rules even in an RTL locale", () => {
  expect(message("title", "ar")).toBe("Envelopes");
  expect(message("days", "ar", 1)).toBe("1 day");
  expect(message("days", "ar", 2)).toBe("2 days");
  expect(message("days", "en", 0)).toBe("0 days");
  expect(message("missing", "en")).toBe("missing");
});

test("catalogue names expose overrides and line breaks", () => {
  expect(visible("<b>/\u202e\r\n")).toBe("<b>/U+202EU+000DU+000A");
});

test("catalogue layout direction leaves page points measured from the left", () => {
  const before = document.documentElement.dir;
  try {
    document.documentElement.dir = "rtl";
    const sheet = { left: 30, top: 0, width: 306, height: 396 };
    expect(pointOn({ x: 35, y: 10 }, sheet, { width: 612, height: 792 })).toEqual({ x: 10, y: 20 });
  } finally {
    document.documentElement.dir = before;
  }
});
