<script setup lang="ts">
import { useTemplateRef } from "vue";
import { moving } from "../document/moving";
import type { PageSize } from "../api";
import { server as s, strings } from "../strings";
import { fieldSizes, type SignerField } from "./types";
const props = defineProps<{
  field: SignerField;
  name: string;
  size: PageSize;
  width: number;
  locked: boolean;
}>();
const emit = defineEmits<{ change: [SignerField]; remove: [] }>();
const root = useTemplateRef<HTMLElement>("root");
const { style, onKey, begin, follow, end, cancel, remove } = moving(
  props,
  root,
  () => ({ ...props.field, ...fieldSizes[props.field.kind] }),
  ({ x, y }) => emit("change", { ...props.field, x, y }),
  () => emit("remove"),
  true,
);
</script>
<template>
  <div
    ref="root"
    class="item signer-field"
    tabindex="0"
    role="group"
    :aria-label="name"
    :aria-description="s.keys + s.space + s.position(field.x, field.y)"
    :style="style"
    @keydown.self="onKey"
    @pointerdown="begin"
    @pointermove="follow"
    @pointerup="end"
    @pointercancel="cancel"
    @lostpointercapture="cancel"
  >
    <span>{{ name }}</span>
    <button type="button" :aria-label="strings.removeItem(name)" @click="remove">
      {{ strings.removeMark }}
    </button>
  </div>
</template>
<style>
.signer-field {
  background: var(--background);
  outline: 2px solid var(--accent);
  line-height: 1.2;
}
.signer-field span {
  display: block;
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
}
.signer-field:is(:hover, :focus-within) span {
  background: var(--background);
  white-space: normal;
}
.server .signer-field button {
  margin: 0;
}
</style>
