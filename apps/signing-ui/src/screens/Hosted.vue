<!-- A guest signs in person: the host hands the device over, the guest says who they are. -->
<script setup lang="ts">
import { computed, ref } from "vue";

import { confirmGuest } from "../api.ts";
import { useSession } from "../session.ts";
import { problemText, t } from "../strings.ts";

const { state, busy, run, handDevice, leave } = useSession();
const error = ref("");
/** The screen is made anew at each step. */
const isHost = state.value.step === "host_presence";
const who = computed(() => ({
  host: state.value.inPerson?.hostName ?? "",
  guest: state.value.inPerson?.guestName ?? "",
  sender: state.value.sender?.name ?? "",
}));

async function go(call: () => Promise<void>) {
  error.value = "";
  await call().catch((e) => (error.value = problemText(e)));
}
</script>

<template>
  <template v-if="isHost">
    <h1 tabindex="-1">{{ t("host.title", who) }}</h1>
    <p dir="auto">{{ t("host.text", who) }}</p>
    <p dir="auto">{{ t("host.next", who) }}</p>
  </template>
  <template v-else>
    <h1 tabindex="-1">{{ t("guest.title", who) }}</h1>
    <p dir="auto">{{ t("guest.text", who) }}</p>
    <p>{{ t("guest.not") }}</p>
  </template>
  <p v-if="error" class="error" role="alert">{{ error }}</p>
  <button type="button" class="main" :aria-disabled="busy" @click="go(isHost ? handDevice : () => run(confirmGuest))">
    {{ isHost ? t("host.done", who) : t("guest.yes", who) }}
  </button>
  <button type="button" class="quiet" :aria-disabled="busy" @click="go(leave)">
    {{ isHost ? t("host.not_now") : t("guest.no") }}
  </button>
</template>
