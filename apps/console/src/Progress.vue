<script setup lang="ts">
import { allowed } from "./rights";
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { LostSession, Refused, download, history, sessionAllows, snapshot, type FileInfo, type History, type Snapshot, type Turn } from "./api";
import { dates, zone, label, localInstant } from "./display";
import Move from "./Move.vue";
import Correct from "./Correct.vue";
import Draft from "./Draft.vue";
import Pages from "./Pages.vue";
import { abandon, gone, changed, flush, stageAction, track, work } from "./queue";
import { en } from "./strings";
import { reveal, mayLeave, visible } from "./switch";
import Workflow from "./Workflow.vue";

const props = defineProps<{ id: string }>();
const emit = defineEmits<{ back: [saved: boolean]; lost: []; unavailable: [] }>();
const words = {
  correct: "Correct", resend: "Resend", void: "Void",
  back: "Back to envelopes", turns: "Routing", history: "History", files: "Files",
  signed: "Signed", working: "Working copy", message: "Message",
  order: (n: number) => `Order ${new Intl.NumberFormat().format(n)}`,
  abandon: "Discard your unsaved changes?", renew: "Show current history",
  gone: "This envelope is no longer available.",
  failure: "Could not load the requested data.", retry: "Retry",
  states: { active: "Acting now", waiting: "Waiting for an earlier turn", held: "On hold",
    skipped: "Skipped", done: "Done", declined: "Declined", stopped: "Stopped", pending: "Not sent" },
  completion: { pending: "Completion pending", retrying: "Retrying completion",
    operator: "Operator intervention needed", completed: "Completion finished", none: "" },
};
/** What a sent envelope is doing. */
const stages = {
  schedule: "Delivery is scheduled. Nobody has been invited yet.", pause: "Paused. Nobody is invited until the sender ends the pause.",
  trial: "The completed file is still being checked. Nobody is invited until the check is over.",
  waiting: "The next turn is on hold.", routing: "Those whose turn it is have been invited.",
};
const stage = computed(() => {
  const { status, workflow } = detail.value!;
  if (status !== "sent" && status !== "delivered") return [];
  if (workflow.waits.length) return workflow.waits.map(wait => stages[wait]);
  return [workflow.phase === "waiting" ? stages.waiting : stages.routing];
});
const heading = ref<HTMLElement>();
const detail = ref<Snapshot>();
const log = ref<History>();
const busy = ref(false);
const groups = computed(() => {
  const orders = new Map<number, Turn[]>();
  for (const turn of detail.value?.turns ?? []) {
    if (!orders.has(turn.order)) orders.set(turn.order, []);
    orders.get(turn.order)!.push(turn);
  }
  return Array.from(orders).sort(([a], [b]) => a - b);
});

const retry = ref<() => Promise<void>>();
const alert = ref<HTMLElement>();
/** What a failed load left in `retry`, to tell it from a failed download. */
let missed: typeof retry.value;
const unavailable = ref(false);
let stale = false;
function clearEnvelope() {
  if (unavailable.value) return;
  unavailable.value = true;
  stale = true;
  emit("unavailable");
  detail.value = log.value = retry.value = undefined;
  if (draft.value?.halted !== "gone") gone(props.id);
}
function failed(error: unknown, again: () => Promise<void>) {
  if (error instanceof LostSession) emit("lost");
  else if (error instanceof Refused && error.code === "ENVELOPE_DOES_NOT_EXIST") clearEnvelope();
  else if (!unavailable.value) retry.value = again;
}

const tracked = computed(() => work(props.id));
const draft = computed(() => tracked.value?.staging ? undefined : tracked.value);
const mode = ref<"move" | "restore" | "correct" | "void" | "resend">();
function start(action: NonNullable<typeof mode.value>) {
  if (draft.value && changed(draft.value)) return;
  stageAction(detail.value!);
  mode.value = action;
}
async function cancel() {
  abandon(props.id);
  if (detail.value) track(detail.value);
  mode.value = undefined;
  await nextTick();
  reveal(heading.value);
}
watch(() => draft.value?.halted, reason => { if (reason === "gone") clearEnvelope(); }, { flush: "sync", immediate: true });
// What a save or a conflict brought is newer than what was loaded.
watch(() => draft.value?.fresh ?? draft.value?.base, shown => {
  if (!shown || !detail.value) return;
  if (shown.revision !== detail.value.revision) stale = true;
  detail.value = shown;
}, { flush: "sync" });

