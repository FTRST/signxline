<!-- The image of one page, and over it what is in the slot. -->
<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, useTemplateRef, watch } from "vue";
import { knownError, pageImage, type DocumentError, type PageSize } from "../api";
import { strings } from "../strings";
import { imageWidth, scale } from "./geometry";

const props = defineProps<{
  document: number;
  page: number;
  count: number;
  size: PageSize;
  // In CSS pixels. 0 until it is known.
  width: number;
  ratio: number;
  // The image is needed now, or it can stay if it is there.
  wanted: boolean;
  kept: boolean;
  // Runs the requests of all pages one after the other. A job never fails.
  inTurn: (job: () => Promise<void>) => void;
}>();

const canvas = useTemplateRef<HTMLCanvasElement>("canvas");
const problem = ref<"tooLarge" | "failed">();
const problemText = computed(() =>
  problem.value === "tooLarge" ? strings.pageTooLarge : strings.pageFailed,
);
const height = computed(() => props.size.height * scale(props.size.width, props.width));
const pixels = computed(() =>
  props.width > 0 ? imageWidth(props.size, props.width, props.ratio) : 0,
);

// How wide the image on the canvas was asked for. 0 without one.
let shown = 0;
let isInLine = false;
let isGone = false;

function clear() {
  shown = 0;
  problem.value = undefined;
  // This gives the memory back.
  if (canvas.value) canvas.value.width = canvas.value.height = 0;
}

function ask() {
  // The width is read when its turn comes, so one place in the line is enough.
  if (isInLine || !props.wanted || !pixels.value || shown === pixels.value) return;
  isInLine = true;
  props.inTurn(async () => {
    isInLine = false;
    const width = pixels.value;
    if (isGone || !props.wanted || !width || shown === width || problem.value) return;
    const isStale = () => isGone || !props.kept || width !== pixels.value;
    try {
      const bytes = await pageImage(props.document, props.page, width);
      if (isStale()) return;
      const image = await createImageBitmap(new Blob([bytes], { type: "image/png" }));
      try {
        if (!isStale()) draw(image, width);
      } finally {
        image.close();
      }
    } catch (error) {
      const kind = knownError<DocumentError>(error, "page_image")?.kind;
      if (isStale() || kind === "noDocument") return;
      clear();
      problem.value = kind === "tooLarge" || kind === "refused" ? "tooLarge" : "failed";
    }
  });
}

function draw(image: ImageBitmap, width: number) {
  const context = canvas.value?.getContext("2d");
  if (!canvas.value || !context) throw new Error("no canvas");
  canvas.value.width = image.width;
  canvas.value.height = image.height;
  context.drawImage(image, 0, 0);
  shown = width;
}

function tryAgain() {
  problem.value = undefined;
  // The button goes away, and the focus would go with it.
  canvas.value?.focus();
  ask();
}

onMounted(ask);
watch([() => props.wanted, () => props.kept, pixels], ([, isKept, width], [, , before]) => {
  if (!isKept) clear();
  // Another size can work.
  else if (width !== before) problem.value = undefined;
  ask();
});
onBeforeUnmount(() => {
  isGone = true;
  clear();
});
</script>

<template>
  <div class="page" :style="{ height: `${height}px` }">
    <canvas
      ref="canvas"
      role="img"
      tabindex="-1"
      width="0"
      height="0"
      :aria-label="strings.page(page, count)"
    ></canvas>
    <!-- Below the inputs, which can still be used. -->
    <div v-if="problem" class="problem">
      <p>{{ problemText }}</p>
      <button v-if="problem === 'failed'" type="button" @click="tryAgain">
        {{ strings.tryAgain }}
      </button>
    </div>
    <slot></slot>
  </div>
</template>

<style>
/* A page of a document is white, so what lies on it has the light colours always. */
.page {
  --background: #ffffff;
  --text: #222222;
  --accent: #0055aa;
  --border: #767676;
  --danger: #b00020;

  position: relative;
  margin: 0 0 1rem;
  outline: 1px solid var(--border);
  background: var(--background);
  color: var(--text);
  color-scheme: light;
}
.page canvas {
  display: block;
  width: 100%;
  height: 100%;
}
.page .problem {
  position: absolute;
  top: 0;
  left: 0;
  padding: 1rem;
  background: var(--background);
}
</style>
