<script setup lang="ts">
import { computed, useTemplateRef } from "vue";
import { strings } from "../strings";
import type { ItemName } from "./values";

type Action = "open" | "save" | "close";

const ITEMS: ItemName[] = ["text", "date", "check", "signature", "initials"];

const props = defineProps<{ unsaved: boolean; saving: boolean; locked: boolean }>();
const emit = defineEmits<{ press: [action: Action]; place: [item: ItemName] }>();

// Not `disabled` below, so that a button keeps the focus while it does nothing.
const isHeld = computed(() => props.saving || props.locked);

function press(action: Action) {
  if (!isHeld.value) emit("press", action);
}

function place(item: ItemName) {
  if (!props.locked) emit("place", item);
}

const save = useTemplateRef<HTMLElement>("save");
defineExpose({ focusSave: () => save.value?.focus() });
</script>

<template>
  <div class="toolbar">
    <div class="buttons" role="group" :aria-label="strings.toolbar.label">
      <button type="button" :aria-disabled="isHeld" @click="press('open')">
        {{ strings.openPdf }}
      </button>
      <button
        ref="save"
        type="button"
        class="primary"
        :aria-disabled="isHeld"
        @click="press('save')"
      >
        {{ strings.toolbar.save }}
      </button>
      <button type="button" :aria-disabled="isHeld" @click="press('close')">
        {{ strings.toolbar.close }}
      </button>
      <span class="state">
        {{ unsaved ? strings.toolbar.unsaved : strings.toolbar.saved }}
      </span>
    </div>
    <div class="buttons" role="group" :aria-label="strings.toolbar.place">
      <button
        v-for="item in ITEMS"
        :key="item"
        type="button"
        :aria-disabled="locked"
        @click="place(item)"
      >
        {{ strings.items[item] }}
      </button>
    </div>
  </div>
</template>

<style>
.toolbar .buttons {
  margin: 0.5rem 0;
}
.toolbar .state {
  align-self: center;
}
</style>
