<script setup lang="ts">
import { computed, nextTick, onMounted, ref, shallowRef, useTemplateRef } from "vue";
import {
  appInfo,
  closeDocument,
  getDocument,
  getSettings,
  knownError,
  logError,
  openDocument,
  openDropped,
  setAutoCheck,
  watch,
  type AppInfo,
  type CloseOutcome,
  type DocumentError,
  type DocumentView as View,
  type Notice,
  type OpenOutcome,
} from "./api";
import DocumentView from "./document/DocumentView.vue";
import { updateEnded } from "./document/update";
import Licences from "./Licences.vue";
import { strings } from "./strings";
import UpdateNotice from "./UpdateNotice.vue";

const version = ref("");
const updates = ref<AppInfo["updates"]>();
const error = ref("");
const loaded = ref(false);
// What the switch shows, and what the app has saved.
const autoCheck = ref(false);
let saved = false;
let saving = false;

onMounted(async () => {
  try {
    const [info, settings] = await Promise.all([appInfo(), getSettings()]);
    version.value = info.version;
    updates.value = info.updates;
    autoCheck.value = saved = settings.autoCheck;
    loaded.value = true;
  } catch (reason) {
    // These two can't fail in a working app, so the log must have it.
    void logError(reason);
    error.value = strings.loadFailed;
  }
});

// Saves until the switch and the app agree. One call at a time, so that two
// quick changes can't arrive in the wrong order.
async function saveAutoCheck() {
  if (saving) return;
  saving = true;
  error.value = "";
  try {
    while (autoCheck.value !== saved) {
      const wanted = autoCheck.value;
      await setAutoCheck(wanted);
      saved = wanted;
    }
  } catch {
    autoCheck.value = saved;
    error.value = strings.saveFailed;
  } finally {
    saving = false;
  }
}

// ---------------------------------------------------------------------- the document

const view = shallowRef<View | null>(null);
const part = useTemplateRef<InstanceType<typeof DocumentView>>("part");
const openButton = useTemplateRef<HTMLElement>("openButton");

// What happened last, and what holds until it is over.
const message = ref("");
const trouble = ref<"updating" | "refused">();
const loadedAgain = ref(false);
// Why the last copy failed, if something else is said at once: a file waited for its end.
const failure = ref("");
// Something that the user wants to open waits for the end of an update.
const isUpdating = ref(false);

const lines = computed(() => {
  const all: { key: string; text: string }[] = [];
  const add = (key: string, text: string) => {
    if (text && all.every((line) => line.text !== text)) all.push({ key, text });
  };
  // First, so that a text that is said again is a new element, which is announced.
  add("message", message.value);
  add("failure", failure.value);
  if (trouble.value === "updating" || isUpdating.value) add("updating", strings.updating);
  if (trouble.value === "refused") add("refused", strings.refused);
  if (loadedAgain.value) add("again", strings.loadedAgain);
  return all;
});

// Empty in between, or the same text again wouldn't be announced.
let said = 0;
let lastText = "";
async function say(text: string) {
  lastText = text;
  said += 1;
  const mine = said;
  message.value = "";
  await nextTick();
  if (mine === said) message.value = text;
}

function noteTrouble(kind: "updating" | "refused" | undefined) {
  trouble.value = kind;
  if (kind) return;
  if (message.value === strings.refused) void say("");
  if (failure.value === strings.refused) failure.value = "";
}

// False until the app has said which document is open.
const ready = ref(false);
// A file is being opened, or the document closed. The document is locked then, because a
// change would come too late: the app could have dropped it already.
const busy = ref(false);
let isCopying = false;
// The user wants to end the app.
let closeAsked = false;
// The token of the last file from outside, and of the one that is being opened.
let waiting: string | undefined;
let opening: string | undefined;

onMounted(async () => {
  // This can't fail in a working app either.
  watch(onNotice).catch(logError);
  // A page that was loaded again has lost the document, but the app hasn't.
  const isAnswered = await show();
  if (!isAnswered) void say(strings.documentFailed);
  ready.value = true;
  takeUp();
});

function onNotice(notice: Notice) {
  // Else it is about what the page is doing just now.
  if (!busy.value && !isCopying) failure.value = "";
  if (notice.kind === "closeAsked") closeAsked = true;
  // Only the last file would stay open, so only that one waits.
  else if (notice.token !== opening) waiting = notice.token;
  takeUp();
}

// Does what came from outside while something else was going on.
function takeUp() {
  if (closeAsked) void alone(close);
  else if (waiting !== undefined) void alone(openArrived);
}

// One at a time, and never while a copy is saved.
async function alone(work: () => Promise<void>) {
  if (!ready.value || busy.value || isCopying) return;
  busy.value = true;
  try {
    // From here on nothing can be changed. What was changed before goes first, or the app
    // wouldn't know that there is unsaved work.
    await nextTick();
    if (await mayLeave()) await work();
  } finally {
    busy.value = false;
  }
  takeUp();
}

// Waits for the last values. False if the app may not know that there is unsaved work: it
// would close the document, or put another in its place.
async function mayLeave(): Promise<boolean> {
  await part.value?.settled();
  if (!part.value?.isUnheard()) return true;
  closeAsked = false;
  waiting = undefined;
  await say(strings.unsaved);
  return false;
}

