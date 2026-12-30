<script setup lang="ts">
import { computed, nextTick, onUnmounted, ref, watch } from "vue";
import { ApiError, type Challenge, type PhoneRequest } from "../api.ts";
import { problemText, t } from "../strings.ts";
import PhoneCode from "./PhoneCode.vue";

const props = defineProps<{
  page: Challenge;
  busy: boolean;
  request: (body: PhoneRequest) => Promise<void>;
}>();
// Only the choice screen can differ from the server while a code is live.
const choosing = ref(!!props.page.expiresAt && history.state?.chooseAgain === props.page.expiresAt);
const index = ref(choosing.value && props.page.index === 0 ? 1 : 0);
const entering = computed(() => props.page.step === "phone_code" && !choosing.value);
const error = ref("");
const wrong = ref("");
const waiting = ref(false);
let timer: ReturnType<typeof setTimeout>;
watch(() => props.page, page => {
  clearTimeout(timer);
  const delay = Date.parse(page.retryAt ?? "") - Date.now();
  waiting.value = delay > 0;
  if (waiting.value) timer = setTimeout(() => waiting.value = false, delay);
}, { immediate: true });
onUnmounted(() => clearTimeout(timer));

async function choose() {
  if (props.busy) return;
  index.value = props.page.index === 0 ? 1 : 0;
  history.replaceState({ ...history.state, chooseAgain: props.page.expiresAt }, "");
  choosing.value = true;
  error.value = wrong.value = "";
  await nextTick();
  document.querySelector<HTMLElement>("main h1")?.focus();
}

async function send(body: PhoneRequest) {
  if (props.busy || ("way" in body && waiting.value)) return;
  error.value = wrong.value = "";
  if ("code" in body && !/^\d{6}$/.test(body.code)) {
    wrong.value = t("phone.invalid");
  } else {
    try {
      await props.request(body);
      if (history.state?.chooseAgain) history.replaceState({ ...history.state, chooseAgain: null }, "");
      choosing.value = false;
      await nextTick();
      if ("code" in body && props.page.step === "phone" && !props.page.refused && !props.page.unavailable) {
        error.value = t("phone.expired");
      }
      document.querySelector<HTMLElement>("main h1")?.focus();
    } catch (e) {
      if (e instanceof ApiError && e.code === "wrong_code") wrong.value = t("code.wrong");
      else error.value = problemText(e);
    }
  }
  if (wrong.value) {
    await nextTick();
    document.getElementById("phone-code")?.focus();
  }
}
</script>

<template>
  <h1 tabindex="-1">{{ t(entering ? "phone.enter" : "phone.title") }}</h1>
  <p v-if="error" class="error" role="alert">{{ error }}</p>
  <p v-if="page.unavailable">{{ t("phone.unavailable", { name: page.senderName || t("phone.sender") }) }}</p>
  <PhoneCode v-else-if="entering" :key="page.expiresAt" :page="page" :busy="busy" :waiting="waiting"
    :wrong="wrong" @send="send" @choose="choose" />
  <template v-else>
    <p v-if="page.refused" class="error" role="alert">{{ t("phone.refused") }}</p>
    <fieldset>
      <legend>{{ t("phone.choose") }}</legend>
      <label v-for="(number, i) in page.numbers" :key="i">
        <input v-model="index" type="radio" name="choice" :value="i" :disabled="busy" />
        {{ number }}
      </label>
      <button class="main" :aria-disabled="busy || waiting" @click="send({ index, way: 'text' })">{{ t("phone.text") }}</button>
      <button v-if="page.calls" :aria-disabled="busy || waiting" @click="send({ index, way: 'call' })">{{ t("phone.call") }}</button>
    </fieldset>
  </template>
</template>

<style scoped>
fieldset { border: 0; padding: 0; margin: 1rem 0; min-width: 0; max-width: 30rem; }
label { display: flex; gap: .75rem; align-items: center; min-height: 3rem; padding: 0 .75rem;
  border: 1px solid var(--border); border-radius: .25rem; cursor: pointer; font-size: 1.25rem; }
input { width: 1.25rem; height: 1.25rem; min-height: 0; accent-color: var(--accent); }
button { margin: .75rem .75rem 0 0; }
</style>
