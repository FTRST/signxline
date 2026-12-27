<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { LostSession, type Edit } from "./api";
import { discard, reapply, stored, type Work } from "./queue";
import { labels } from "./strings";
import { visible } from "./switch";

const props = defineProps<{ work: Work }>();
const emit = defineEmits<{ lost: []; discarded: []; retry: [] }>();
const words = {
  title: "Your changes are not saved",
  changed: "This envelope was changed elsewhere since you opened it.",
  expired: "It is no longer possible to tell whether your last save arrived.",
  gone: "This envelope is no longer available. Copy what you still need.",
  locked: "It can no longer be edited, so your changes can't be applied. Copy what you still need.",
  unloaded: "The current version could not be loaded.", retry: "Try again",
  current: "Current version", yours: "Your version", empty: "Empty",
  use: (name: string) => `Use my version of: ${name}`,
  apply: "Apply the selected changes", discard: "Discard my changes",
};
const heading = ref<HTMLElement>();
const chosen = ref<Edit["op"][]>([]);
const open = computed(() => props.work.halted !== "gone" && !!props.work.fresh?.rights.includes("save"));

async function apply() {
  const fresh = props.work.fresh;
  if (!fresh) return;
  try {
    await reapply(fresh, props.work.pending.filter(e => chosen.value.includes(e.op)));
  } catch (error) {
    if (error instanceof LostSession) emit("lost");
  }
}
function drop() {
  discard(props.work.id);
  emit("discarded");
}
onMounted(() => heading.value?.focus());
</script>

<template>
  <section role="group" aria-labelledby="conflict">
    <h3 id="conflict" ref="heading" tabindex="-1">{{ words.title }}</h3>
    <p>{{ words[work.halted!] }}</p>
    <p v-if="work.fresh && !open">{{ words.locked }}</p>
    <p v-if="work.halted !== 'gone' && !work.fresh" role="alert">
      {{ words.unloaded }} <button type="button" @click="emit('retry')">{{ words.retry }}</button>
    </p>
    <form @submit.prevent="apply">
      <section v-for="edit in work.pending" :key="edit.op">
        <h4>{{ labels[edit.op] }}</h4>
        <div class="versions">
          <div v-if="work.fresh"><strong>{{ words.current }}</strong>
            <p><bdi>{{ visible(stored(work.fresh, edit.op)) || words.empty }}</bdi></p></div>
          <div><strong>{{ words.yours }}</strong>
            <p><bdi>{{ visible(edit.value) || words.empty }}</bdi></p></div>
        </div>
        <label v-if="open"><input v-model="chosen" type="checkbox" :value="edit.op" /> {{ words.use(labels[edit.op]) }}</label>
      </section>
      <button v-if="open" :disabled="!chosen.length">{{ words.apply }}</button>
      <button type="button" @click="drop">{{ words.discard }}</button>
    </form>
  </section>
</template>

<style scoped>
.versions { display: grid; gap: 1rem; grid-template-columns: repeat(auto-fit, minmax(min(100%, 16rem), 1fr)); }
p { white-space: pre-wrap; }
label { display: block; padding-block: .5rem; }
</style>
