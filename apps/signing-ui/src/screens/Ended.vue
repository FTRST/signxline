<!-- The steps at which there is nothing to do here, or nothing yet. -->
<script setup lang="ts">
import { computed, ref } from "vue";

import { getState } from "../api.ts";
import { useSession } from "../session.ts";
import { problemText, t, type Key } from "../strings.ts";

const { state, busy, run, lost, closeLost } = useSession();
const error = ref("");

const step = computed(() => state.value.step);
const close = computed(() => state.value.brand?.links?.closeButton);
const words: Partial<Record<string, [Key, Key]>> = {
  waiting: ["waiting.title", "waiting.text"],
  done: ["done.title", "done.text"],
  declined: ["declined.title", "declined.text"],
  voided: ["voided.title", "voided.text"],
  later: ["later.title", "later.text"],
  returned: ["returned.title", "returned.text"],
  leaving: ["leaving.title", "leaving.text"],
};
const host = computed(() => state.value.inPerson?.hostName);
const shown = computed(() => (step.value === "later" && host.value ? (["later.title", "later.host"] as const) : words[state.value.step]) ?? (["over.title", "over.text"] as const));

async function look() {
  if (busy.value) {
    return;
  }
  error.value = "";
  await run(getState).then(
    () => {
      if (step.value === "waiting") {
        error.value = t("waiting.still");
      }
    },
    (e) => (error.value = problemText(e)),
  );
}
</script>

<template>
  <h1 tabindex="-1">{{ t(shown[0]) }}</h1>
  <p>{{ t(shown[1]) }}</p>
  <p v-if="host && (step === 'done' || step === 'declined' || step === 'voided')">{{ t("returned.to", { host }) }}</p>
  <a v-if="step === 'done' && 'ownCopy' in state && state.ownCopy" href="/signing/api/download/files/own-copy" download>{{ t("download.own") }}</a>
  <template v-if="lost.length">
    <p role="alert">{{ t("pages.lost") }}</p>
    <ul><li v-for="(name, index) in lost" :key="index">{{ name }}</li></ul>
    <button type="button" class="main" @click="closeLost">{{ t("close") }}</button>
  </template>
  <p v-else-if="step === 'over' || step === 'later'">{{ t("again") }}</p>
  <template v-if="step === 'waiting'">
    <p v-if="error" class="error" role="alert">{{ error }}</p>
    <button type="button" class="main" :aria-disabled="busy" @click="look">{{ t("waiting.again") }}</button>
  </template>
  <p v-if="step === 'over' && state.timeoutPage"><a :href="state.timeoutPage" rel="noreferrer">{{ t("timeout.link") }}</a></p>
  <p v-if="close && ['later', 'done', 'declined', 'voided', 'returned', 'over'].includes(step)"><a :href="close.address" rel="noreferrer">{{ close.text }}</a></p>
</template>
