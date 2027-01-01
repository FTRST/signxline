<script setup lang="ts">
import { computed, ref, shallowRef, watch, useTemplateRef, nextTick, onMounted } from "vue";
import * as api from "../api";
import { server as s } from "../strings";
import Modal from "../parts/Modal.vue";
import Send from "./Send.vue";
import Sent from "./Sent.vue";
import { problem } from "./messages";
import { useEntries, type Entries } from "./entries";
import type { ConnectionState, ServerError } from "./types";

const props = defineProps<{
  view: api.DocumentView | null;
  held: boolean;
  prepare: () => Promise<boolean>;
  missing: () => boolean;
}>();
const emit = defineEmits<{
  invalid: [place: Extract<ServerError, { kind: "unusable" }>["place"]];
}>();
const state = shallowRef<ConnectionState>();
const second = ref(false);
const entries = shallowRef<Entries>();
const screen = ref<"title" | "sent" | "start">();
const heading = useTemplateRef<HTMLElement>("heading");
const address = ref("");
const key = ref("");
const forget = ref(false);
const message = ref("");
const busy = ref(false);
const waiting = ref(false);
const locked = ref(false);
let request = 0;
const current = computed(() => state.value?.current);
watch(
  [() => props.view?.id, second],
  () => {
    entries.value = props.view && !second.value ? useEntries(props.view) : undefined;
  },
  { immediate: true },
);
defineExpose({
  settled: () => entries.value?.settled() ?? Promise.resolve(true),
  hasWork: () => !!entries.value?.unsaved.value,
});

function focus() {
  void nextTick(() => heading.value?.focus());
}
async function run(action: () => Promise<ConnectionState>, login = false) {
  const mine = ++request;
  busy.value = true;
  waiting.value = login;
  message.value = "";
  try {
    const result = await action();
    if (mine !== request) return;
    state.value = result;
    address.value = result.current?.server ?? address.value;
    key.value = result.current?.key ?? key.value;
    forget.value = false;
  } catch (reason) {
    if (mine !== request) return;
    message.value = problem(reason);
    if (message.value === s.errors.secondInstance) {
      second.value = true;
      screen.value = undefined;
    } else if (state.value) {
      // A part may have been done, for example the login removed and the list not.
      const now = await api.connection().catch(() => undefined);
      if (now && mine === request) state.value = now;
    }
  } finally {
    if (mine === request) {
      busy.value = waiting.value = false;
      focus();
    }
  }
}
onMounted(() => run(api.connection));
function cancel() {
  void run(async () => {
    await api.cancelConnect();
    return api.connection();
  });
}
async function copy() {
  try {
    await navigator.clipboard.writeText(state.value!.redirectAddresses.join("\n"));
    message.value = s.copied;
  } catch {
    message.value = s.copyFailed;
  }
}
function open(to: typeof screen.value) {
  if (!screen.value && (props.held || busy.value)) return;
  // A failed initial read must never be replaced by empty entries.
  if (to === "start" && props.view && entries.value?.error.value && !entries.value.loaded.value) {
    entries.value = useEntries(props.view);
  }
  screen.value = to;
  message.value = "";
  if (to === "title" && !state.value) void run(api.connection);
  focus();
}
function close() {
  if (locked.value || busy.value) return;
  screen.value = undefined;
  void run(api.connection);
}
</script>
<template>
  <p v-if="second">{{ s.errors.secondInstance }}</p>
  <div v-else class="buttons">
    <button :aria-disabled="held || busy" @click="open('title')">{{ s.title }}</button>
    <template v-if="current && state?.loggedIn">
      <button :aria-disabled="held || busy" @click="open('sent')">{{ s.sent }}</button>
      <button v-if="view" :aria-disabled="held || busy" @click="open('start')">
        {{ s.start }}
      </button>
    </template>
    <span v-else-if="current">{{ s.errors.loggedOut }}</span>
    <span v-if="state?.loggedIn && !state.kept">{{ s.temporary }}</span>
    <span v-if="entries?.unsaved.value">{{ s.unsaved }}</span>
  </div>
  <Modal v-if="screen" class="server" :title="s[screen]" @close="close">
    <div ref="heading" tabindex="-1" role="group" :aria-label="s[screen]">
      <p v-if="current">
        {{ current.server }} {{ s.dot }} {{ current.accountName }} {{ s.dot }} {{ current.name }}
        {{ current.email }}
      </p>
      <p v-if="state?.removalFailed.length">
        {{ s.remove }} {{ s.dot }} {{ state.removalFailed.join(s.dot) }}
      </p>
      <p role="status">{{ message }}</p>
      <p v-if="entries?.error.value && screen !== 'start'" role="status">
        {{ entries.error.value }}
      </p>
      <template v-if="screen === 'title'">
        <template v-if="waiting || state?.waiting || state?.choices.length">
          <p role="status">{{ state?.choices.length ? s.choose : s.waiting }}</p>
          <button
            v-for="account in state?.choices"
            :key="account.id"
            :disabled="busy"
            @click="run(() => api.chooseAccount(account.id))"
          >
            {{ account.name }}
          </button>
          <button @click="cancel">{{ s.cancel }}</button>
        </template>
        <fieldset v-else-if="state" :disabled="busy">
          <template v-if="state.loggedIn">
            <p v-if="!state.kept">{{ s.temporary }}</p>
            <button v-if="view" @click="open('start')">{{ s.start }}</button>
            <button @click="open('sent')">{{ s.sent }}</button>
          </template>
          <form v-else @submit.prevent="run(() => api.connectServer(address, key), true)">
            <p v-if="current">{{ s.errors.loggedOut }}</p>
            <label
              >{{ s.address }}<input v-model.trim="address" required autocomplete="off"
            /></label>
            <label>{{ s.key }}<input v-model.trim="key" required autocomplete="off" /></label>
            <button class="primary">{{ current ? s.login : s.connect }}</button>
          </form>
          <template v-if="current">
            <p>{{ s.browser }}</p>
            <label><input type="checkbox" v-model="forget" />{{ s.forget }}</label>
            <button @click="run(() => api.disconnect(forget))">{{ s.disconnect }}</button>
          </template>
          <h3>{{ s.redirect }}</h3>
          <div v-for="uri in state.redirectAddresses" :key="uri">{{ uri }}</div>
          <button @click="copy">{{ s.copy }}</button>
        </fieldset>
      </template>
      <Sent v-else-if="screen === 'sent'" @lock="locked = $event" @settled="entries?.refresh()" />
      <Send
        v-else-if="view && entries && current"
        :view="view"
        :entries="entries"
        :current="current"
        :prepare="prepare"
        :missing="missing"
        @lock="locked = $event"
        @invalid="
          screen = undefined;
          emit('invalid', $event);
        "
        @discard="
          entries = useEntries(view!);
          screen = undefined;
        "
        @list="open('sent')"
      />
      <button :disabled="locked || busy" @click="close">{{ s.close }}</button>
    </div>
  </Modal>
</template>
<style>
.modal.server {
  width: min(56rem, calc(100% - 2rem));
  overflow-wrap: anywhere;
}
.server fieldset {
  min-width: 0;
  border: 1px solid var(--border);
  margin: 0.75rem 0;
}
.server button {
  margin: 0.25rem;
}
.server textarea {
  display: block;
  width: 100%;
  font: inherit;
  color: inherit;
  background: var(--background);
  border: 1px solid var(--border);
}
.server textarea:focus,
.server [tabindex="-1"]:focus {
  outline: 3px solid var(--accent);
}
.server input[type="checkbox"] {
  width: 24px;
  height: 24px;
  vertical-align: middle;
}
</style>
