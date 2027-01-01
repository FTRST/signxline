import { computed, shallowRef, watch, type Ref } from "vue";
import type { PageSize, Rect } from "../api";
import { inside, scale, toPixels, toPoints } from "./geometry";
// In points.
const STEP = 1;
const LARGE_STEP = 10;
const ARROWS: Record<string, [number, number] | undefined> = {
  ArrowLeft: [-1, 0],
  ArrowRight: [1, 0],
  ArrowUp: [0, -1],
  ArrowDown: [0, 1],
};

// Fixed fields keep their size and take whole points only.
export function moving(
  props: { size: PageSize; width: number; locked: boolean },
  root: Readonly<Ref<HTMLElement | null>>,
  getRect: () => Rect,
  commit: (rect: Rect) => void,
  erase: () => void,
  fixed = false,
) {
  // Where it is during a drag. The values change only at its end.
  const preview = shallowRef<Rect>();
  let drag:
    | { pointer: number; x: number; y: number; from: Rect; move: (dx: number, dy: number) => Rect }
    | undefined;

  const style = computed(() => {
    const rect = toPixels(preview.value ?? getRect(), props.size.width, props.width);
    return {
      left: `${rect.x}px`,
      top: `${rect.y}px`,
      width: `${rect.width}px`,
      height: `${rect.height}px`,
      "--point": `${scale(props.size.width, props.width)}px`,
      "--side": `${Math.min(rect.width, rect.height)}px`,
    };
  });

  function moved({ x, y, width, height }: Rect, dx: number, dy: number): Rect {
    if (fixed)
      return {
        x: Math.max(0, Math.min(Math.floor(props.size.width - width), Math.round(x + dx))),
        y: Math.max(0, Math.min(Math.floor(props.size.height - height), Math.round(y + dy))),
        width,
        height,
      };
    return inside({ x: x + dx, y: y + dy, width, height }, props.size);
  }

  // Only up to the edge of the page, or `inside` would move it instead.
  function resized({ x, y, width, height }: Rect, dx: number, dy: number): Rect {
    const wider = Math.min(width + dx, props.size.width - x);
    const higher = Math.min(height + dy, props.size.height - y);
    return inside({ x, y, width: wider, height: higher }, props.size);
  }

  function change(rect: Rect) {
    const now = getRect();
    const isSame =
      rect.x === now.x &&
      rect.y === now.y &&
      rect.width === now.width &&
      rect.height === now.height;
    if (!isSame) commit(rect);
  }

  function remove() {
    if (!props.locked) erase();
  }

  function onKey(event: KeyboardEvent) {
    const { key, shiftKey, altKey } = event;
    // Everything else belongs to the system.
    if (props.locked || event.ctrlKey || event.metaKey) return;
    if (key === "Delete" && !shiftKey && !altKey) {
      event.preventDefault();
      remove();
      return;
    }
    const arrow = ARROWS[key];
    if (!arrow || (altKey && (!shiftKey || fixed))) return;
    event.preventDefault();
    const [dx, dy] = arrow;
    const rect = getRect();
    if (altKey) change(resized(rect, dx * STEP, dy * STEP));
    else {
      const step = shiftKey ? LARGE_STEP : STEP;
      change(moved(rect, dx * step, dy * step));
    }
  }

  function begin(event: PointerEvent) {
    if (props.locked || drag || event.button !== 0 || !(event.target instanceof Element)) return;
    // In the text, the pointer selects.
    if (event.target.closest("input, textarea, button")) return;
    const from = getRect();
    const isCorner = !fixed && event.target.closest(".corner") !== null;
    drag = {
      pointer: event.pointerId,
      x: event.clientX,
      y: event.clientY,
      from,
      move: (dx, dy) => (isCorner ? resized(from, dx, dy) : moved(from, dx, dy)),
    };
    root.value?.setPointerCapture(event.pointerId);
  }

  function follow(event: PointerEvent) {
    if (drag?.pointer !== event.pointerId) return;
    const pixels = { x: event.clientX - drag.x, y: event.clientY - drag.y, width: 0, height: 0 };
    const { x, y } = toPoints(pixels, props.size.width, props.width);
    preview.value = drag.move(x, y);
  }

  function end(event: PointerEvent) {
    if (drag?.pointer !== event.pointerId) return;
    follow(event);
    const rect = preview.value;
    cancel();
    if (rect) change(rect);
  }

  function cancel() {
    drag = undefined;
    preview.value = undefined;
  }

  watch(
    () => props.locked,
    () => cancel(),
  );
  return { style, onKey, begin, follow, end, cancel, remove };
}
