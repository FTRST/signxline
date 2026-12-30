<script setup lang="ts">
import { ref } from "vue";

import { getState } from "../api.ts";
import { useSession } from "../session.ts";
import { problemText, t } from "../strings.ts";

const { state, busy, run } = useSession();
const message = ref("");

async function retry() {
  if (busy.value) return;
  message.value = "";
  try {
    await run(getState);
    if (state.value.step === "held") message.value = t("held.still");
  } catch (error) {
    message.value = problemText(error);
  }
}
</script>

<template>
  <h1 tabindex="-1">{{ t("held.title") }}</h1>
  <p>{{ t("held.text") }}</p>
  <p v-if="message" role="alert">{{ message }}</p>
  <button type="button" class="main" :aria-disabled="busy" @click="retry">{{ t("waiting.again") }}</button>
</template>
