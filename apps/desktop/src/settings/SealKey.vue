<!-- The personal seal key: what its certificate says, and the ways to make, import, export
     and delete it. -->
<script lang="ts">
import type { SealKeyInfo } from "../api";

export type KeyState =
  | { state: "none" }
  | { state: "known"; info: SealKeyInfo }
  // There is one, but the app can't read its certificate.
  | { state: "unusable" };
</script>

<script setup lang="ts">
import { computed, nextTick, onBeforeUpdate, onUpdated, ref, useId, useTemplateRef } from "vue";
import {
  deleteSealKey,
  exportSealKey,
  importSealKey,
  knownError,
  makeSealKey,
  type KeyError,
  type KeyOutcome,
} from "../api";
import Confirm from "../parts/Confirm.vue";
import Modal, { openDialogs } from "../parts/Modal.vue";
import { strings } from "../strings";

type Command = "make" | "import" | "export" | "delete";
type Form = "make" | "import";

const MIN_PASSPHRASE = 10;
const COMMANDS = {
  make: "make_seal_key",
  import: "import_seal_key",
  export: "export_seal_key",
  delete: "delete_seal_key",
};

const props = defineProps<{
  // Undefined until the app has said it.
  sealKey: KeyState | undefined;
  // Nothing may begin now. What has begun here goes on.
  held: boolean;
}>();
// The app has answered a command, so there can be another key now, or none.
const emit = defineEmits<{ changed: [] }>();

// At most one of these two is open.
const question = ref<"make" | "import" | "delete">();
const form = ref<Form>();
// A call is out.
const busy = ref(false);
const message = ref("");
// In the form, because nothing outside a dialog is read out.
const problem = ref("");

const hasKey = computed(() => props.sealKey !== undefined && props.sealKey.state !== "none");
// Before the app has said whether there is a key, nobody could be asked about it.
const isHeld = computed(
  () =>
    props.held ||
    busy.value ||
    props.sealKey === undefined ||
    question.value !== undefined ||
    form.value !== undefined,
);

const working = computed(() => (busy.value ? strings.sealKey.working : ""));
const questionTexts = computed(() =>
  question.value === "delete" ? strings.sealKey.askDelete : strings.sealKey.replace,
);
const formTexts = computed(() => {
  const { makeTitle, makeButton, importTitle, importButton } = strings.sealKey;
  return form.value === "make"
    ? { title: makeTitle, button: makeButton }
    : { title: importTitle, button: importButton };
});

const expiry = computed(() => {
  if (props.sealKey?.state !== "known") return "";
  const { notAfter } = props.sealKey.info;
  const date = new Date(notAfter);
  if (Number.isNaN(date.getTime())) return notAfter;
  return date.toLocaleDateString(undefined, { dateStyle: "long" });
});

// Empty in between, or the same text again wouldn't be announced.
async function say(target: typeof message, text: string) {
  target.value = "";
  await nextTick();
  target.value = text;
}

function begin(what: "make" | "import" | "delete") {
  if (isHeld.value) return;
  message.value = "";
  // Only what replaces or deletes a key is asked.
  if (hasKey.value) question.value = what;
  else if (what !== "delete") openForm(what);
}

function openForm(what: Form) {
  problem.value = "";
  form.value = what;
}

// The form or the wait takes the place of the question in the same step.
function agree() {
  const what = question.value;
  question.value = undefined;
  if (what === "delete") void call("delete", deleteSealKey);
  else if (what) openForm(what);
}

// ------------------------------------------------------------------------- the calls

// Undefined if it failed. Then the text says why.
async function call(
  command: Command,
  work: () => Promise<KeyOutcome>,
): Promise<KeyOutcome | undefined> {
  const target = command === "make" || command === "import" ? problem : message;
  busy.value = true;
  target.value = "";
  let outcome: KeyOutcome | undefined;
  let text = "";
  try {
    outcome = await work();
    // The same text as for the error of this name.
    if (outcome === "noKey") text = strings.sealKey.errors[command].noKey;
    else if (outcome === "done" && command === "delete") text = strings.sealKey.deleted;
    else if (outcome === "done" && command === "export") text = strings.sealKey.exported;
  } catch (error) {
    const kind = knownError<KeyError>(error, COMMANDS[command])?.kind;
    lastKind = kind;
    text = kind ? strings.sealKey.errors[command][kind] : strings.sealKey.failed;
  } finally {
    busy.value = false;
  }
  emit("changed");
  await say(target, text);
  return outcome;
}

function exportKey() {
  if (!isHeld.value) void call("export", exportSealKey);
}

// -------------------------------------------------------------------------- the forms

// What is typed is only in the inputs, never in a variable that stays.
const nameInput = useTemplateRef<HTMLInputElement>("nameInput");
const emailInput = useTemplateRef<HTMLInputElement>("emailInput");
const fileInput = useTemplateRef<HTMLInputElement>("fileInput");
const newInput = useTemplateRef<HTMLInputElement>("newInput");
const againInput = useTemplateRef<HTMLInputElement>("againInput");
let lastKind: KeyError["kind"] | undefined;

function clearPassphrases() {
  for (const input of [fileInput.value, newInput.value, againInput.value]) {
    if (input) input.value = "";
  }
}

