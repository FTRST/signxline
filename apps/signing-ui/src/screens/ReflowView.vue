<!-- A document made from HTML, as text that fits the screen (Plan 2.4, spec §6).
     The page view keeps the fields: this draws each in its line through the slot. -->
<script setup lang="ts">
import { nextTick, onBeforeUnmount, onMounted, shallowRef, useTemplateRef } from "vue";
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
const root = useTemplateRef<HTMLElement>("root");

// A table wider than the screen scrolls sideways: it then takes the focus, with a role and a name,
// so that the keyboard can scroll it in every browser (WCAG 2.1.1).
function markWide() {
  for (const box of root.value?.querySelectorAll<HTMLElement>(".table") ?? []) {
    if (box.scrollWidth > box.clientWidth) {
      box.tabIndex = 0;
      box.setAttribute("role", "region");
      box.setAttribute("aria-label", t("reflow.table"));
    } else {
      box.removeAttribute("tabindex");
      box.removeAttribute("role");
      box.removeAttribute("aria-label");
    }
  }
}
onBeforeUnmount(() => removeEventListener("resize", markWide));

/** A text without its picture would hide something from the signer. The pages show it. */
function onError(event: Event) {
  if ((event.target as Element).classList.contains("picture")) emit("fallback");
}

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
  if (tree.value) {
    emit("ready");
    await nextTick();
    markWide();
    addEventListener("resize", markWide);
  } else emit("fallback");
});
</script>

<template>
  <section ref="root" class="reflow" :data-reflow="document">
    <h2>{{ name }}</h2>
    <div v-if="tree" class="text" :lang="tree.language" :dir="direction(tree.language)" @error.capture="onError">
      <p v-if="tree.headerLabel" class="label">{{ tree.headerLabel }}</p>
      <Blocks :blocks="tree.blocks" :document="document">
        <template #field="{ id, option }"><slot name="field" :id="id" :option="option" /></template>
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
/* The reader has joined white space already, except in <pre>, whose spaces line up columns. */
.text { white-space: pre-wrap; }
.reflow :deep(.table) { overflow-x: auto; }
/* The page's lists have no bullets nor indent: the document's keep both, at every level. */
.reflow :deep(:is(ul, ol)) {
  max-width: none;
  margin: 0.5rem 0;
  padding-inline-start: 1.75rem;
}
.reflow :deep(ul) { list-style-type: disc; }
.reflow :deep(:is(ul, ol) ul) { list-style-type: circle; }
.reflow :deep(:is(ul, ol) :is(ul, ol) ul) { list-style-type: square; }
.reflow :deep(li) {
  padding: 0;
  border-bottom: 0;
}
.reflow :deep(table) { border-collapse: collapse; }
/* A picture is made smaller to fit the screen, keeping the shape it has on the page. */
.reflow :deep(.picture) { display: block; max-width: 100%; height: auto; }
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