function setSaving(isSaving: boolean, hasFailed = false) {
  isCopying = isSaving;
  failure.value = "";
  if (isSaving) return;
  // Else the app would end at once, and nobody could read that there is no copy.
  if (hasFailed) closeAsked = false;
  if (hasFailed && waiting !== undefined) failure.value = lastText;
  takeUp();
}

function press(action: "open" | "close") {
  failure.value = "";
  void alone(action === "open" ? open : close);
}

// Shows the document that the app has. False if the app doesn't answer.
async function show(isNew = false): Promise<boolean> {
  let found: View | null = null;
  let isAnswered = true;
  try {
    found = await getDocument();
  } catch (reason) {
    knownError<DocumentError>(reason, "document");
    isAnswered = false;
  }
  trouble.value = undefined;
  loadedAgain.value = !isNew && found !== null && found.unsaved;
  view.value = found;
  await nextTick();
  if (found) part.value?.focusHeading();
  // The document before is gone, and the focus with it.
  else if (isNew) openButton.value?.focus();
  return isAnswered;
}

async function open() {
  let outcome: OpenOutcome;
  try {
    outcome = await openDocument();
  } catch (reason) {
    const kind = knownError<DocumentError>(reason, "open_document")?.kind;
    if (kind === "updating") void sayUpdating();
    else await sayWhyNot(kind);
    return;
  }
  await noteOpened(outcome);
}

// Until the update has ended.
async function sayUpdating() {
  isUpdating.value = true;
  void say("");
  await updateEnded();
  isUpdating.value = false;
}

async function openArrived() {
  try {
    for (;;) {
      if (waiting !== undefined) {
        opening = waiting;
        waiting = undefined;
      }
      if (opening === undefined) return;
      try {
        const outcome = await openDropped(opening);
        opening = undefined;
        isUpdating.value = false;
        await noteOpened(outcome);
        return;
      } catch (reason) {
        const kind = knownError<DocumentError>(reason, "open_dropped")?.kind;
        if (kind !== "updating") {
          opening = undefined;
          await sayWhyNot(kind);
          return;
        }
      }
      // The token still works, so the file is opened once the update has failed. If the
      // document has changes to send again, they go first.
      isUpdating.value = true;
      await updateEnded();
      if (!(await mayLeave())) return;
    }
  } finally {
    opening = undefined;
    isUpdating.value = false;
  }
}

async function noteOpened(outcome: OpenOutcome) {
  if (outcome === "opened") {
    await show(true);
    await say(view.value ? "" : strings.documentFailed);
  } else if (outcome === "unsaved") {
    await sayUnsaved();
  }
}

// Also the answer to `closeAsked`: the app goes on, or ends if nothing is unsaved.
async function close() {
  closeAsked = false;
  let outcome: CloseOutcome;
  try {
    outcome = await closeDocument(false);
  } catch (reason) {
    knownError<DocumentError>(reason, "close_document");
    await say(strings.closeFailed);
    return;
  }
  if (outcome === "unsaved") {
    await sayUnsaved();
  } else if (outcome === "saving") {
    await say(strings.saveErrors.saving);
  } else {
    const wasOpen = view.value !== null;
    view.value = null;
    trouble.value = undefined;
    loadedAgain.value = false;
    await say("");
    if (wasOpen) openButton.value?.focus();
  }
}

async function sayUnsaved() {
  // Else the user would be told to save something that isn't there.
  if (!view.value) await show();
  await say(view.value ? strings.unsaved : strings.documentFailed);
}

function sayWhyNot(kind: DocumentError["kind"] | undefined) {
  return say(kind ? strings.documentErrors[kind] : strings.openFailed);
}
</script>

<template>
  <main :class="{ wide: view }">
    <h1>{{ strings.productName }}</h1>
    <DocumentView
      v-if="view"
      ref="part"
      :key="view.id"
      :view="view"
      :loaded-again="loadedAgain"
      :busy="busy"
      @press="press"
      @saving="setSaving"
      @saved="loadedAgain = false"
      @message="say"
      @trouble="noteTrouble"
    />
    <p v-else>
      <!-- Not `disabled`, so that it keeps the focus. -->
      <button
        ref="openButton"
        type="button"
        class="primary"
        :aria-disabled="busy || !ready"
        @click="press('open')"
      >
        {{ strings.openPdf }}
      </button>
    </p>
    <!-- Always there, because a screen reader only announces a change in it. -->
    <div class="messages" role="status">
      <p v-for="{ key, text } in lines" :key="key">{{ text }}</p>
    </div>
    <p v-if="version">{{ strings.version(version) }}</p>
    <p>{{ strings.privacy }}</p>
    <UpdateNotice :updates="updates" />
    <!-- A build without updates has nothing to switch, and the notice says so. -->
    <p v-if="updates !== 'off'">
      <label>
        <input v-model="autoCheck" type="checkbox" :disabled="!loaded" @change="saveAutoCheck" />
        {{ strings.autoCheck }}
      </label>
    </p>
    <Licences />
    <!-- Always there, because a screen reader only announces a change in it. -->
    <p role="alert">{{ error }}</p>
  </main>
</template>
