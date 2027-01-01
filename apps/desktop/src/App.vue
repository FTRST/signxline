<script setup lang="ts">
import {
  computed,
  nextTick,
  onBeforeUnmount,
  onMounted,
  ref,
  shallowRef,
  useTemplateRef,
  watch,
} from "vue";
import {
  appInfo,
  closeDocument,
  getDocument,
  getSettings,
  knownError,
  openDocument,
  openDropped,
  reportError,
  sealKey as getSealKey,
  setAutoCheck,
  watch as watchNotices,
  type AppInfo,
  type CloseOutcome,
  type DocumentError,
  type DocumentView as View,
  type KeyError,
  type Notice,
  type OpenOutcome,
} from "./api";
import Connection from "./server/Connection.vue";
import DocumentView from "./document/DocumentView.vue";
import { updateEnded } from "./document/update";
import Licences from "./Licences.vue";
import Confirm from "./parts/Confirm.vue";
import { openDialogs, waitingNote } from "./parts/Modal.vue";
import SealKey, { type KeyState } from "./settings/SealKey.vue";
import { useImages, type Which } from "./sign/images";
import SignatureEditor from "./sign/SignatureEditor.vue";
import { strings, server as serverText } from "./strings";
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
    void reportError(reason, "app_info or get_settings");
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

// ---------------------------------------------------------------------- the seal key

// Undefined until the app has said whether there is one.
const sealKey = shallowRef<KeyState>();
// Until the end, `sealKey` can be wrong.
const isReadingKey = ref(false);
let hasKeyChanged = false;
let keyRead = Promise.resolve();
// A copy waits for this, or it could be saved without the question whether to seal it.
const untilKeyRead = () => keyRead;

// One call at a time, and again if the key can have changed meanwhile.
function readSealKey() {
  hasKeyChanged = true;
  if (!isReadingKey.value) keyRead = readUntilKnown();
}

async function readUntilKnown() {
  isReadingKey.value = true;
  while (hasKeyChanged) {
    hasKeyChanged = false;
    let now: KeyState;
    try {
      const info = await getSealKey();
      now = info ? { state: "known", info } : { state: "none" };
    } catch (reason) {
      knownError<KeyError>(reason, "seal_key");
      // There may be one, so nothing may replace it without a question.
      now = { state: "unusable" };
    }
    if (!hasKeyChanged) sealKey.value = now;
  }
  isReadingKey.value = false;
}

// ---------------------------------------------------------------------- the document

const view = shallowRef<View | null>(null);
const server = useTemplateRef<InstanceType<typeof Connection>>("server");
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
// The last text that nobody could hear, because a dialog was open.
let missed = "";
async function say(text: string) {
  lastText = text;
  missed = hasDialog.value ? text : "";
  said += 1;
  const mine = said;
  message.value = "";
  await nextTick();
  if (mine === said) message.value = text;
}

const troubleTexts = { updating: strings.updating, refused: strings.refused };
function noteTrouble(kind: "updating" | "refused" | undefined) {
  trouble.value = kind;
  if (kind && hasDialog.value) missed = troubleTexts[kind];
  if (kind !== "updating") {
    // It is only there if it was said again after a dialog.
    if (message.value === strings.updating) void say("");
    if (missed === strings.updating) missed = "";
  }
  if (kind) return;
  if (message.value === strings.refused) void say("");
  if (missed === strings.refused) missed = "";
  if (failure.value === strings.refused) failure.value = "";
}

// ---------------------------------------------------------------------- what is going on

// What the user wants, and what can give up unsaved work.
type Want = { kind: "end" } | { kind: "close" } | { kind: "open" } | { kind: "file"; token: string };
interface Question {
  // Another one for each question, because `Confirm` takes only one answer.
  key: number;
  want: Want;
  // Why the last copy failed, if it did.
  reason: string;
  // The page shows the document.
  isShown: boolean;
}

// False until the app has said which document is open.
const ready = ref(false);
// A file is being opened, or the document closed. The document is locked then, because a
// change would come too late: the app could have dropped it already.
const busy = ref(false);
// The same, and also the moment before in which a dialog gives the focus back.
let isWorking = false;
let isCopying = false;
// An update is being installed, which ends the app. True from the click on.
const isInstalling = ref(false);
const question = shallowRef<Question>();
let questions = 0;

