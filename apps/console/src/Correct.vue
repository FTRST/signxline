<script setup lang="ts">
import { computed, nextTick, onMounted, ref, watch } from "vue";
import type { Correction, Problem, Proposal, Snapshot } from "./api";
import { differences } from "./actions";
import type { Work } from "./queue";
import Review from "./Review.vue";
import { reveal, visible } from "./switch";
import { en } from "./strings";

const props = defineProps<{ mode: "correct" | "resend" | "void"; work: Work }>();
const emit = defineEmits<{ cancel: []; sent: [snapshot: Snapshot]; lost: []; unavailable: []; stale: [] }>();
const words = {
  correct: "Correct recipients", void: "Void envelope", reason: "Reason",
  automatic: "Newly active recipients and active recipients with changed addresses get invitations automatically. You can't turn these off. People signing in an application get no invitation.",
  changed: "Somebody else has corrected recipients meanwhile. Check the values below.",
  lost: "Has already opened or finished it. Your correction was dropped:",
  name: "Name", address: "Address", turn: "Turn", fixed: "Fixed",
  before: "Before", after: "After", cancel: "Cancel", review: "Review", resend: "Review and resend",
};
const heading = ref<HTMLElement>();
const before = computed(() => props.work.base!.people);
const row = ({ id, name, email, order }: Correction): Correction => ({ id, name, email, order });
const rows = ref<Correction[]>(before.value.filter(p => !p.locked).map(row));
const changes = computed(() => differences(before.value, rows.value));
const reason = ref("");
const proposal = ref<Proposal | undefined>(props.mode === "resend" ? { action: "resend" } : undefined);
const original = (id: string) => before.value.find(p => p.id === id)!;
const changed = ref(false);
const lost = ref<string[]>([]);
// What somebody else changed is kept, unless it was changed here too. Who has acted meanwhile is fixed.
watch(before, (now, old) => {
  const mine = differences(old, rows.value);
  const was = (id: string) => old.find(p => p.id === id)!;
  const open = now.filter(p => !p.locked);
  lost.value = mine.filter(r => !open.some(p => p.id === r.id)).map(r => was(r.id).name);
  changed.value = differences(old, now.map(row)).length > 0;
  rows.value = open.map(p => {
    const typed = mine.find(r => r.id === p.id);
    if (!typed) return row(p);
    const own = (["name", "email", "order"] as const).filter(k => typed[k] !== was(p.id)[k]);
    return { ...row(p), ...Object.fromEntries(own.map(k => [k, typed[k]])) };
  });
  if (proposal.value?.action !== "correct" || props.work.action) return;
  if (changes.value.length) proposal.value = { ...proposal.value, changes: changes.value };
  else void back();
});
function review(resend: boolean) {
  proposal.value = props.mode === "void" ? { action: "void", reason: reason.value }
    : { action: "correct", changes: changes.value, resend };
}
async function show(problem: Problem) {
  await back();
  reveal(document.getElementById("correction-" + problem.path));
}
async function back() {
  if (props.mode === "resend") return emit("cancel");
  proposal.value = undefined;
  await nextTick();
  reveal(heading.value);
}
onMounted(() => { if (!proposal.value) reveal(heading.value); });
</script>

<template>
  <section>
    <h3 v-if="!proposal" ref="heading" tabindex="-1">{{ mode === "correct" ? words.correct : words.void }}</h3>
    <template v-if="mode === 'correct'">
      <p>{{ words.automatic }}</p>
      <p v-if="changed" role="alert">{{ words.changed }}</p>
      <p v-for="name in lost" :key="name" role="alert">{{ words.lost }} <bdi>{{ visible(name) }}</bdi></p>
      <p v-for="row in changes" :key="row.id">
        {{ words.before }} <bdi>{{ visible(original(row.id).name) }} · {{ visible(original(row.id).email) }} · {{ words.turn }} {{ original(row.id).order }}</bdi>
        → {{ words.after }} <bdi>{{ visible(row.name) }} · {{ visible(row.email) }} · {{ words.turn }} {{ row.order }}</bdi>
      </p>
    </template>
    <p v-if="mode === 'void'">{{ en.stop }} <bdi v-if="proposal">{{ visible(reason) }}</bdi></p>
    <Review v-if="proposal" :work="work" :proposal="proposal" @close="back" @show="show"
      @sent="emit('sent', $event)" @lost="emit('lost')" @unavailable="emit('unavailable')" @stale="emit('stale')" />
    <form v-else @submit.prevent="review(($event as SubmitEvent).submitter?.getAttribute('value') === 'resend')">
      <label v-if="mode === 'void'">{{ words.reason }} <textarea v-model="reason" required /></label>
      <template v-else>
        <p v-for="p in before.filter(p => p.locked)" :key="p.id">{{ words.fixed }} · <bdi>{{ visible(p.name) }} · {{ visible(p.email) }}</bdi> · {{ words.turn }} {{ p.order }}</p>
        <fieldset v-for="row in rows" :key="row.id" :id="'correction-' + row.id" tabindex="-1">
          <legend><bdi>{{ visible(original(row.id).name) }}</bdi></legend>
          <label>{{ words.name }} <input v-model="row.name" required /></label>
          <label>{{ words.address }} <input v-model="row.email" type="email" required /></label>
          <label>{{ words.turn }} <input v-model.number="row.order" type="number" min="1" required /></label>
        </fieldset>
      </template>
      <button type="button" @click="emit('cancel')">{{ words.cancel }}</button>
      <button :disabled="mode === 'void' ? !reason.trim() : !changes.length">{{ words.review }}</button>
      <button v-if="mode === 'correct'" :disabled="!changes.length" value="resend">{{ words.resend }}</button>
    </form>
  </section>
</template>

<style scoped>
section, fieldset { min-width: 0; overflow-wrap: anywhere; }
label { display: block; }
button, input, textarea { min-height: 2.75rem; max-width: 100%; box-sizing: border-box; }
</style>
