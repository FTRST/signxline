<script setup lang="ts">
import { onMounted, ref } from "vue";
import { LostSession, Refused } from "./api";
import { choose, create, creation } from "./queue";
import { mayLeave, visible } from "./switch";

const emit = defineEmits<{ back: []; open: [id: string]; lost: [] }>();
const words = {
  title: "New envelope", file: "First file", create: "Create draft", busy: "Saving",
  saved: "Saved", open: "Open draft", back: "Back to envelopes",
  failed: "Could not save the file. Check the file and try again.",
  uncertain: "The save could not be confirmed. Try again: no second draft is made.",
  abandon: "Discard the chosen file?",
};
const heading = ref<HTMLElement>();
const busy = ref(false);
const error = ref("");
const saved = ref("");

function select(event: Event) {
  error.value = "";
  choose((event.target as HTMLInputElement).files?.[0]);
}
function leave() {
  if (!mayLeave(!!creation.value, !!creation.value && window.confirm(words.abandon))) return;
  choose();
  emit("back");
}
async function start() {
  if (busy.value) return;
  busy.value = true;
  error.value = "";
  try {
    saved.value = await create() ?? "";
  } catch (failure) {
    if (failure instanceof LostSession) emit("lost");
    else error.value = failure instanceof Refused && failure.final ? words.failed : words.uncertain;
  } finally { busy.value = false; }
}
onMounted(() => heading.value?.focus());
</script>

<template>
  <button :disabled="busy" @click="leave">{{ words.back }}</button>
  <h2 ref="heading" tabindex="-1">{{ words.title }}</h2>
  <p role="status">{{ busy ? words.busy : saved ? words.saved : "" }} <bdi>{{ saved }}</bdi></p>
  <button v-if="saved" @click="emit('open', saved)">{{ words.open }}</button>
  <template v-else>
    <label>{{ words.file }} <input type="file" :disabled="busy || !!creation?.attempt" @change="select"></label>
    <p v-if="creation"><bdi>{{ visible(creation.file.name) }}</bdi></p>
    <p v-if="error" role="alert">{{ error }}</p>
    <button :disabled="busy || !creation" @click="start">{{ words.create }}</button>
  </template>
</template>
