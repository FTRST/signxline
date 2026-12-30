<script setup lang="ts">
import {
  computed,
  onBeforeUnmount,
  onBeforeUpdate,
  onUpdated,
  ref,
  shallowRef,
  useTemplateRef,
  watch,
} from "vue";
import {
  checkForUpdate,
  getUpdateState,
  installUpdate,
  openDownloadPage,
  reportError,
  type AppInfo,
  type UpdateInfo,
  type UpdateState,
} from "./api";
import { strings } from "./strings";

const POLL_EVERY = 1000;
const MAX_NOTES = 5000;

// Undefined until the app has said it. The notice is there before that, because
// a screen reader only announces a change in a region that it already knows.
const props = defineProps<{
  updates?: AppInfo["updates"];
  // Asked before an installation, which ends the app. If it answers false, nothing is
  // installed: something would be lost, and the page says so itself.
  beforeInstall?: () => Promise<boolean>;
}>();
// Whether an update is being installed. After one that succeeds, the app says so until it
// starts again, so false means that it has failed or was refused.
const emit = defineEmits<{ installing: [isInstalling: boolean] }>();

// What the app said last. Nothing else decides what is shown, except the few
// things below that the app doesn't keep.
const state = shallowRef<UpdateState>({ state: "idle" });
// The user's own check found nothing.
const newest = ref(false);
const openPageFailed = ref(false);
// From the click until the state after it is known.
const checking = ref(false);
const installing = ref(false);

const active = computed(() => props.updates === "inPlace" || props.updates === "notice");
const busy = computed(
  () =>
    checking.value ||
    installing.value ||
    ["checking", "downloading", "installing"].includes(state.value.state),
);

// Also after the page was loaded again meanwhile. A check alone ends nothing.
const isInstalling = computed(
  () => installing.value || ["downloading", "installing"].includes(state.value.state),
);
watch(isInstalling, (is) => emit("installing", is));

const message = computed(() => {
  if (props.updates === "off") return strings.updates.off;
  // The state can still be the one before the check. If the check then fails in
  // the same way again, the text wouldn't change, and a screen reader would say
  // nothing.
  if (checking.value) return strings.updates.checking;
  const now = state.value;
  switch (now.state) {
    case "idle":
      return newest.value ? strings.updates.newest : "";
    case "available":
      return strings.updates.available(now.version);
    case "failed":
      return now.error.kind === "appMoved"
        ? strings.updateErrors.appMoved(now.error.path)
        : strings.updateErrors[now.error.kind];
    default:
      return strings.updates[now.state];
  }
});

// It was about the button below an earlier message. Each kind of state, each
// error and each version has its own text, and a poll that brings the same state
// doesn't change it.
watch(message, () => {
  openPageFailed.value = false;
});

const notes = computed(() => {
  if (state.value.state !== "available") return "";
  const text = state.value.notes ?? "";
  // Without half a character at the cut.
  return text.slice(0, MAX_NOTES).replace(/[\uD800-\uDBFF]$/, "").trim();
});

const offersInstall = computed(
  () => props.updates === "inPlace" && state.value.state === "available",
);

const offersPage = computed(() => {
  const now = state.value;
  switch (now.state) {
    case "available":
      return props.updates === "notice";
    case "unfinished":
      return true;
    case "failed":
      // Not for a bad signature or an insecure connection: a file from the
      // browser isn't checked with the update key, so that would be a way
      // around the protection.
      return ["tooLarge", "installFailed", "appMoved", "other"].includes(now.error.kind);
    default:
      return false;
  }
});

const checkLabel = computed(() =>
  ["failed", "unfinished"].includes(state.value.state)
    ? strings.updates.checkAgain
    : strings.updates.check,
);

// Asks for the state and shows it. One request at a time and in order, so that
// an old answer never replaces a newer one. Undefined if it failed.
let last: Promise<unknown> = Promise.resolve();
let failureLogged = false;
function refresh(): Promise<UpdateState | undefined> {
  const answer = last.then(async () => {
    try {
      const now = await getUpdateState();
      if (now.state !== "idle") newest.value = false;
      state.value = now;
      return now;
    } catch (error) {
      // Once, or there would be a line each second.
      if (!failureLogged) void reportError(error, "get_update_state");
      failureLogged = true;
      return undefined;
    }
  });
  last = answer;
  return answer;
}