async function submit() {
  const what = form.value;
  if (!what || busy.value) return;
  const passphrase = newInput.value?.value ?? "";
  const isShort = [...passphrase].length < MIN_PASSPHRASE;
  if (isShort || passphrase !== againInput.value?.value) {
    newInput.value?.focus();
    // What is typed now takes its place.
    newInput.value?.select();
    const { errors, different } = strings.sealKey;
    await say(problem, isShort ? errors[what].tooShort : different);
    return;
  }
  const work = what === "make" ? toMake(passphrase) : toImport(passphrase);
  // The call has its own copy already.
  clearPassphrases();
  lastKind = undefined;
  const outcome = await call(what, work);
  if (outcome === "done") {
    form.value = undefined;
    await say(message, what === "make" ? strings.sealKey.made : strings.sealKey.imported);
  } else {
    inputToCorrect(what)?.focus();
  }
}

function toMake(passphrase: string) {
  const name = nameInput.value?.value.trim() ?? "";
  const email = emailInput.value?.value.trim() || null;
  return async (): Promise<KeyOutcome> => {
    await makeSealKey(name, email, passphrase);
    return "done";
  };
}

function toImport(passphrase: string) {
  const filePassword = fileInput.value?.value ?? "";
  return () => importSealKey(filePassword, passphrase);
}

// The passphrases have to be typed again in any case.
function inputToCorrect(what: Form) {
  if (what === "import") return fileInput.value;
  if (lastKind === "badName") return nameInput.value;
  if (lastKind === "badEmail") return emailInput.value;
  return newInput.value;
}

function closeForm() {
  if (busy.value) return;
  clearPassphrases();
  form.value = undefined;
}

// -------------------------------------------------------------------------- the focus

// The buttons for a key go away with it, and the focus would be lost.
const id = useId();
const root = useTemplateRef<HTMLElement>("root");
const heading = useTemplateRef<HTMLElement>("heading");
let hadFocus = false;
onBeforeUpdate(() => {
  hadFocus = root.value?.contains(document.activeElement) ?? false;
});
onUpdated(() => {
  const isLost = document.activeElement === null || document.activeElement === document.body;
  if (hadFocus && isLost && openDialogs.value === 0) heading.value?.focus();
});
</script>

<template>
  <section ref="root" class="seal-key" aria-labelledby="seal-key-heading">
    <h2 id="seal-key-heading" ref="heading" tabindex="-1">{{ strings.sealKey.heading }}</h2>
    <template v-if="sealKey?.state === 'known'">
      <p>{{ strings.sealKey.subject(sealKey.info.subject) }}</p>
      <p v-if="sealKey.info.selfSigned">{{ strings.sealKey.selfSigned }}</p>
      <p v-else>{{ strings.sealKey.issuer(sealKey.info.issuer) }}</p>
      <p>{{ strings.sealKey.notAfter(expiry) }}</p>
    </template>
    <p v-else-if="sealKey?.state === 'unusable'">{{ strings.sealKey.unusable }}</p>
    <p v-else>{{ strings.sealKey.none }}</p>
    <div class="buttons">
      <!-- Not `disabled`, so that they keep the focus. -->
      <button type="button" :aria-disabled="isHeld" @click="begin('make')">
        {{ strings.sealKey.make }}
      </button>
      <button type="button" :aria-disabled="isHeld" @click="begin('import')">
        {{ strings.sealKey.import }}
      </button>
      <template v-if="hasKey">
        <button type="button" :aria-disabled="isHeld" @click="exportKey">
          {{ strings.sealKey.export }}
        </button>
        <button type="button" :aria-disabled="isHeld" @click="begin('delete')">
          {{ strings.sealKey.delete }}
        </button>
      </template>
    </div>
    <!-- Always there, because a screen reader only announces a change in it. -->
    <p class="message" role="status">
      {{ form ? message : working || message }}
    </p>

    <Confirm
      v-if="question"
      :key="question"
      v-bind="questionTexts"
      @yes="agree"
      @no="question = undefined"
    />
    <Modal
      v-if="form"
      :title="formTexts.title"
      @close="closeForm"
    >
      <form novalidate @submit.prevent="submit">
        <!-- The inputs are not `disabled` during a call, so that they keep the focus. -->
        <template v-if="form === 'make'">
          <p :id="`${id}-warning`">{{ strings.sealKey.makeWarning }}</p>
          <label>
            {{ strings.sealKey.name }}
            <input
              ref="nameInput"
              type="text"
              :aria-describedby="`${id}-warning`"
              autocomplete="off"
              spellcheck="false"
              :readonly="busy"
            />
          </label>
          <label>
            {{ strings.sealKey.email }}
            <input
              ref="emailInput"
              type="text"
              inputmode="email"
              autocomplete="off"
              autocapitalize="off"
              spellcheck="false"
              :readonly="busy"
            />
          </label>
        </template>
        <template v-else>
          <p>{{ strings.sealKey.importNote }}</p>
          <label>
            {{ strings.sealKey.filePassword }}
            <input ref="fileInput" type="password" autocomplete="off" :readonly="busy" />
          </label>
        </template>
        <p>{{ strings.sealKey.passphraseNote }}</p>
        <!-- Here, because the end of the form can be out of view. Always there, because a
             screen reader only announces a change in them. -->
        <p role="alert">{{ problem }}</p>
        <p role="status">{{ working }}</p>
        <label>
          {{ strings.sealKey.passphrase }}
          <input ref="newInput" type="password" autocomplete="off" :readonly="busy" />
        </label>
        <label>
          {{ strings.sealKey.again }}
          <input ref="againInput" type="password" autocomplete="off" :readonly="busy" />
        </label>
        <div class="buttons">
          <button type="submit" class="primary" :aria-disabled="busy">
            {{ formTexts.button }}
          </button>
          <button type="button" :aria-disabled="busy" @click="closeForm">
            {{ strings.dialog.cancel }}
          </button>
        </div>
      </form>
    </Modal>
  </section>
</template>