function store() {
  flush(props.id).catch(error => { if (error instanceof LostSession) emit("lost"); });
}

async function sent(now: Snapshot) {
  loads++;
  if (mode.value) {
    abandon(props.id);
    mode.value = undefined;
  }
  track(now);
  detail.value = now;
  stale = true;
  await nextTick();
  reveal(heading.value);
  await load(true);
}

let leaving = false;
async function settled() {
  const dirty = () => !!tracked.value && changed(tracked.value);
  // The first click saves what is left. A second one, or a failure, asks.
  if (detail.value && dirty() && !leaving) {
    leaving = true;
    try {
      await flush(props.id);
    } catch {
      emit("lost");
      return false;
    } finally {
      leaving = false;
    }
  }
  if (!active || !mayLeave(dirty(), dirty() && window.confirm(words.abandon))) return false;
  abandon(props.id);
  mode.value = undefined;
  return true;
}
async function leave() { if (await settled()) emit("back", stale); }
async function refresh() {
  if (mode.value) await load(true);
  else if (await settled()) await load();
}

let loads = 0;
async function load(keep = false, unasked = false) {
  if (unavailable.value) return;
  const mine = ++loads;
  // A failure stays in sight until a look nobody asked for goes well.
  if (!unasked) retry.value = undefined;
  if (!keep) detail.value = undefined;
  try {
    for (let attempt = 0; active && attempt < 3; attempt++) {
      // Either request can report revocation after the other has failed.
      const guard = (error: unknown): never => {
        if (active && error instanceof Refused && error.code === "ENVELOPE_DOES_NOT_EXIST") clearEnvelope();
        throw error;
      };
      const before = tracked.value;
      const revision = before?.revision;
      const [data, events] = await Promise.all([snapshot(props).catch(guard), sessionAllows("history") ? history(props).catch(guard) : undefined]);
      // An action or a later load has something newer.
      if (!active || unavailable.value || mine !== loads) return;
      if (before !== tracked.value || revision !== tracked.value?.revision || (events && data.version !== events.version)) continue;
      if (retry.value && retry.value === missed) {
        const focused = alert.value?.contains(document.activeElement);
        retry.value = undefined;
        if (focused) reveal(heading.value);
      }
      log.value = events;
      detail.value = data;
      track(data);
      store();
      return;
    }
    retry.value = missed = () => load(keep);
  } catch (error) {
    if (mine === loads || error instanceof LostSession) failed(error, missed = () => load(keep));
  }
}

// A file that is being prepared shows up by itself, but never over unsaved changes.
const preparing = computed(() => !!detail.value?.documents.some(d => d.state === "waiting" && !d.remedy));
let timer: ReturnType<typeof setTimeout> | undefined;
function look() {
  clearTimeout(timer);
  if (!active || !preparing.value) return;
  timer = setTimeout(async () => {
    if (!mode.value && !document.hidden && !(draft.value && (changed(draft.value) || draft.value.state !== "saved"))) await load(true, true);
    look();
  }, 2000);
}

let active = true;
watch(preparing, look);
async function save(file: FileInfo) {
  // The button stays enabled, or a browser may take the focus from it.
  if (busy.value) return;
  retry.value = undefined;
  busy.value = true;
  try {
    const blob = await download({ id: props.id, file: file.id });
    if (!active || unavailable.value) return;
    const link = document.createElement("a");
    link.href = URL.createObjectURL(blob);
    link.download = file.name.replace(/[\/\\\r\n]/g, "_");
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 0);
  } catch (error) {
    failed(error, () => save(file));
  } finally {
    busy.value = false;
  }
}
onMounted(() => {
  reveal(heading.value);
  void load();
});
onUnmounted(() => { active = false; clearTimeout(timer); });
</script>

