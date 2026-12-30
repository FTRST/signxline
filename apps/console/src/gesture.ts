import { pagePoint, type Box } from "../../page-layout/index.ts";
import type { PageInfo } from "./api";

export interface Point { x: number; y: number }
/** Where the shown page lies in the window, as `getBoundingClientRect` says. */
export interface Sheet { left: number; top: number; width: number; height: number }

/** The box in whole units, rounded once, or nothing if it isn't wholly on the page. */
export function commitBox(box: Box, page: Pick<PageInfo, "width" | "height">): Box | undefined {
  const [x, y, width, height] = [box.x, box.y, box.width, box.height].map(Math.round);
  if (x < 0 || y < 0 || width < 1 || height < 1 || x + width > page.width || y + height > page.height) return;
  return { x, y, width, height };
}

export function pointOn(pointer: Point, sheet: Sheet, page: Pick<PageInfo, "width" | "height">): Point {
  return { x: pagePoint(pointer.x, sheet.left, page.width, sheet.width, 0), y: pagePoint(pointer.y, sheet.top, page.height, sheet.height, 0) };
}

export const centred = (at: Point, { width, height }: { width: number; height: number }): Box =>
  ({ x: at.x - width / 2, y: at.y - height / 2, width, height });

/** Where a box is while it is dragged from one point of the page to another. */
export function dragged(start: Box, mode: "move" | "size", from: Point, to: Point, shape?: number): Box {
  const [dx, dy] = [to.x - from.x, to.y - from.y];
  if (mode === "move") return { ...start, x: start.x + dx, y: start.y + dy };
  const width = Math.max(1, start.width + dx);
  return { ...start, width, height: Math.max(1, shape ? width * shape : start.height + dy) };
}

const arrows: Record<string, [number, number]> = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] };
/** One unit for an arrow key, ten with Shift. */
export function stepped(box: Box, key: string, shift: boolean): Box | undefined {
  const step = arrows[key];
  if (!step) return;
  const by = shift ? 10 : 1;
  return { ...box, x: box.x + step[0] * by, y: box.y + step[1] * by };
}
