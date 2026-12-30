<!-- An area to draw in. Copied from apps/signing-ui/src/adopt/Draw.vue and adapted. -->
<script setup lang="ts">
import { onBeforeUnmount, onMounted, useTemplateRef } from "vue";
import { strings } from "../strings";
import { toPng } from "./image";
import { redraw, type Point } from "./strokes";

// A canvas can't be `disabled`.
const props = defineProps<{ locked: boolean }>();
// Without an image if there is none now.
const emit = defineEmits<{ preview: [png?: Promise<Blob>] }>();

const pad = useTemplateRef<HTMLCanvasElement>("pad");
const strokes: Point[][] = [];
let pointer: number | undefined;

let sizes: ResizeObserver | undefined;
onMounted(() => {
  sizes = new ResizeObserver(paint);
  if (pad.value) sizes.observe(pad.value);
  paint();
});
onBeforeUnmount(() => sizes?.disconnect());

function paint() {
  const canvas = pad.value;
  if (!canvas) return;
  const width = Math.max(1, Math.round(canvas.clientWidth * (window.devicePixelRatio || 1)));
  redraw(canvas, strokes, width, Math.ceil(width * 0.56));
}

function begin(event: PointerEvent) {
  // One pointer at a time, and only the main button of a mouse.
  if (!pad.value || props.locked || pointer !== undefined || event.button !== 0) return;
  emit("preview");
  pointer = event.pointerId;
  pad.value.setPointerCapture?.(pointer);
  strokes.push([]);
  move(event);
}

function move(event: PointerEvent) {
  if (!pad.value || pointer === undefined || pointer !== event.pointerId) return;
  const rect = pad.value.getBoundingClientRect();
  strokes[strokes.length - 1].push({
    x: (event.clientX - rect.left) / rect.width,
    y: (event.clientY - rect.top) / rect.width,
  });
  paint();
}

function end(event: PointerEvent) {
  if (!pad.value || pointer === undefined || pointer !== event.pointerId) return;
  pointer = undefined;
  emit("preview", toPng(pad.value));
}

function clear() {
  if (props.locked) return;
  strokes.length = 0;
  pointer = undefined;
  paint();
  emit("preview");
}
</script>

<template>
  <div class="draw">
    <p>{{ strings.signature.padHint }}</p>
    <canvas
      ref="pad"
      role="img"
      :aria-label="strings.signature.pad"
      @pointerdown="begin"
      @pointermove="move"
      @lostpointercapture="end"
      @pointerup="end"
      @pointercancel="end"
    ></canvas>
    <button type="button" @click="clear">{{ strings.signature.clear }}</button>
  </div>
</template>

<style>
.draw canvas {
  display: block;
  width: 100%;
  margin-bottom: 0.5rem;
  aspect-ratio: 100 / 56;
  touch-action: none;
  outline: 1px solid var(--border);
}
</style>
