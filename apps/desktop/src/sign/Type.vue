<!-- A name that is drawn in a font. Copied from apps/signing-ui/src/adopt/Type.vue and
     adapted. -->
<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { strings } from "../strings";
import { choices, missingGlyph, scripts, type Face } from "./fonts";
import { INK, toPng } from "./image";

const WIDTH = 1600;
const HEIGHT = 600;
const LARGEST = 240;
// At least 12 pixels if a full line is shown 240 pixels wide.
const SMALLEST = 70;

defineProps<{ label: string }>();
// Without an image if there is none now.
const emit = defineEmits<{ preview: [png?: Promise<Blob>] }>();

const text = ref("");
const loaded = ref<Face[]>([]);
void scripts().then((names) => (loaded.value = names));
const options = computed(() => choices(text.value, loaded.value));
const font = ref<Face>("sans-serif");
const error = ref("");

// In the same step as the change, so that an older image can't be used any more.
watch(
  [text, font],
  ([value, face]) => {
    emit("preview");
    error.value = "";
    if (!options.value.includes(face)) {
      // This comes back here.
      font.value = "sans-serif";
      return;
    }
    if (!value) return;
    if (!/[^\s\p{Cf}\p{Default_Ignorable_Code_Point}]/u.test(value)) {
      error.value = strings.signature.visible;
    } else if (missingGlyph(value, face)) {
      error.value = strings.signature.missing;
    } else {
      draw(value, face);
    }
  },
  { flush: "sync" },
);

function draw(value: string, face: Face) {
  const canvas = document.createElement("canvas");
  canvas.width = WIDTH;
  canvas.height = HEIGHT;
  const context = canvas.getContext("2d");
  if (!context) {
    error.value = strings.signature.failed;
    return;
  }
  context.font = `${LARGEST}px ${face}`;
  const sizeOf = (line: string) =>
    Math.min(LARGEST, ((WIDTH - 200) * LARGEST) / context.measureText(line).width);
  const { lines, size } = split(value, sizeOf);
  if (size < SMALLEST) {
    error.value = strings.signature.shorter;
    return;
  }
  context.font = `${size}px ${face}`;
  context.fillStyle = INK;
  context.textAlign = "center";
  context.textBaseline = "middle";
  lines.forEach((line, index) => {
    const offset = lines.length === 1 ? 0 : size * 1.2 * (index - 0.5);
    context.fillText(line, WIDTH / 2, HEIGHT / 2 + offset);
  });
  emit("preview", toPng(canvas));
}

// One line, or two if it would be too small. Between two words if that is enough, and else
// between any two characters.
function split(value: string, sizeOf: (line: string) => number) {
  let best = { lines: [value], size: sizeOf(value) };
  for (const wordsOnly of [true, false]) {
    if (best.size >= SMALLEST) break;
    for (const { index, segment } of new Intl.Segmenter().segment(value)) {
      if (index === 0 || (wordsOnly && !/\s/u.test(segment))) continue;
      const lines = [value.slice(0, index).trimEnd(), value.slice(index).trimStart()];
      const size = Math.min(...lines.map(sizeOf));
      if (size > best.size) best = { lines, size };
    }
  }
  return best;
}
</script>

<template>
  <div class="type">
    <label>
      {{ label }}
      <input
        v-model="text"
        type="text"
        maxlength="150"
        autocomplete="off"
        spellcheck="false"
        dir="auto"
      />
    </label>
    <label>
      {{ strings.signature.font }}
      <select v-model="font">
        <option v-for="face in options" :key="face" :value="face">
          {{ strings.signature.fonts[face] }}
        </option>
      </select>
    </label>
    <!-- Always there, because a screen reader only announces a change in it. -->
    <p role="alert">{{ error }}</p>
  </div>
</template>
