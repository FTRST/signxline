<script setup lang="ts">
import { onMounted, ref, shallowRef, nextTick, useTemplateRef } from "vue";
import * as api from "../api";
import { server as s } from "../strings";
import Envelope from "./Envelope.vue";
import { problem, outcome } from "./messages";
import type { SentPage } from "./types";
const emit = defineEmits<{ lock: [boolean]; settled: [] }>();
const page = shallowRef<SentPage>();
const selected = ref("");
const error = ref("");
const note = ref("");
const busy = ref(false);
const reset = ref(false);
const title = useTemplateRef<HTMLElement>("title");
async function read(start = page.value?.start ?? 0, check?: string) {
  if (busy.value) return;
  busy.value = true;
  error.value = "";
  if (check || start !== page.value?.start) note.value = "";
  try {
    if (check) {
      const result = await api.checkSend(check);
      note.value = check + " " + outcome(result);
      emit("settled");
    }
    if (reset.value) {
      reset.value = false;
      await api.newSentList();
    }
    page.value = await api.sentPage(start);
    emit("settled");
  } catch (reason) {
    error.value = problem(reason);
  } finally {
    busy.value = false;
    await nextTick();
    title.value?.focus();
  }
}
function back(result: string) {
  selected.value = "";
  note.value = result;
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
    @back="back"
    @lock="emit('lock', $event)"
    @settled="emit('settled')"
  />
  <template v-else>
    <h3 tabindex="-1" ref="title">{{ s.sent }}</h3>
    <div role="status">
      <p>{{ note }} {{ error }}</p>
      <p v-if="page && !busy">{{ s.read }} {{ page.read }}</p>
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
          <p v-if="!page.total && !page.unsettled.length">{{ s.empty }}</p>
          <article v-for="item in [...page.unsettled, ...page.items]" :key="item.id">
            <button @click="selected = item.id">{{ item.envelope?.subject || item.id }}</button>
            <span v-if="!item.envelope">{{ s.missing }}</span>
            <span v-else-if="item.state === 'sent'">{{ s.status[item.envelope.status] }}</span>
            <template v-if="item.state !== 'sent'">
              <p>{{ s.state[item.state] }}</p>
              <button @click="read(page.start, item.id)">{{ s.check }}</button>
              <button @click="selected = item.id">{{ s.draft }}</button>
            </template>
            <p>{{ s.dateLabel[item.state] }} {{ item.at }}</p>
            <p v-if="item.envelope?.changed">{{ s.changed }} {{ item.envelope.changed }}</p>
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
