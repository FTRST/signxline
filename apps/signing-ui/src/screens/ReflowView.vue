<!-- A document made from HTML, as text that fits the screen (Plan 2.4, spec §6).
     The page view keeps the fields: this draws each in its line through the slot. -->
<script setup lang="ts">
import { onMounted, shallowRef } from "vue";
import { reflowTree, type Reflow } from "../api.ts";
import Blocks from "../reflow/Blocks.ts";
import { checked, direction, drawn } from "../reflow/tree.ts";
import { useSession } from "../session.ts";
import { t } from "../strings.ts";

const props = defineProps<{ document: number; name: string; fields: Set<string> }>();
/** The document has no text view for this signer, or it couldn't be read: show its pages. */
const emit = defineEmits<{ fallback: []; ready: [] }>();
const { background } = useSession();
const tree = shallowRef<Reflow>();

onMounted(async () => {
  try {
    const answer = await background(() => reflowTree(props.document));
    if (!answer) return;
    const shown = checked(answer.reflow, props.fields);
    // Every field of the signer on this document has to be in the text.
    const ids = shown && drawn(shown.blocks);
    if (shown && ids && [...props.fields].every(id => ids.has(id))) tree.value = shown;
  } catch {
    // A 404 says the fields moved since the layout. The pages show them all.
  }
  if (tree.value) emit("ready");
  else emit("fallback");
});
</script>

<template>
  <section class="reflow" :data-reflow="document">
    <h2>{{ name }}</h2>
    <div v-if="tree" :lang="tree.language" :dir="direction(tree.language)">
      <p v-if="tree.headerLabel" class="label">{{ tree.headerLabel }}</p>
      <Blocks :blocks="tree.blocks">
        <template #field="{ id }"><slot name="field" :id="id" /></template>
      </Blocks>
    </div>
    <p v-else>{{ t("wait") }}</p>
  </section>
</template>

<style scoped>
.reflow {
  overflow-wrap: anywhere;
  max-width: 45rem;
}
.reflow :deep(.table) { overflow-x: auto; }
.reflow :deep(table) { border-collapse: collapse; }
.reflow :deep(:is(th, td)) {
  border: 1px solid var(--border);
  padding: 0.25rem 0.5rem;
  text-align: start;
  vertical-align: top;
}
.reflow :deep(.spot) {
  display: inline-block;
  vertical-align: middle;
  max-width: 100%;
  margin-block: 0.25rem;
}
.reflow :deep(.spot :is(input, textarea, select, button, output)) {
  max-width: 100%;
  min-width: 0;
  scroll-margin-bottom: 30vh;
}
.reflow :deep(.other) {
  display: inline-block;
  padding-inline: 0.25rem;
  border: 1px dashed var(--border);
}
.label { font-weight: bold; }
</style>
