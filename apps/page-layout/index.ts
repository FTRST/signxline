/** A place on a page as it is displayed: 1/72 inch from its top left corner, right and down. */
export interface Box { x: number; y: number; width: number; height: number }

/** The width of the image that a page of `width` CSS pixels needs. */
export function imageWidth(width: number, ratio: number): number {
  const pixels = width * ratio;
  return pixels <= 480 ? 480 : pixels <= 960 ? 960 : 1600;
}

export function scale(box: Box, factor: number): Box {
  return { x: box.x * factor, y: box.y * factor, width: box.width * factor, height: box.height * factor };
}

/**
 * On one axis, the place on the page of what a pointer holds. `edge` is where the shown page begins
 * and `displayed` its length, both in CSS pixels. `extent` is that length and `grab` the
 * distance between the pointer and the start of what it holds, both in page units.
 */
export function pagePoint(pointer: number, edge: number, extent: number, displayed: number, grab: number): number {
  return (pointer - edge) * extent / displayed - grab;
}
