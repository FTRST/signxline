<!-- The screen of the step, and what stays around it. -->
<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, watch, type Component } from "vue";

import { getState, phone, type Step } from "./api.ts";
import Phone from "./screens/Phone.vue";
import { provideWait } from "./deadline.ts";
import Deadline from "./parts/Deadline.vue";
import Announcer from "./parts/Announcer.vue";
import DeclineDialog from "./parts/DeclineDialog.vue";
import HelpDialog from "./parts/HelpDialog.vue";
import IdleWarning from "./parts/IdleWarning.vue";
import Shell from "./parts/Shell.vue";
import AccessCode from "./screens/AccessCode.vue";
import Disclosure from "./screens/Disclosure.vue";
import Documents from "./screens/Documents.vue";
import Ended from "./screens/Ended.vue";
import Held from "./screens/Held.vue";
import Hosted from "./screens/Hosted.vue";
import Overview from "./screens/Overview.vue";
import Problem from "./screens/Problem.vue";
import { useSession } from "./session.ts";
import { problemText, t } from "./strings.ts";

const { state, show, run, busy, live, start, leave, draft } = useSession();
provideWait(state, busy, getState, show);

const screens: Partial<Record<Step, Component>> = {
  held: Held,
  access_code: AccessCode,
  locked: AccessCode,
  disclosure: Disclosure,
  overview: Overview,
  host_presence: Hosted,
  guest_identity: Hosted,
  problem: Problem,
};

const documents = ref<InstanceType<typeof Documents>>();
function beforeUnload(event: BeforeUnloadEvent) {
  if (draft.size) {
    event.preventDefault();
    event.returnValue = true;
  }
}
window.addEventListener("beforeunload", beforeUnload);
onBeforeUnmount(() => window.removeEventListener("beforeunload", beforeUnload));

const dialog = ref<"help" | "decline">();
/** Kept here, so that a dialog closed by mistake loses nothing. */
const reason = ref("");
const error = ref("");
const announcement = ref("");

const canLeave = computed(() => ["disclosure", "overview", "fields"].includes(state.value.step));

watch(
  // Not at each answer: Stay keeps the step, an open dialog and the focus.
  () => `${state.value.step} ${state.value.problem}`,
  async () => {
    dialog.value = undefined;
    error.value = "";
    await nextTick();
    const heading = document.querySelector<HTMLElement>("main h1");
    heading?.focus();
    announcement.value = heading?.textContent ?? "";
    document.title = t("app.title", { screen: announcement.value });
  },
);

async function finishLater() {
  error.value = "";
  await (documents.value ? documents.value.finishLater() : leave()).catch((e) => (error.value = problemText(e)));
}

start();
</script>

<template>
  <Shell :busy="busy" :brand="state.brand">
    <template v-if="['opening', 'checking'].includes(state.step)">
      <h1 tabindex="-1">{{ t("opening.title") }}</h1>
      <p>{{ t("wait") }}</p>
    </template>
    <Documents v-else-if="state.step === 'fields' || state.step === 'read_only'" ref="documents" :key="state.step" />
    <Phone v-else-if="state.step === 'phone' || state.step === 'phone_code'"
      :page="state" :busy="busy" :request="body => run(() => phone(body))" />
    <component :is="screens[state.step] ?? Ended" v-else :key="state.step" />
    <Deadline :seconds="state.lockSeconds ?? state.retrySeconds" :locked="state.step === 'locked'" :retry="state.retryAt" :lock="state.lockedUntil" />
    <div v-if="canLeave" class="others" role="group" :aria-label="t('actions')">
      <button type="button" class="quiet" :aria-disabled="busy" @click="finishLater">{{ t("later") }}</button>
      <button type="button" class="quiet" @click="dialog = 'decline'">{{ t("decline") }}</button>
      <button type="button" class="quiet" @click="dialog = 'help'">{{ t("help") }}</button>
      <p v-if="error" class="error" role="alert">{{ error }}</p>
    </div>
  </Shell>
  <DeclineDialog v-if="dialog === 'decline'" v-model="reason" @close="dialog = undefined" />
  <HelpDialog v-if="dialog === 'help'" @close="dialog = undefined" />
  <IdleWarning v-if="live" />
  <Announcer :text="announcement" />
</template>

<style scoped>
.others {
  display: flex;
  flex-wrap: wrap;
  gap: 0 1.5rem;
  margin-top: 1.5rem;
  padding-top: 0.5rem;
  border-top: 1px solid var(--border);
}

.others .error {
  flex-basis: 100%;
}
</style>