<template>
  <button v-if="sessionAllows('list')" @click="leave">{{ words.back }}</button>
  <button :disabled="!detail || busy" @click="refresh">{{ en.refresh }}</button>
  <p v-if="unavailable" role="alert">{{ words.gone }}</p>
  <p v-if="retry" ref="alert" role="alert">{{ words.failure }} <button @click="reveal(heading); retry()">{{ words.retry }}</button></p>
  <h2 ref="heading" tabindex="-1"><bdi>{{ detail ? visible(detail.subject) || en.untitled : retry || unavailable ? "" : en.loading }}</bdi></h2>
  <p role="status">{{ detail ? label(words.completion, detail.completion) : retry || unavailable ? "" : en.loading }}</p>
  <Draft v-if="draft && (detail || unavailable)" :work="draft" @lost="emit('lost')" @discarded="load()" @unavailable="clearEnvelope" @stale="load(true)" @resolved="reveal(heading)" @sent="sent">
    <button v-if="detail && (allowed(detail.rights, 'move') || allowed(detail.rights, 'discard'))" :disabled="changed(draft)" @click="start('move')">{{ en.move }}</button>
  </Draft>
  <template v-if="detail">
    <template v-if="mode && tracked">
      <Move v-if="mode === 'move' || mode === 'restore'" :mode="mode" :work="tracked"
        @cancel="cancel" @sent="sent" @lost="emit('lost')" @unavailable="clearEnvelope" @stale="load(true)" />
      <Correct v-else :mode="mode" :work="tracked"
        @cancel="cancel" @sent="sent" @lost="emit('lost')" @unavailable="clearEnvelope" @stale="load(true)" />
    </template>
    <div v-else-if="!draft" class="actions">
      <button v-if="allowed(detail.rights, 'correct')" @click="start('correct')">{{ words.correct }}</button>
      <button v-if="allowed(detail.rights, 'resend')" @click="start('resend')">{{ words.resend }}</button>
      <button v-if="allowed(detail.rights, 'move')" @click="start('move')">{{ en.move }}</button>
      <button v-if="allowed(detail.rights, 'restore')" @click="start('restore')">{{ en.restore }}</button>
      <button v-if="allowed(detail.rights, 'void')" @click="start('void')">{{ words.void }}</button>
    </div>
    <p v-for="text in stage" :key="text" role="status">{{ text }}</p>
    <dl>
      <template v-if="detail.folder"><dt>{{ en.folder }}</dt><dd>{{ label(en.folders, detail.folder) }}</dd></template>
      <template v-if="detail.purgeAt">
        <dt>{{ en.purge }}</dt><dd><time :datetime="detail.purgeAt">{{ localInstant(detail.purgeAt, zone) }}</time></dd>
      </template>
      <dt>{{ en.owner }}</dt><dd><bdi>{{ visible(detail.owner) }}</bdi></dd>
      <dt>{{ en.status }}</dt><dd>{{ label(en.statuses, detail.status) }}</dd>
      <template v-if="!draft"><dt>{{ words.message }}</dt><dd><bdi>{{ visible(detail.message) }}</bdi></dd></template>
    </dl>
    <Pages v-if="!draft && detail.documents.length" :snapshot="detail" @lost="emit('lost')" @unavailable="clearEnvelope" @stale="load(true)" />
    <h3>{{ words.turns }}</h3>
    <section v-for="[order, people] in groups" :key="order">
      <h4>{{ words.order(order) }}</h4>
      <p v-for="(person,i) in people" :key="i"><bdi>{{ visible(person.name) }}</bdi> · {{ label(words.states, person.state) }}</p>
    </section>
    <Workflow :snapshot="detail" :editing="!!draft" />
    <template v-if="allowed(detail.rights, 'download')">
    <h3>{{ words.files }}</h3>
    <ul>
      <li v-for="file in detail.files" :key="file.id">
        <button :aria-disabled="busy" @click="save(file)">
          <bdi>{{ visible(file.name) }}</bdi> · {{ file.signed ? words.signed : words.working }}
        </button>
      </li>
    </ul>
    </template>
    <template v-if="allowed(detail.rights, 'history')">
    <h3>{{ words.history }}</h3>
    <button v-if="log?.version !== detail.version" @click="load(true)">{{ words.renew }}</button>
    <ul v-else>
      <li v-for="(event,i) in log?.events" :key="i">
        <time :datetime="event.at">{{ dates.format(new Date(event.at)) }} ({{ zone }})</time>
        <small>{{ event.at }}</small>
        <bdi>{{ visible(event.actor) }}</bdi> · <bdi>{{ visible(event.kind) }}</bdi>
      </li>
    </ul>
    </template>
  </template>
</template>

<style scoped>
button { min-height: 2.75rem; }
</style>
