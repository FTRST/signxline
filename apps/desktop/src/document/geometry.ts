// Points of the PDF and pixels of the page. The sizes of a page include its rotation,
// so there is one scale for each page and nothing to turn.
import type { PageSize, Rect } from "../api";

type Size = Pick<PageSize, "width" | "height">;

// The most that the app draws, see worker_protocol.rs.
const MAX_SIDE = 8192;
const MAX_PIXELS = 32_000_000;
// The smallest side of a placed item, in points.
export const MIN_SIZE = 10;
// The smallest side of what reacts to a click, in pixels (WCAG 2.2, 2.5.8).
const MIN_TARGET = 24;

function isPositive(value: number) {
  return Number.isFinite(value) && value > 0;
}

// Pixels for each point. 0 if there is no such scale, as before the page has a width.
export function scale(pageWidthPt: number, canvasWidthPx: number): number {
  return isPositive(pageWidthPt) && isPositive(canvasWidthPx) ? canvasWidthPx / pageWidthPt : 0;
}

function multiply(rect: Rect, factor: number): Rect {
  return {
    x: rect.x * factor,
    y: rect.y * factor,
    width: rect.width * factor,
    height: rect.height * factor,
  };
}

export function toPixels(rect: Rect, pageWidthPt: number, canvasWidthPx: number): Rect {
  return multiply(rect, scale(pageWidthPt, canvasWidthPx));
}

export function toPoints(rect: Rect, pageWidthPt: number, canvasWidthPx: number): Rect {
  return multiply(rect, scale(canvasWidthPx, pageWidthPt));
}

// The width to ask for, for a page that is shown this many CSS pixels wide. Lower if
// the image would be larger than the app draws.
export function imageWidth(page: Size, cssWidth: number, ratio: number): number {
  const wanted = cssWidth * ratio;
  const shape = scale(page.width, page.height);
  if (!isPositive(wanted) || shape === 0) return 1;
  const heightAt = (width: number) => Math.round(shape * width);
  let width = Math.floor(
    Math.min(Math.round(wanted), MAX_SIDE, MAX_SIDE / shape, Math.sqrt(MAX_PIXELS / shape)),
  );
  // The height is rounded, so the limit above can be missed by a little.
  while (width > 1 && (heightAt(width) > MAX_SIDE || width * heightAt(width) >= MAX_PIXELS)) {
    width -= 1;
  }
  return Math.max(1, width);
}

// The rectangle, moved and if needed made smaller, so that all of it is on the page.
// The app refuses any other, and then all values with it.
export function inside(rect: Rect, page: Size): Rect {
  const [x, width] = fit(rect.x, rect.width, page.width);
  const [y, height] = fit(rect.y, rect.height, page.height);
  return { x, y, width, height };
}

function fit(start: number, length: number, room: number): [number, number] {
  const most = isPositive(room) ? room : 0;
  const least = Math.min(MIN_SIZE, most);
  const size = Number.isFinite(length) ? Math.min(Math.max(length, least), most) : least;
  const from = Number.isFinite(start) ? Math.min(Math.max(start, 0), most - size) : 0;
  return [from, size];
}

// How far the area that reacts to a click reaches beyond a small field on each side, all
// in pixels. Adapted from `layout` in apps/signing-ui/src/fields/layout.ts.
export function margins(rect: Rect, others: readonly Rect[], width: number, height: number) {
  const beside = Math.max(0, (MIN_TARGET - rect.width) / 2);
  const over = Math.max(0, (MIN_TARGET - rect.height) / 2);
  let before = Math.min(rect.x, beside);
  let after = Math.min(width - rect.x - rect.width, beside);
  let above = Math.min(rect.y, over);
  let below = Math.min(height - rect.y - rect.height, over);
  // Between two neighbours, each gets half of the gap, on the axis with more space.
  for (const other of others) {
    if (other === rect) continue;
    const dx = other.x - rect.x;
    const dy = other.y - rect.y;
    const gapX = dx >= 0 ? dx - rect.width : -dx - other.width;
    const gapY = dy >= 0 ? dy - rect.height : -dy - other.height;
    if (Math.max(gapX, gapY) >= MIN_TARGET) continue;
    if (gapX >= gapY && gapX >= 0) {
      if (dx > 0) after = Math.min(after, gapX / 2);
      else before = Math.min(before, gapX / 2);
    } else if (gapY >= 0) {
      if (dy > 0) below = Math.min(below, gapY / 2);
      else above = Math.min(above, gapY / 2);
    }
  }
  return {
    before: Math.max(0, before),
    after: Math.max(0, after),
    above: Math.max(0, above),
    below: Math.max(0, below),
  };
}
