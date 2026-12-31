<script setup lang="ts">
import { ref } from "vue";
import type { Challenge, PhoneRequest } from "../api.ts";
import { t } from "../strings.ts";

defineProps<{ page: Challenge; busy: boolean; waiting: boolean; wrong: string }>();
defineEmits<{ send: [body: PhoneRequest]; choose: [] }>();
const code = ref("");
</script>

<template>
  <form novalidate @submit.prevent="$emit('send', { code })">
    <label for="phone-code">{{ t("phone.label") }}</label>
    <p id="phone-hint" class="hint">{{ t("phone.hint", { number: page.numbers?.[page.index ?? 0] ?? "" }) }}</p>
    <input id="phone-code" v-model="code" inputmode="numeric" autocomplete="one-time-code"
      :readonly="busy" :aria-invalid="wrong ? true : undefined"
      :aria-describedby="wrong ? 'phone-wrong phone-hint' : 'phone-hint'" />
    <p v-if="wrong" id="phone-wrong" class="error" role="alert">{{ wrong }}</p>
    <button type="submit" class="main" :aria-disabled="busy">{{ t("continue") }}</button>
  </form>
  <button :aria-disabled="busy || waiting"
    @click="$emit('send', { index: page.index ?? 0, way: page.calls && page.way === 'call' ? 'call' : 'text' })">{{ t("phone.again") }}</button>
  <button v-if="page.calls" :aria-disabled="busy || waiting"
    @click="$emit('send', { index: page.index ?? 0, way: page.way === 'call' ? 'text' : 'call' })">
    {{ t(page.way === "call" ? "phone.textInstead" : "phone.instead") }}
  </button>
  <button v-if="(page.numbers?.length ?? 0) > 1" :aria-disabled="busy" @click="$emit('choose')">{{ t("phone.other") }}</button>
</template>