// Goes on while an update is shown, because an automatic check can replace it.
let timer: number | undefined;
let unmounted = false;
async function poll() {
  await refresh();
  if (!unmounted) timer = window.setTimeout(poll, POLL_EVERY);
}
watch(
  active,
  (isActive) => {
    if (isActive) void poll();
  },
  { immediate: true },
);
onBeforeUnmount(() => {
  unmounted = true;
  window.clearTimeout(timer);
});

// The state says what went wrong, and "busy" means that it shows something else
// that runs. So only what isn't an UpdateError is left, and that is a bug.
function logUnexpected(error: unknown, command: string) {
  if (typeof error === "object" && error !== null && "kind" in error) return;
  void reportError(error, command);
}

async function check() {
  if (busy.value) return;
  checking.value = true;
  newest.value = false;
  openPageFailed.value = false;
  let found: UpdateInfo | null | undefined;
  try {
    found = await checkForUpdate();
  } catch (error) {
    logUnexpected(error, "check_for_update");
  }
  const now = await refresh();
  newest.value = found === null && now?.state === "idle";
  checking.value = false;
}

async function install() {
  const shown = state.value;
  if (busy.value || shown.state !== "available") return;
  installing.value = true;
  if (props.beforeInstall && !(await props.beforeInstall())) {
    installing.value = false;
    return;
  }
  openPageFailed.value = false;
  // The app installs what it found last. That can be newer than what the user
  // has just agreed to, so look again. If it is, the user sees it now and can
  // decide again. A check can still find a newer one after this look, so the
  // app is told the version, and refuses any other.
  const now = await refresh();
  if (now?.state === "available" && now.version === shown.version) {
    try {
      await installUpdate(shown.version);
    } catch (error) {
      logUnexpected(error, "install_update");
    }
    await refresh();
  }
  installing.value = false;
}

async function openPage() {
  openPageFailed.value = false;
  try {
    await openDownloadPage();
  } catch {
    // The app has logged it.
    openPageFailed.value = true;
  }
}

// If the element with the focus goes away or is disabled, the focus would be
// lost, and someone with a keyboard would start again at the top of the page.
const root = useTemplateRef<HTMLElement>("root");
const heading = useTemplateRef<HTMLElement>("heading");
let focused: Element | null = null;
onBeforeUpdate(() => {
  const element = document.activeElement;
  focused = root.value?.contains(element) ? element : null;
});
onUpdated(() => {
  if (!focused) return;
  const disabled = focused instanceof HTMLButtonElement && focused.disabled;
  if (disabled || !focused.isConnected) heading.value?.focus();
});

// On macOS, a click doesn't give a button the focus.
function focusPressed(event: MouseEvent) {
  if (event.target instanceof Element) event.target.closest("button")?.focus();
}
</script>

<template>
  <section ref="root" aria-labelledby="updates-heading" @click.capture="focusPressed">
    <h2 id="updates-heading" ref="heading" tabindex="-1">{{ strings.updates.heading }}</h2>
    <!-- Always there, see `props`. The progress and the notes are outside, or
         each percent and all of the notes would be read out. -->
    <div role="status">
      <p v-if="message">{{ message }}</p>
      <p v-if="openPageFailed && offersPage">{{ strings.updates.openPageFailed }}</p>
    </div>
    <!-- `.attr`, because without the attribute the size isn't known. As a
         property, Vue would set it to 0 and remove it again each second. -->
    <progress
      v-if="state.state === 'downloading'"
      :value.attr="state.percent ?? undefined"
      max="100"
      :aria-label="strings.updates.progress"
    ></progress>
    <template v-if="notes">
      <h3 id="notes-heading">{{ strings.updates.notes }}</h3>
      <!-- In the tab order, so that the keyboard can scroll it. -->
      <div class="notes" role="region" aria-labelledby="notes-heading" tabindex="0">{{ notes }}</div>
    </template>
    <div v-if="active" class="buttons">
      <!-- First, so that "Install" never appears under a pointer that was about
           to press "Check". Not `disabled`, so that it keeps the focus during a
           check. -->
      <button type="button" :aria-disabled="busy" @click="check">{{ checkLabel }}</button>
      <button
        v-if="offersInstall"
        type="button"
        class="primary"
        :disabled="busy"
        @click="install"
      >
        {{ strings.updates.install }}
      </button>
      <button v-if="offersPage" type="button" @click="openPage">
        {{ strings.updates.openPage }}
      </button>
    </div>
  </section>
</template>
