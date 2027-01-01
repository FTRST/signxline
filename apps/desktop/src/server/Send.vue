<script setup lang="ts">
import { computed, ref, nextTick, useTemplateRef } from "vue";
import * as api from "../api";
import { server as s } from "../strings";
import { problem, outcome } from "./messages";
import type { Connection, SendEntries, ServerError } from "./types";
import type { Entries } from "./entries";
import Signers from "./Signers.vue";

const props = defineProps<{
  view: api.DocumentView;
  current: Connection;
  entries: Entries;
  prepare: () => Promise<boolean>;
  missing: () => boolean;
}>();
const emit = defineEmits<{
  lock: [boolean];
  invalid: [Extract<ServerError, { kind: "unusable" }>["place"]];
  discard: [];
  list: [];
}>();
const data = computed(() => props.entries.data.value);
const note = ref("");
const busy = ref(false);
const sending = ref(false);
const summary = ref(false);
// What was sent isn't offered again. Opened anew, the app asks before it sends it twice.
const done = ref(false);
const question = ref<"alreadySent" | "unsettled" | "required" | "discard">();
const title = useTemplateRef<HTMLElement>("title");
function focus() {
  void nextTick(() => title.value?.focus());
}
function change(edit: Partial<SendEntries>) {
  if (!busy.value) props.entries.change({ ...data.value, ...edit });
}
const questions = {
  required: s.required,
  discard: s.discardAsk,
  alreadySent: s.errors.alreadySent,
  unsettled: s.errors.unsettled,
};
const answers = {
  required: s.anyway,
  discard: s.discard,
  alreadySent: s.again,
  unsettled: s.anyway,
};
function review() {
  if (
    data.value.signers.some(
      (person) => !person.name.trim() || !person.fields.some((field) => field.kind === "signature"),
    )
  ) {
    note.value = s.needed;
    focus();
    return;
  }
  note.value = "";
  summary.value = true;
  focus();
}
function lock(value: boolean) {
  busy.value = value;
  emit("lock", value);
}
async function send() {
  if (busy.value) return;
  const answer = question.value;
  question.value = undefined;
  note.value = "";
  lock(true);
  const entries = props.entries;
  try {
    if (answer === "discard") {
      await entries.discard();
      emit("discard");
      return;
    }
    if (!answer && props.missing()) {
      question.value = "required";
      return;
    }
    if (answer === "alreadySent") entries.change(data.value);
    if (!(await entries.ready()) || !(await props.prepare())) {
      note.value = s.prepareFailed;
      return;
    }
    sending.value = true;
    const result = await api.sendDocument(
      props.view.id,
      entries.revision(),
      answer === "unsettled",
    );
    if (result.state === "sent") {
      entries.unsaved.value = false;
      done.value = true;
    }
    note.value = outcome(result);
  } catch (reason) {
    if (!sending.value) {
      note.value = problem(reason);
      return;
    }
    const error = api.knownError<ServerError>(reason, "send_document");
    if (error?.kind === "alreadySent" || error?.kind === "unsettled") question.value = error.kind;
    else if (error?.kind === "unusable") emit("invalid", error.place);
    else note.value = error ? problem(error) : s.state.unknown;
  } finally {
    sending.value = false;
    lock(false);
    focus();
  }
}
async function cancel() {
  try {
    await api.cancelSend();
  } catch (reason) {
    if (sending.value) note.value = problem(reason);
  }
}
</script>
<template>
  <h3 ref="title" tabindex="-1">{{ summary && !done ? s.summary : s.start }}</h3>
  <div role="status">
    {{ entries.error.value }} {{ note }} <span v-if="sending">{{ s.sending }}</span>
  </div>
  <button v-if="sending" @click="cancel">{{ s.cancel }}</button>
  <template v-if="question">
    <p role="alert">{{ questions[question] }}</p>
    <button
      @click="
        question = undefined;
        focus();
      "
    >
      {{ s.cancel }}
    </button>
    <button @click="send">{{ answers[question] }}</button>
  </template>
  <template v-else-if="entries.loaded.value">
    <form v-if="!summary" autocomplete="off" @submit.prevent="review">
      <fieldset :disabled="busy">
        <label
          ><input
            type="radio"
            name="order"
            :checked="!data.inOrder"
            @change="change({ inOrder: false })"
          />{{ s.together }}</label
        >
        <label
          ><input
            type="radio"
            name="order"
            :checked="data.inOrder"
            @change="change({ inOrder: true })"
          />{{ s.order }}</label
        >
        <Signers
          :view="view"
          :signers="data.signers"
          :locked="busy"
          @change="change({ signers: $event })"
        />
        <label
          >{{ s.subject
          }}<input
            required
            maxlength="100"
            :value="data.subject"
            @input="change({ subject: ($event.target as HTMLInputElement).value })"
        /></label>
        <label
          >{{ s.message
          }}<textarea
            maxlength="10000"
            :value="data.message"
            @input="change({ message: ($event.target as HTMLTextAreaElement).value })"
          ></textarea>
        </label>
        <button class="primary">{{ s.summary }}</button>
        <button
          v-if="entries.unsaved.value"
          type="button"
          @click="
            question = 'discard';
            focus();
          "
        >
          {{ s.discard }}
        </button>
      </fieldset>
    </form>
    <template v-else>
      <p v-if="!done">{{ s.copyNote }}</p>
      <p>
        {{ current.server }} {{ s.dot }} {{ current.accountName }} {{ s.dot }}
        {{ data.inOrder ? s.order : s.together }}
      </p>
      <ol>
        <li v-for="(person, i) in data.signers" :key="i">
          {{ person.name }} {{ person.email }} {{ s.dot }} {{ s.fields }} {{ person.fields.length }}
        </li>
      </ol>
      <p>{{ data.subject }}</p>
      <p>{{ data.message }}</p>
      <button
        v-if="!done"
        :disabled="busy"
        @click="
          summary = false;
          note = '';
          focus();
        "
      >
        {{ s.previous }}
      </button>
      <button v-if="!done" :disabled="busy" class="primary" @click="send">{{ s.send }}</button>
      <button v-if="note" :disabled="busy" @click="emit('list')">{{ s.sent }}</button>
    </template>
  </template>
</template>
<style>
.modal.server input[type="radio"] {
  display: inline-block;
  width: 24px;
  height: 24px;
  min-height: 24px;
  vertical-align: middle;
}
</style>
