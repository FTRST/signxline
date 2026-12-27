<script setup lang="ts">
import { onMounted, ref } from "vue";
import { createDraft, LostSession, Refused, upload } from "./api";

const emit = defineEmits<{ back: []; open: [id: string]; lost: [] }>();
const words = {
  title: "New envelope", file: "First file", create: "Create draft", busy: "Saving",
  saved: "Saved", open: "Open draft", back: "Back to envelopes",
  failed: "Could not save the file. Check the file and try again.",
  uncertain: "The save could not be confirmed. Retry with the same file or check the envelope list.",
};
const heading = ref<HTMLElement>();
const file = ref<File>();
const busy = ref(false);
const error = ref("");
const saved = ref("");
let requestId = "";
let creation = "";
let handle = "";

function select(event: Event) {
  file.value = (event.target as HTMLInputElement).files?.[0];
  requestId = crypto.randomUUID();
  creation = crypto.randomUUID();
  handle = error.value = "";
}
async function create() {
  if (busy.value || !file.value) return;
  busy.value = true;
  error.value = "";
  try {
    if (!handle) handle = (await upload({ file: file.value, requestId })).handle;
    saved.value = (await createDraft({ handle, requestId: creation })).ref.id;
  } catch (failure) {
    if (failure instanceof LostSession) emit("lost");
    else if (failure instanceof Refused && failure.final) {
      error.value = words.failed;
      handle = "";
      requestId = crypto.randomUUID();
      creation = crypto.randomUUID();
    } else error.value = words.uncertain;
  } finally { busy.value = false; }
}
onMounted(() => heading.value?.focus());
</script>

<template>
  <button :disabled="busy" @click="emit('back')">{{ words.back }}</button>
  <h2 ref="heading" tabindex="-1">{{ words.title }}</h2>
  <p role="status">{{ busy ? words.busy : saved ? words.saved : "" }} <bdi>{{ saved }}</bdi></p>
  <button v-if="saved" @click="emit('open', saved)">{{ words.open }}</button>
  <template v-else>
    <label>{{ words.file }} <input type="file" :disabled="busy" @change="select"></label>
    <p v-if="error" role="alert">{{ error }}</p>
    <button :disabled="busy || !file" @click="create">{{ words.create }}</button>
  </template>
</template>
