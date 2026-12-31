<script setup lang="ts">
import { computed, onMounted, ref, shallowRef, useTemplateRef } from "vue";
import * as api from "../api";
import { server as s } from "../strings";
import { problem, outcome } from "./messages";
import type { EnvelopeView } from "./types";
const props = defineProps<{ id: string }>();
const emit = defineEmits<{ back: [string]; lock: [boolean]; settled: [] }>();
const view = shallowRef<EnvelopeView>();
const title = useTemplateRef<HTMLElement>("title");
const note = ref("");
const error = ref("");
const busy = ref(false);
const downloading = ref(false);
async function run(action: () => Promise<void>) {
  if (busy.value) return;
  busy.value = true;
  emit("lock", true);
  error.value = "";
  try {
    await action();
  } catch (reason) {
    error.value = problem(reason);
  } finally {
    busy.value = downloading.value = false;
    emit("lock", false);
    title.value?.focus();
  }
}
async function read() {
  view.value = await api.envelope(props.id);
  emit("settled");
}
async function check(send: boolean) {
  const result = await (send ? api.sendDraft : api.checkSend)(props.id);
  note.value = outcome(result);
  emit("settled");
  // Keep the last reading if the refresh fails, but never offer to send
  // a draft again after the app confirmed it was sent.
  if (view.value) view.value = { ...view.value, state: result.state };
  await read();
}
async function download() {
  downloading.value = true;
  note.value = (await api.download(props.id)) ? s.downloaded : s.errors.cancelled;
}
async function cancel() {
  try {
    await api.cancelDownload();
  } catch (reason) {
    error.value = problem(reason);
  }
}
const status = computed(() =>
  view.value?.state === "sent"
    ? view.value.status === "created"
      ? s.state.sent
      : s.status[view.value.status]
    : view.value && s.state[view.value.state],
);
onMounted(() => run(read));
</script>
<template>
  <h3 ref="title" tabindex="-1">{{ view?.subject || id }}</h3>
  <div role="status">
    {{ note }} {{ error }}
    <p v-if="view && !busy">{{ s.read }} {{ view.read }}</p>
  </div>
  <fieldset :disabled="busy">
    <button @click="emit('back', note)">{{ s.sent }}</button>
    <button @click="run(read)">{{ s.refresh }}</button>
    <button @click="run(api.openConsole)">{{ s.console }}</button>
    <template v-if="view">
      <p>{{ status }}</p>
      <p v-if="view.state === 'sent' && view.sent">{{ s.time }} {{ view.sent }}</p>
      <p v-if="view.changed">{{ s.changed }} {{ view.changed }}</p>
      <h4>{{ s.signers }}</h4>
      <ul>
        <li v-for="(person, i) in view.signers" :key="i">
          {{ person.order }} {{ s.dot }} {{ person.name }} {{ person.email }} {{ s.dot }}
          <span v-if="view.state === 'sent' || person.status !== 'sent'">
            {{ s.person[person.status] }}
          </span>
        </li>
      </ul>
      <template v-if="view.state !== 'sent'">
        <button @click="run(() => check(false))">{{ s.check }}</button>
        <p>{{ s.asWas }}</p>
        <button @click="run(() => check(true))">{{ s.draft }}</button>
      </template>
      <button v-if="view.status === 'completed' && view.canDownload" @click="run(download)">
        {{ s.download }}
      </button>
      <p v-else-if="view.status === 'completed'">{{ s.errors.noSealedFile }}</p>
    </template>
  </fieldset>
  <button v-if="downloading" @click="cancel">{{ s.cancel }}</button>
</template>
