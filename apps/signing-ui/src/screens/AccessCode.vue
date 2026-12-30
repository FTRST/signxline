<!-- Asks for the sender's code, or says until when none can be tried. -->
<script setup lang="ts">
import { useWait } from "../deadline.ts";
import { ref } from "vue";

import { ApiError, getState, sendCode } from "../api.ts";
import { useSession } from "../session.ts";
import { problemText, t } from "../strings.ts";

const { state, busy, run } = useSession();
const waiting = useWait();
const code = ref("");
/** What is wrong with the code itself. */
const wrong = ref("");
const error = ref("");
const field = ref<HTMLInputElement>();

async function send() {
  if (busy.value) {
    return;
  }
  wrong.value = error.value = "";
  const sent = code.value;
  if (sent.trim() === "") {
    wrong.value = t("code.empty");
  } else {
    // As it was typed: a space can be a part of it.
    await run(() => sendCode(sent)).catch((e) => {
      if (e instanceof ApiError && e.code === "wrong_code") {
        wrong.value = t(sent === sent.trim() ? "code.wrong" : "code.wrong_space");
      } else {
        error.value = problemText(e);
      }
    });
  }
  if (wrong.value) {
    field.value?.focus();
  }
}

async function look() {
  if (busy.value || waiting.value) {
    return;
  }
  error.value = "";
  await run(getState).then(
    () => {
      if (state.value.step === "locked") {
        error.value = t("locked.still");
      }
    },
    (e) => (error.value = problemText(e)),
  );
}
</script>

<template>
  <template v-if="state.step === 'locked'">
    <h1 tabindex="-1">{{ t("locked.title") }}</h1>
    <p>{{ t("locked.help") }}</p>
    <p v-if="error" class="error" role="alert">{{ error }}</p>
    <button type="button" class="main" :aria-disabled="busy || waiting" @click="look">{{ t("retry") }}</button>
  </template>
  <form v-else novalidate @submit.prevent="send">
    <h1 tabindex="-1">{{ t("code.title") }}</h1>
    <p>{{ t("code.text") }}</p>
    <label for="code">{{ t("code.label") }}</label>
    <p id="code-hint" class="hint">{{ t("code.hint") }}</p>
    <input
      id="code"
      ref="field"
      v-model="code"
      type="text"
      autocomplete="off"
      autocapitalize="none"
      autocorrect="off"
      spellcheck="false"
      :readonly="busy"
      :aria-invalid="wrong ? true : undefined"
      :aria-describedby="wrong ? 'code-wrong code-hint' : 'code-hint'"
    />
    <p v-if="wrong" id="code-wrong" class="error" role="alert">{{ wrong }}</p>
    <p v-if="error" class="error" role="alert">{{ error }}</p>
    <button type="submit" class="main" :aria-disabled="busy">{{ t("continue") }}</button>
  </form>
</template>