// The user wants to end the app. The number is how many changes there were then.
let closeAsked: number | undefined;
// How the copy ended for which that waited.
let afterCopy: "ended" | "failed" | undefined;
// The app may still end with the next document that is closed, although the user went on
// working. The number is that of the last values that were sent before: the app forgets it
// once it accepts later ones.
let wishLeft: number | undefined;
// The token of the last file from outside, and of the one that is being opened.
let waiting: string | undefined;
let opening: string | undefined;

const hasDialog = computed(() => question.value !== undefined || openDialogs.value > 0);

onMounted(async () => {
  // This can't fail in a working app either.
  watchNotices(onNotice).catch((reason) => reportError(reason, "watch"));
  readSealKey();
  // A page that was loaded again has lost the document, but the app hasn't.
  const isAnswered = await show();
  if (!isAnswered) void say(strings.documentFailed);
  ready.value = true;
  takeUp();
});
onBeforeUnmount(() => {
  waitingNote.value = "";
});

function hasWaiting() {
  return closeAsked !== undefined || waiting !== undefined;
}

function onNotice(notice: Notice) {
  const asked = question.value?.want;
  if (notice.kind === "closeAsked" ? asked?.kind === "end" : isKnown(notice.token)) return;
  // Else it is about what the page is doing just now, or it is why something is asked.
  if (!isWorking && !isCopying && !asked && !hasWaiting()) failure.value = "";
  if (notice.kind === "closeAsked") {
    closeAsked = part.value?.changeCount() ?? 0;
    if (!isCopying) afterCopy = undefined;
    wishLeft = undefined;
  } else {
    // Only the last file would stay open, so only that one waits.
    waiting = notice.token;
  }
  takeUp();
}

// It is being opened, or the user is asked about it just now.
function isKnown(token: string) {
  const asked = question.value?.want;
  return token === opening || (asked?.kind === "file" && token === asked.token);
}

// Does what came from outside while something else was going on.
function takeUp() {
  if (!ready.value || isWorking || isCopying) return;
  const asked = question.value?.want;
  if (!asked && openDialogs.value > 0) {
    // Nothing is asked over another dialog, which would outlive its document.
    waitingNote.value = hasWaiting() ? strings.waiting : "";
    return;
  }
  waitingNote.value = "";
  if (asked) {
    if (asked.kind === "end") {
      // It came while this question was being prepared.
      closeAsked = undefined;
      return;
    }
    if (!hasWaiting()) return;
    // Another question takes the place of this one. Its file waits, but what a button
    // began is dropped.
    if (closeAsked !== undefined && asked.kind === "file") waiting ??= asked.token;
    question.value = undefined;
    missed = "";
  }
  if (closeAsked !== undefined) void alone(end);
  else if (waiting !== undefined) void alone(openArrived);
}

watch(openDialogs, async (count) => {
  if (count > 0) return;
  // First the dialog gives the focus back. Or another one takes its place, which has to say
  // the same, and what was missed is still missed then. What is said in this step is newer.
  await nextTick();
  await nextTick();
  if (openDialogs.value > 0) return;
  waitingNote.value = "";
  const text = missed;
  missed = "";
  if (text) void say(text);
  takeUp();
});

// One at a time, and never while a copy is saved.
async function alone(work: () => Promise<void>) {
  if (!ready.value || isWorking || isCopying) return;
  isWorking = true;
  try {
    if (openDialogs.value > 0) {
      // The question goes first and gives the focus back, which an input that is locked
      // couldn't take.
      await nextTick();
      await nextTick();
    }
    busy.value = true;
    // From here on nothing can be changed. What was changed before goes first, or the app
    // wouldn't know that there is unsaved work.
    await nextTick();
    await work();
  } finally {
    busy.value = false;
    isWorking = false;
  }
  takeUp();
}

function setSaving(isSaving: boolean, hasFailed = false, reason = lastText) {
  isCopying = isSaving;
  failure.value = "";
  if (isSaving) return;
  if (closeAsked !== undefined) afterCopy = hasFailed ? "failed" : "ended";
  if (hasFailed && hasWaiting()) failure.value = reason;
  takeUp();
}

function press(action: "open" | "close") {
  if (hasDialog.value) return;
  failure.value = "";
  void alone(action === "open" ? open : close);
}

