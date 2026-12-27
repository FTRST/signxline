<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from "vue";
import { LostSession, download, history, snapshot, type FileInfo, type History, type Snapshot, type Turn } from "./api";
import { dates, zone, label } from "./display";
import { en } from "./strings";
import { visible } from "./switch";

const props = defineProps<{ id: string }>();
const emit = defineEmits<{ back: []; lost: [] }>();
const words = {
  back: "Back to envelopes", turns: "Routing", history: "History", files: "Files",
  signed: "Signed", working: "Working copy", message: "Message",
  order: (n: number) => `Order ${new Intl.NumberFormat().format(n)}`,
  failure: "Could not load the requested data.", retry: "Retry",
  states: { active: "Acting now", waiting: "Waiting for an earlier turn", held: "On hold",
    skipped: "Skipped", done: "Done", declined: "Declined", stopped: "Stopped", pending: "Not sent" },
  completion: { pending: "Completion pending", retrying: "Retrying completion",
    operator: "Operator intervention needed", completed: "Completion finished", none: "" },
};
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
function failed(error: unknown, again: () => Promise<void>) {
  if (error instanceof LostSession) emit("lost");
  else retry.value = again;
}

async function load() {
  retry.value = undefined;
  detail.value = undefined;
  try {
    for (let attempt = 0; active && attempt < 3; attempt++) {
      const [data, events] = await Promise.all([snapshot(props), history(props)]);
      if (data.version !== events.version) continue;
      log.value = events;
      detail.value = data;
      return;
    }
    retry.value = load;
  } catch (error) {
    failed(error, load);
  }
}

let active = true;
async function save(file: FileInfo) {
  retry.value = undefined;
  busy.value = true;
  try {
    const blob = await download({ id: props.id, file: file.id });
    if (!active) return;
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
  heading.value?.focus();
  void load();
});
onUnmounted(() => { active = false; });
</script>

<template>
  <button @click="emit('back')">{{ words.back }}</button>
  <button :disabled="!detail || busy" @click="load">{{ en.refresh }}</button>
  <p v-if="retry" role="alert">{{ words.failure }} <button @click="retry()">{{ words.retry }}</button></p>
  <h2 ref="heading" tabindex="-1"><bdi>{{ detail ? visible(detail.subject) || en.untitled : retry ? "" : en.loading }}</bdi></h2>
  <p role="status">{{ detail ? label(words.completion, detail.completion) : retry ? "" : en.loading }}</p>
  <template v-if="detail">
    <dl>
      <dt>{{ en.owner }}</dt><dd><bdi>{{ visible(detail.owner) }}</bdi></dd>
      <dt>{{ en.status }}</dt><dd>{{ label(en.statuses, detail.status) }}</dd>
      <dt>{{ words.message }}</dt><dd><bdi>{{ visible(detail.message) }}</bdi></dd>
    </dl>
    <h3>{{ words.turns }}</h3>
    <section v-for="[order, people] in groups" :key="order">
      <h4>{{ words.order(order) }}</h4>
      <p v-for="(person,i) in people" :key="i"><bdi>{{ visible(person.name) }}</bdi> · {{ label(words.states, person.state) }}</p>
    </section>
    <h3>{{ words.files }}</h3>
    <ul>
      <li v-for="file in detail.files" :key="file.id">
        <button :disabled="busy" @click="save(file)">
          <bdi>{{ visible(file.name) }}</bdi> · {{ file.signed ? words.signed : words.working }}
        </button>
      </li>
    </ul>
    <h3>{{ words.history }}</h3>
    <ul>
      <li v-for="(event,i) in log?.events" :key="i">
        <time :datetime="event.at">{{ dates.format(new Date(event.at)) }} ({{ zone }})</time>
        <small>{{ event.at }}</small>
        <bdi>{{ visible(event.actor) }}</bdi> · <bdi>{{ visible(event.kind) }}</bdi>
      </li>
    </ul>
  </template>
</template>
