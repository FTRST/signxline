<!-- An item that the user placed, with its keys, its corner and its button. -->
<script setup lang="ts">
import { computed, useTemplateRef, watchEffect } from "vue";
import type { PageSize, Placed } from "../api";
import { drawPicture } from "../sign/images";
import { strings } from "../strings";
import { moving } from "./moving";
import { nameOf, type Item } from "./values";

const props = defineProps<{
  item: Item;
  size: PageSize;
  // Of the page, in CSS pixels.
  width: number;
  locked: boolean;
  unusable: boolean;
  // The image of this signature or of these initials. Without it, the name is shown.
  picture?: ImageBitmap;
}>();
const emit = defineEmits<{
  change: [change: Partial<Pick<Placed, "rect" | "kind">>];
  remove: [];
}>();

const root = useTemplateRef<HTMLElement>("root");
const { style, onKey, begin, follow, end, cancel, remove } = moving(
  props,
  root,
  () => props.item.rect,
  (rect) => emit("change", { rect }),
  () => emit("remove"),
);

const text = computed(() =>
  typeof props.item.kind === "string" ? undefined : props.item.kind.text,
);
const name = computed(() => strings.items[nameOf(props.item.kind)]);
const sign = computed(() => (props.item.kind === "check" ? strings.checked : name.value));
const hasPicture = computed(
  () => ["signature", "initials"].includes(nameOf(props.item.kind)) && !!props.picture,
);
const canvas = useTemplateRef<HTMLCanvasElement>("canvas");
watchEffect(() => drawPicture(canvas.value, props.picture), { flush: "post" });
const attributes = computed(() => ({
  "aria-label": strings.itemOn(name.value, props.item.page),
  "aria-description": props.unusable
    ? `${strings.unusableHint} ${strings.itemKeys}`
    : strings.itemKeys,
}));
function onText(event: Event) {
  if (!text.value) return;
  const { value } = event.target as HTMLInputElement | HTMLTextAreaElement;
  emit("change", { kind: { text: { value, multiline: text.value.multiline } } });
}
</script>

<template>
  <!-- `aria-disabled` and no other tabindex while it is locked, so that it keeps the
       focus. -->
  <div
    ref="root"
    class="item"
    :class="{ unusable, text }"
    role="group"
    tabindex="0"
    v-bind="attributes"
    :aria-disabled="locked"
    :style="style"
    @keydown.self="onKey"
    @pointerdown="begin"
    @pointermove="follow"
    @pointerup="end"
    @pointercancel="cancel"
    @lostpointercapture="cancel"
  >
    <textarea
      v-if="text?.multiline"
      :value="text.value"
      :aria-label="name"
      :aria-invalid="unusable || undefined"
      autocomplete="off"
      spellcheck="false"
      @input="onText"
    ></textarea>
    <input
      v-else-if="text"
      type="text"
      :value="text.value"
      :aria-label="name"
      :aria-invalid="unusable || undefined"
      autocomplete="off"
      spellcheck="false"
      @input="onText"
    />
    <canvas v-else-if="hasPicture" ref="canvas" aria-hidden="true"></canvas>
    <span v-else class="sign" aria-hidden="true">{{ sign }}</span>
    <span v-if="unusable" class="mark" aria-hidden="true">{{ strings.unusableMark }}</span>
    <button type="button" :aria-label="strings.removeItem(name)" @click="remove">
      {{ strings.removeMark }}
    </button>
    <span class="corner" aria-hidden="true"></span>
  </div>
</template>

<style>
.item {
  position: absolute;
  isolation: isolate;
  outline: 1px solid var(--border);
  cursor: move;
  touch-action: none;
  -webkit-user-select: none;
  user-select: none;
}
.item:is(:hover, :focus-within) {
  z-index: 2;
}
.item.unusable {
  outline: 3px dashed var(--danger);
}
/* Not `:focus-visible`, see FieldInput.vue. */
.item.item:focus {
  outline: 3px solid var(--accent);
}
/* Around it, the pointer gets it too: a small one is hard to hit, and in a text the
   pointer selects. */
.item::before {
  content: "";
  position: absolute;
  inset: min(-0.5rem, calc((var(--side) - 24px) / 2));
  z-index: -1;
}
.item :is(textarea, input) {
  display: block;
  width: 100%;
  height: 100%;
  margin: 0;
  padding: 0;
  border: none;
  outline-offset: 0;
  background: transparent;
  color: var(--text);
  font-family: inherit;
  /* The copy has 10 points, or less if the text needs it. */
  font-size: min(calc(10 * var(--point)), calc(0.7 * var(--side)));
  line-height: 1.2;
  resize: none;
  cursor: text;
  -webkit-user-select: text;
  user-select: text;
}
/* While it is edited, it must be readable on a dark part of the page too. */
.item :is(textarea, input):focus {
  background: var(--background);
}
.item .sign {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 100%;
  height: 100%;
  overflow: hidden;
  font-size: min(1rem, calc(0.7 * var(--side)));
  line-height: 1;
}
/* As in the copy: whole, and at the bottom left of its place. */
.item canvas {
  display: block;
  width: 100%;
  height: 100%;
  object-fit: contain;
  object-position: left bottom;
}
/* Above the item, where it hides nothing of it. */
.item button {
  display: none;
  position: absolute;
  right: 0;
  bottom: 100%;
  width: 24px;
  height: 24px;
  min-height: 0;
  padding: 0;
  line-height: 1;
  cursor: pointer;
}
.item .corner {
  display: none;
  position: absolute;
  top: calc(100% - 8px);
  left: calc(100% - 8px);
  width: 24px;
  height: 24px;
  cursor: nwse-resize;
}
.item .corner::after {
  content: "";
  position: absolute;
  top: 4px;
  left: 4px;
  width: 8px;
  height: 8px;
  background: var(--accent);
}
.item:is(:hover, :focus-within) > :is(button, .corner) {
  display: block;
}
.item .mark {
  position: absolute;
  top: -0.5rem;
  left: -0.25rem;
  padding: 0 0.125rem;
  background: var(--background);
  color: var(--danger);
  font-size: 0.875rem;
  font-weight: bold;
  line-height: 1;
}
</style>
