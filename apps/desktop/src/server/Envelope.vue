<script setup lang="ts">
import { computed, onMounted, ref, shallowRef, useTemplateRef } from "vue";
import * as api from "../api";
import { server as s } from "../strings";
import { problem, outcome, settled, when } from "./messages";
import type { EnvelopeView } from "./types";
const props = defineProps<{ id: string; sent: boolean }>();
const emit = defineEmits<{ back: []; lock: [boolean]; settled: []; sent: [] }>();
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
// The app has said that it was sent. If it couldn't write that down, a reading can still
// call it unknown.
let isSent = props.sent;
async function read() {
  const now = await api.envelope(props.id);
  view.value = isSent ? { ...now, state: "sent" } : now;
  emit("settled");
}
async function refresh() {
  await read();
  note.value = "";
}
async function check(send: boolean) {
  const result = await (send ? api.sendDraft : api.checkSend)(props.id);
  note.value = outcome(result);
  if (result.state === "sent") {
    isSent = true;
    emit("sent");
  }
  emit("settled");
  // Keep the last reading if the refresh fails, but never offer to send
  // a draft again after the app confirmed it was sent.
  if (view.value) view.value = { ...view.value, state: isSent ? "sent" : result.state };
  await read();
  if (view.value?.state === "sent") note.value = settled(result);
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
    <template v-if="view && !busy">
      <p>{{ status }}</p>
      <p>{{ s.read }} {{ when(view.read) }}</p>
    </template>
  </div>
  <fieldset :disabled="busy">
    <button @click="emit('back')">{{ s.sent }}</button>
    <button @click="run(refresh)">{{ s.refresh }}</button>
    <button @click="run(api.openConsole)">{{ s.console }}</button>
    <template v-if="view">
      <p v-if="view.state === 'sent' && view.sent">{{ s.time }} {{ when(view.sent) }}</p>
      <p v-if="view.changed">{{ s.changed }} {{ when(view.changed) }}</p>
      <h4>{{ s.signers }}</h4>
      <ul>
        <li v-for="(person, i) in view.signers" :key="i">
          {{ person.order }} {{ s.dot }} {{ person.name }} {{ person.email }} {{ s.dot }}
          <span v-if="view.state === 'sent' || person.status !== 'sent'">
            {{ s.person[person.status] }}
          </span>
          <p v-if="person.reason">{{ s.reason }} {{ person.reason }}</p>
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
