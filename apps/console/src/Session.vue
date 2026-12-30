<script setup lang="ts">
import { allowed } from "./rights";
import type { Session } from "./api";

import { mayLeave, visible } from "./switch";

const props = defineProps<{ identity: Session; dirty?: boolean }>();
const emit = defineEmits<{ logout: []; switch: [id: string] }>();
const en = { logout: "Sign out", account: "Switch account", abandon: "Discard unsaved changes and switch accounts?", leave: "Discard unsaved changes and sign out?" };

function choose(event: Event) {
  const select = event.target as HTMLSelectElement;
  const dirty = !!props.dirty;
  if (mayLeave(dirty, dirty && window.confirm(en.abandon))) emit("switch", select.value);
  else select.value = props.identity.account!;
}

function leave() {
  const dirty = !!props.dirty;
  if (mayLeave(dirty, dirty && window.confirm(en.leave))) emit("logout");
}
</script>

<template>
  <header>
    <slot v-if="identity.account" />
    <label v-if="allowed(identity.rights, 'switch')">
      {{ en.account }}
      <select :value="identity.account ?? ''" @change="choose">
        <option v-if="!identity.account" disabled value="">{{ en.account }}</option>
        <option v-for="a in identity.accounts" :key="a.id" :value="a.id" dir="auto">
          {{ visible(a.name) }} ({{ a.id }})
        </option>
      </select>
    </label>
    <button v-if="allowed(identity.rights, 'logout')" type="button" @click="leave">{{ en.logout }}</button>
  </header>
</template>

<style scoped>
label { min-width: 0; }
select, button { max-width: 100%; min-height: 44px; justify-self: start; font: inherit; }
</style>
