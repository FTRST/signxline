<script setup lang="ts">
// The sample agreement read as text (Plan 2.4, Task 9): the text view's tree and its
// 50 fields, drawn by the app's own code. Its part of the app loads lazily, as in the app.
import { nextTick, onMounted, reactive, ref } from "vue";

import Shell from "../../src/parts/Shell.vue";
import type { Reflow } from "../../src/api.ts";
import Blocks from "../../src/reflow/Blocks.ts";
import { checked, direction, drawn } from "../../src/reflow/tree.ts";
import treeUrl from "./tree.json?url";

const FIELDS = new Set(Array.from({ length: 50 }, (_, index) => String(index + 1)));

const tree = ref<Reflow>();
const values = reactive<Record<string, string>>({});

// As the app does: the tree is checked, and shown only if it holds every field.
onMounted(async () => {
  const shown = checked(await (await fetch(treeUrl)).json(), FIELDS);
  if (!shown || drawn(shown.blocks).size !== FIELDS.size) throw new Error("the sample tree is not right");
  tree.value = shown;
  await nextTick();
  performance.mark("fields");
  // There is no image: the text is usable once painted. A frame's callback comes
  // before its paint, and the timer after it.
  requestAnimationFrame(() => setTimeout(() => performance.mark("usable")));
});
</script>

<template>
  <Shell>
    <section v-if="tree" class="reflow">
      <div :lang="tree.language" :dir="direction(tree.language)">
        <!-- The sample has no pictures, so no document to fetch them from. -->
        <Blocks :blocks="tree.blocks" :document="1">
          <template #field="{ id }">
            <input v-model="values[id]" :aria-label="`Field ${id}`" />
          </template>
        </Blocks>
      </div>
    </section>
    <p v-else>Loading…</p>
  </Shell>
</template>

<style scoped>
.reflow {
  overflow-wrap: anywhere;
  max-width: 45rem;
}
.reflow :deep(table) { border-collapse: collapse; }
.reflow :deep(:is(th, td)) {
  border: 1px solid var(--border);
  padding: 0.25rem 0.5rem;
  text-align: start;
}
input {
  max-width: 100%;
  border: 1px solid var(--border);
  background: var(--background);
  color: var(--text);
  font: inherit;
}
</style>
