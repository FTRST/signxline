<script setup lang="ts">
import { onMounted, reactive, ref, shallowRef, nextTick, useTemplateRef } from "vue";
import * as api from "../api";
import { server as s } from "../strings";
import Envelope from "./Envelope.vue";
import { problem, outcome, settled, when } from "./messages";
import type { EnvelopeStatus, SendOutcome, SentItem, SentPage } from "./types";
const emit = defineEmits<{ lock: [boolean]; settled: [] }>();
const page = shallowRef<SentPage>();
const selected = ref("");
const error = ref("");
const note = ref("");
const busy = ref(false);
const reset = ref(false);
const title = useTemplateRef<HTMLElement>("title");
// The app has said that these were sent. The list can be older, or not know it.
const confirmed = reactive(new Set<string>());
const stateOf = (item: SentItem) => (confirmed.has(item.id) ? "sent" : item.state);
// A reading from before the send still has a draft.
const sentText = (status: EnvelopeStatus) =>
  status === "created" ? s.state.sent : s.status[status];
async function read(start = page.value?.start ?? 0, check?: string, forget?: string) {
  if (busy.value) return;
  busy.value = true;
  error.value = "";
  note.value = "";
  let result: SendOutcome | undefined;
  try {
    if (check) {
      result = await api.checkSend(check);
      note.value = check + " " + outcome(result);
      if (result.state === "sent") confirmed.add(check);
      emit("settled");
    }
    if (forget) {
      await api.forgetSend(forget);
      note.value = forget + " " + s.forgotten;
      if (page.value) {
        const unsettled = page.value.unsettled.filter((item) => item.id !== forget);
        page.value = { ...page.value, unsettled };
      }
      emit("settled");
    }
    if (reset.value) {
      reset.value = false;
      await api.newSentList();
    }
    page.value = await api.sentPage(start);
    // Every one that isn't settled is on every page.
    if (check && result && !page.value.unsettled.some((item) => item.id === check))
      note.value = check + " " + settled(result);
    emit("settled");
  } catch (reason) {
    error.value = problem(reason);
  } finally {
    busy.value = false;
    await nextTick();
    title.value?.focus();
  }
}
function back() {
  selected.value = "";
  void read();
}
async function consolePage() {
  try {
    await api.openConsole();
  } catch (reason) {
    error.value = problem(reason);
  }
}
onMounted(() => read());
</script>
<template>
  <Envelope
    v-if="selected"
    :id="selected"
    :sent="confirmed.has(selected)"
    @back="back"
    @lock="emit('lock', $event)"
    @settled="emit('settled')"
    @sent="confirmed.add(selected)"
  />
  <template v-else>
    <h3 tabindex="-1" ref="title">{{ s.sent }}</h3>
    <div role="status">
      <p>{{ note }} {{ error }}</p>
      <p v-if="page && !busy">{{ s.read }} {{ when(page.read) }}</p>
    </div>
    <fieldset :disabled="busy">
      <template v-if="reset">
        <p>{{ s.resetAsk }}</p>
        <button @click="read(0)">{{ s.reset }}</button
        ><button @click="reset = false">{{ s.cancel }}</button>
      </template>
      <template v-else>
        <button @click="read()">{{ s.refresh }}</button>
        <button v-if="error === s.errors.sentListUnreadable" @click="reset = true">
          {{ s.reset }}
        </button>
        <button @click="consolePage">{{ s.console }}</button>
        <template v-if="page">
          <p v-if="!page.everywhere">{{ s.onlyHere }}</p>
          <p v-if="!page.total && !page.unsettled.length">{{ s.empty }}</p>
          <article v-for="item in [...page.unsettled, ...page.items]" :key="item.id">
            <button @click="selected = item.id">{{ item.envelope?.subject || item.id }}</button>
            <span v-if="!item.envelope">{{ s.missing }}</span>
            <span v-else-if="stateOf(item) === 'sent'">{{ sentText(item.envelope.status) }}</span>
            <template v-if="stateOf(item) !== 'sent'">
              <p>{{ s.state[item.state] }}</p>
              <button @click="read(page.start, item.id)">{{ s.check }}</button>
              <button v-if="item.envelope" @click="selected = item.id">{{ s.draft }}</button>
              <button v-else @click="read(page.start, undefined, item.id)">
                {{ s.forgetOne }}
              </button>
            </template>
            <p v-if="stateOf(item) === 'sent' && item.envelope?.sent">
              {{ s.time }} {{ when(item.envelope.sent) }}
            </p>
            <p v-else-if="item.at">{{ s.recorded }} {{ when(item.at) }}</p>
            <p v-if="item.envelope?.changed">{{ s.changed }} {{ when(item.envelope.changed) }}</p>
          </article>
          <button v-if="page.start" @click="read(Math.max(0, page.start - 25))">
            {{ s.previous }}
          </button>
          <button v-if="page.start + 25 < page.total" @click="read(page.start + 25)">
            {{ s.next }}
          </button>
        </template>
      </template>
    </fieldset>
  </template>
</template>