// Before an update is installed. What is typed later wouldn't reach the app any more, so the
// page is locked first. The app looks for unsaved work only after the download, and nothing
// could be saved until then, so that is asked now.
async function beforeInstall(): Promise<boolean> {
  // Until the app has said which document is open, nobody could see or save its work. And
  // what is in a dialog would be lost.
  if (!ready.value || hasDialog.value) return false;
  isInstalling.value = true;
  await nextTick();
  // Also without a document here: the app may have one that it couldn't show.
  if (!(await hasWork())) return true;
  isInstalling.value = false;
  void sayUnsaved();
  return false;
}

// ------------------------------------------------------------------------ the document

async function readDocument(): Promise<View | null> {
  const found = await getDocument();
  if (found) images.noteDocument(found);
  return found;
}

// Shows the document that the app has. False if the app doesn't answer.
async function show(isNew = false): Promise<boolean> {
  let found: View | null = null;
  let isAnswered = true;
  try {
    found = await readDocument();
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

// What the app says about unsaved work. Undefined if it doesn't answer.
async function readUnsaved(): Promise<boolean | undefined> {
  try {
    const found = await readDocument();
    return !!found && (found.unsaved || found.unsavedEntries);
  } catch (reason) {
    knownError<DocumentError>(reason, "document");
    return undefined;
  }
}

// Whether something would be lost with the document. If nobody knows, it counts as so.
async function hasWork(): Promise<boolean> {
  await part.value?.settled();
  const delivered = await server.value?.settled();
  if (delivered === false || server.value?.hasWork() || part.value?.isUnheard()) return true;
  return (await readUnsaved()) ?? true;
}

// Undefined if it failed.
async function closeNow(force: boolean): Promise<CloseOutcome | undefined> {
  try {
    const outcome = await closeDocument(force);
    // The app has forgotten the wish to end, or has ended.
    if (outcome === "closed" || !force) wishLeft = undefined;
    return outcome;
  } catch (reason) {
    knownError<DocumentError>(reason, "close_document");
    return undefined;
  }
}

async function clear(text: string) {
  const wasOpen = view.value !== null;
  view.value = null;
  trouble.value = undefined;
  loadedAgain.value = false;
  await say(text);
  if (wasOpen) openButton.value?.focus();
}

async function sayNotClosed(outcome: "unsaved" | "saving" | undefined) {
  if (outcome === "unsaved") await sayUnsaved();
  else await say(outcome === "saving" ? strings.saveErrors.saving : strings.closeFailed);
}

async function sayUnsaved() {
  // Else the user would be told to save something that isn't there.
  if (!view.value) await show();
  const entries = server.value?.hasWork() ? serverText.unsaved + " " : "";
  await say(view.value ? entries + strings.unsaved : strings.documentFailed);
}

function sayWhyNot(kind: DocumentError["kind"] | undefined) {
  return say(kind ? strings.documentErrors[kind] : strings.openFailed);
}

// ----------------------------------------------------- the four things that can be wanted

async function close() {
  // It would end the app with the document.
  if (await dropWish()) return;
  if (await hasWork()) {
    await ask({ kind: "close" });
    return;
  }
  const outcome = await closeNow(false);
  if (outcome === "closed") await clear("");
  else await sayNotClosed(outcome);
}

async function open() {
  await part.value?.settled();
  const delivered = await server.value?.settled();
  // The app would put another document in the place of work that it doesn't know of.
  if (delivered === false || server.value?.hasWork() || part.value?.isUnheard())
    await ask({ kind: "open" });
  else await pickAndOpen();
}

async function pickAndOpen() {
  let outcome: OpenOutcome;
  try {
    outcome = await openDocument();
  } catch (reason) {
    const kind = knownError<DocumentError>(reason, "open_document")?.kind;
    if (kind === "updating") void sayUpdating();
    else await sayWhyNot(kind);
    return;
  }
  if (outcome === "opened") await showOpened();
  else if (outcome === "unsaved") await ask({ kind: "open" });
}

// Until the update has ended.
async function sayUpdating() {
  isUpdating.value = true;
  void say("");
  await updateEnded();
  isUpdating.value = false;
}

const openArrived = () => openFile(false);

// The file of `opening`, or of a newer one that waits.
async function openFile(isAfterYes: boolean) {
  try {
    for (;;) {
      // If the document has changes to send again, they go first.
      await part.value?.settled();
      const delivered = await server.value?.settled();
      if (part.value?.isUnheard()) await part.value.readyToCopy();
      if (waiting !== undefined) {
        opening = waiting;
        waiting = undefined;
      }
      if (opening === undefined) return;
      const want: Want = { kind: "file", token: opening };
      if (delivered === false || server.value?.hasWork() || part.value?.isUnheard()) {
        await ask(want);
        return;
      }
      try {
        const outcome = await openDropped(opening);
        isUpdating.value = false;
        if (outcome === "opened") await showOpened();
        else if (outcome === "unsaved") await ask(want);
        // Else nothing has changed, and nobody has given anything up for it.
        else if (outcome === "gone" && isAfterYes) await say(strings.openFailed);
        return;
      } catch (reason) {
        const kind = knownError<DocumentError>(reason, "open_dropped")?.kind;
        if (kind !== "updating") {
          await sayWhyNot(kind);
          return;
        }
      }
      // The token still works, so the file is opened once the update has failed.
      isUpdating.value = true;
      await updateEnded();
    }
  } finally {
    opening = undefined;
    isUpdating.value = false;
  }
}

async function showOpened() {
  wishLeft = undefined;
  await show(true);
  await say(view.value ? "" : strings.documentFailed);
}

// The answer to `closeAsked`.
async function end() {
  const changesBefore = closeAsked;
  const copy = afterCopy;
  closeAsked = afterCopy = wishLeft = undefined;
  if (!view.value) await show();
  if (await hasWork()) {
    // Whoever has changed something since went on working.
    if (copy && part.value && part.value.changeCount() !== changesBefore) await goOn();
    // The app isn't asked to close before the answer, or it would forget the wish.
    else await ask({ kind: "end" });
  } else if (copy === "failed") {
    // Else the app would end at once, and nobody could read that there is no copy.
    noteWish();
  } else {
    await finish(false);
  }
}

// Closes the document, and so ends the app.
async function finish(force: boolean) {
  const outcome = await closeNow(force);
  if (outcome === "closed") {
    waiting = undefined;
    // The app can have forgotten the wish, and is still there then.
    await clear(strings.closedForEnd);
    return;
  }
  if (force) waiting = undefined;
  if (force || !outcome) noteWish();
  await sayNotClosed(outcome);
}

// The user doesn't want to end the app any more, and the app has to know that. A file that
// waits is only opened if it does: else a "yes" to it could end the app.
async function goOn() {
  let isForgotten = false;
  if (part.value?.isUnheard()) {
    const before = part.value.lastSent();
    await part.value.readyToCopy();
    isForgotten = part.value.lastAccepted() > before;
  }
  // Without unsaved work, this call would end the app.
  if ((await readUnsaved()) === true) {
    const outcome = await closeNow(false);
    if (outcome === "closed") {
      waiting = undefined;
      await clear(strings.closedForEnd);
      return;
    }
    if (outcome) isForgotten = true;
  }
  if (isForgotten) return;
  noteWish();
  waiting = undefined;
  await sayUnsaved();
}

// ---------------------------------------------------------- a wish to end that is left

function noteWish() {
  wishLeft = part.value?.lastSent() ?? 0;
}

// Makes the app forget it, if that is needed. True if the document was closed by that,
// because there was nothing unsaved any more. It says nothing: what comes next does.
async function dropWish(): Promise<boolean> {
  // Values that are on their way can end it.
  await part.value?.settled();
  await server.value?.settled();
  if (wishLeft === undefined) return false;
  if ((part.value?.lastAccepted() ?? 0) > wishLeft) {
    wishLeft = undefined;
    return false;
  }
  if (await readUnsaved()) {
    const outcome = await closeNow(false);
    if (outcome === "closed") await clear("");
    if (outcome) return outcome === "closed";
  }
  // The app takes the same values as no work, but forgets the wish.
  await part.value?.sendAgain();
  return false;
}

// ------------------------------------------------------ questions about unsaved work

const confirmation = computed(() => {
  if (!question.value) return undefined;
  const { want, reason, isShown } = question.value;
  const texts = strings.questions[want.kind];
  return {
    ...texts,
    text: !isShown
      ? strings.endNotShown
      : server.value?.hasWork()
        ? serverText.unsaved + " " + texts.text
        : texts.text,
    reason: reason || undefined,
  };
});

// Shows the question, which ends the work that led to it.
async function ask(want: Want) {
  if (!view.value && want.kind !== "end") {
    // Nobody gives up work that they can't see.
    await show();
    if (!view.value) {
      await say(strings.documentFailed);
      return;
    }
  }
  const isShown = view.value !== null;
  questions += 1;
  question.value = { key: questions, want, reason: failure.value, isShown };
  void say(isShown ? strings.unsaved : strings.documentFailed);
}

function answer(isYes: boolean) {
  const want = question.value?.want;
  if (!want) return;
  question.value = undefined;
  if (isYes) {
    // What follows says what has happened.
    missed = "";
    failure.value = "";
  }
  if (want.kind === "end") {
    void alone(isYes ? () => finish(true) : goOn);
  } else if (isYes) {
    // From now on, or the same file would be asked about again.
    if (want.kind === "file") opening = want.token;
    void alone(() => giveUp(want.kind));
  }
}

async function giveUp(kind: "close" | "open" | "file") {
  if (!(await dropWish())) {
    const outcome = await closeNow(true);
    if (outcome !== "closed") {
      opening = undefined;
      await sayNotClosed(outcome);
      return;
    }
    await clear("");
  }
  if (kind === "open") await pickAndOpen();
  else if (kind === "file") await openFile(true);
}

// ------------------------------------------------------------------------- the images

const WHICH: Which[] = ["signature", "initials"];
const images = useImages();
// Whose dialog is open.
const editing = ref<Which>();

function edit(which: Which) {
  if (view.value && !isWorking && !isInstalling.value && !hasDialog.value) editing.value = which;
}
</script>

<template>
  <main :class="{ wide: view }">
    <h1>{{ strings.productName }}</h1>
    <template v-if="view">
      <!-- Before the pages, which can be many. -->
      <div class="buttons" role="group" :aria-label="strings.editor.label">
        <!-- Not `disabled`, so that they keep the focus. -->
        <button
          v-for="which in WHICH"
          :key="which"
          type="button"
          :aria-disabled="busy || isInstalling || hasDialog"
          @click="edit(which)"
        >
          {{ strings.editor[which] }}
        </button>
      </div>
      <template v-for="which in WHICH" :key="which">
        <p v-if="images.isFromBefore(which)">{{ strings.signature.fromBefore[which] }}</p>
      </template>
    </template>
    <DocumentView
      v-if="view"
      ref="part"
      :key="view.id"
      :view="view"
      :loaded-again="loadedAgain"
      :busy="busy || isInstalling"
      :images="images"
      :seal-key="sealKey"
      :until-key-read="untilKeyRead"
      :asked="question !== undefined"
      @press="press"
      @saving="setSaving"
      @saved="loadedAgain = false"
      @sealed="readSealKey"
      @edit="edit"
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
    <UpdateNotice
      :updates="updates"
      :before-install="beforeInstall"
      @installing="isInstalling = $event"
    />
    <!-- A build without updates has nothing to switch, and the notice says so. -->
    <p v-if="updates !== 'off'">
      <label>
        <input v-model="autoCheck" type="checkbox" :disabled="!loaded" @change="saveAutoCheck" />
        {{ strings.autoCheck }}
      </label>
    </p>
    <Connection
      ref="server"
      :view="view"
      :held="busy || !ready || isInstalling || hasDialog"
      :prepare="async () => (await part?.readyToCopy()) ?? false"
      :missing="() => part?.missingRequired() ?? false"
      @invalid="part?.showInvalid($event)"
    />
    <SealKey
      :seal-key="sealKey"
      :held="busy || isInstalling || hasDialog || isReadingKey"
      @changed="readSealKey"
    />
    <Licences />
    <!-- Always there, because a screen reader only announces a change in it. -->
    <p role="alert">{{ error }}</p>

    <Confirm
      v-if="question && confirmation"
      :key="question.key"
      v-bind="confirmation"
      @yes="answer(true)"
      @no="answer(false)"
    />
    <SignatureEditor
      v-if="editing"
      :key="editing"
      :which="editing"
      :images="images"
      @close="editing = undefined"
    />
  </main>
</template>
