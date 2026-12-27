<script setup lang="ts">
import type { Session } from "./api";

defineProps<{ identity: Session }>();
defineEmits<{ logout: [] }>();
const en = { logout: "Sign out" };
</script>

<template>
  <header>
    <slot v-if="identity.account" />
    <button type="button" @click="$emit('logout')">{{ en.logout }}</button>
  </header>
</template>

<style scoped>
button { min-height: 44px; justify-self: start; font: inherit; }
</style>
