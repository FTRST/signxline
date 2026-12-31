import { describe, expect, test } from "vitest";
import { imageWidth, inside, margins, MIN_SIZE, scale, toPixels, toPoints } from "./geometry";

const page = { width: 600, height: 800 };

describe("points and pixels", () => {
  const rect = { x: 60, y: 90, width: 120, height: 30 };

  test.each([
    [1200, { x: 120, y: 180, width: 240, height: 60 }],
    [300, { x: 30, y: 45, width: 60, height: 15 }],
  ])("there and back at %i pixels", (width, expected) => {
    const pixels = toPixels(rect, page.width, width);
    expect(pixels).toEqual(expected);
    const points = toPoints(pixels, page.width, width);
    for (const side of ["x", "y", "width", "height"] as const) {
      expect(points[side]).toBeCloseTo(rect[side]);
    }
  });

  test.each([
    [0, 100],
    [100, 0],
    [-1, 100],
    [NaN, 100],
    [100, NaN],
    [100, Infinity],
  ])("a width of %d and %d gives no scale, and nothing infinite", (points, pixels) => {
    expect(scale(points, pixels)).toBe(0);
    const nothing = { x: 0, y: 0, width: 0, height: 0 };
    expect(toPixels(rect, points, pixels)).toEqual(nothing);
    expect(toPoints(rect, points, pixels)).toEqual(nothing);
  });
});

describe("the width of an image", () => {
  test.each([
    [800, 1, 800],
    [800, 2, 1600],
    [333.4, 1.5, 500],
  ])("%d at %d is %i", (width, ratio, expected) => {
    expect(imageWidth(page, width, ratio)).toBe(expected);
  });

  test.each([
    [page, 9000, 3],
    [{ width: 800, height: 600 }, 9000, 3],
    // Rounded up, the height would give a few pixels too many.
    [{ width: 500, height: 501 }, 9000, 3],
    [{ width: 14_400, height: 100 }, 9000, 3],
    [{ width: 100, height: 14_400 }, 9000, 3],
    [{ width: 72, height: 14_400 }, 1000, 2],
  ])("stays below what the app draws: %j", (size, width, ratio) => {
    const wide = imageWidth(size, width, ratio);
    const high = Math.round((size.height * wide) / size.width);
    expect(Number.isInteger(wide)).toBe(true);
    expect(wide).toBeGreaterThan(1);
    expect(Math.max(wide, high)).toBeLessThanOrEqual(8192);
    expect(wide * high).toBeLessThan(32_000_000);
    // And not much lower than needed.
    const next = Math.round((size.height * (wide + 2)) / size.width);
    expect(wide + 2 > 8192 || next > 8192 || (wide + 2) * next >= 32_000_000).toBe(true);
  });

  test.each([
    [{ width: 1, height: 100_000 }, 800, 1],
    [{ width: 0, height: 800 }, 800, 1],
    [page, 0, 1],
    [page, NaN, 1],
    [page, 0.1, 1],
  ])("is at least 1: %j %d", (size, width, ratio) => {
    expect(imageWidth(size, width, ratio)).toBe(1);
  });
});

describe("inside", () => {
  test("leaves what is on the page as it is", () => {
    const rect = { x: 10, y: 20, width: 30, height: 40 };
    expect(inside(rect, page)).toEqual(rect);
  });

  test.each([
    [{ x: -5, y: -5, width: 30, height: 40 }, { x: 0, y: 0, width: 30, height: 40 }],
    [{ x: 590, y: 790, width: 30, height: 40 }, { x: 570, y: 760, width: 30, height: 40 }],
    [{ x: 10, y: 10, width: 700, height: 900 }, { x: 0, y: 0, width: 600, height: 800 }],
    [
      { x: 10, y: 10, width: -3, height: 0 },
      { x: 10, y: 10, width: MIN_SIZE, height: MIN_SIZE },
    ],
    [
      { x: NaN, y: Infinity, width: NaN, height: Infinity },
      { x: 0, y: 0, width: MIN_SIZE, height: MIN_SIZE },
    ],
  ])("moves and shrinks %j", (rect, expected) => {
    expect(inside(rect, page)).toEqual(expected);
  });

  test("a page can be smaller than the smallest item", () => {
    const rect = { x: 3, y: 3, width: 20, height: 20 };
    expect(inside(rect, { width: 5, height: 6 })).toEqual({ x: 0, y: 0, width: 5, height: 6 });
  });
});

describe("margins", () => {
  test("a small field gets 24 pixels", () => {
    const rect = { x: 100, y: 100, width: 10, height: 12 };
    const none = { x: 300, y: 300, width: 100, height: 30 };
    expect(margins(rect, [rect, none], 600, 800)).toEqual({
      before: 7,
      after: 7,
      above: 6,
      below: 6,
    });
    expect(margins(none, [rect, none], 600, 800)).toEqual({
      before: 0,
      after: 0,
      above: 0,
      below: 0,
    });
  });

  test("neighbours and the edge of the page are left alone", () => {
    const left = { x: 2, y: 100, width: 10, height: 10 };
    const right = { x: 16, y: 100, width: 10, height: 10 };
    expect(margins(left, [left, right], 600, 800)).toMatchObject({ before: 2, after: 2 });
    expect(margins(right, [left, right], 600, 800)).toMatchObject({ before: 2, after: 7 });
  });
});
