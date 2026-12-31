<script setup lang="ts">
import { allowed } from "./rights";
import { computed, nextTick, ref, watch } from "vue";
import { LostSession, type Problem, type Snapshot, type TextOp } from "./api";
import Conflict from "./Conflict.vue";
import Documents from "./Documents.vue";
import Notices from "./Notices.vue";
import Pages from "./Pages.vue";
import People from "./People.vue";
import Review from "./Review.vue";
import { discard, enqueue, flush, local, valid, type as forget, type Work } from "./queue";
import { labels } from "./strings";
import { reveal, visible } from "./switch";

const props = defineProps<{ work: Work }>();
const emit = defineEmits<{ unavailable: []; lost: []; discarded: []; resolved: []; stale: []; sent: [snapshot: Snapshot] }>();
const words = {
  title: "Email", save: "Save", retry: "Try again", discard: "Discard my changes", review: "Review before sending",
  long: "The message can have at most 10,000 characters.",
  failure: "Your changes are not saved. They are kept on this page only.",
  states: { saved: "Saved", unsaved: "Unsaved changes", saving: "Saving…", failed: "Not saved",
    conflict: "Not saved. Your decision is needed." },
};
const removed = computed(() => Object.values(props.work.settings ?? {})
  .filter(edit => !props.work.base?.fields.some(f => f.id === edit.id)));
const tooLong = computed(() => !valid({ op: "setMessage", value: local(props.work, "setMessage") }));

// An action with an unknown outcome is settled first.
const reviewing = ref(!!props.work.action);
const opener = ref<HTMLElement>();
const pages = ref<InstanceType<typeof Pages>>();
async function close() {
  reviewing.value = false;
  await nextTick();
  reveal(opener.value);
}
async function show({ target, path }: Problem) {
  await close();
  if (target === "file" || target === "person" || target === "text") reveal(document.getElementById(`${target}-${path}`));
  else await pages.value?.show(path);
}
watch(() => props.work.halted, (now, before) => { if (before && !now) emit("resolved"); });

function edit(op: TextOp, event: Event) {
  enqueue(props.work.id, [{ op, value: (event.target as HTMLInputElement).value }]);
}
function drop() {
  discard(props.work.id);
  emit("discarded");
}
function store() {
  flush(props.work.id).catch(error => { if (error instanceof LostSession) emit("lost"); });
}
</script>

<template>
  <Conflict v-if="work.halted" :work="work" @lost="emit('lost')" @discarded="emit('discarded')" @retry="store" />
  <template v-else>
  <Review v-if="reviewing" :work="work" @close="close" @show="show" @lost="emit('lost')" @unavailable="emit('unavailable')" @stale="emit('stale')" @sent="emit('sent', $event)" />
  <div v-show="!reviewing">
  <Documents v-if="work.base && (allowed(work.base.rights, 'files') || allowed(work.base.rights, 'organize'))" :work="work" @lost="emit('lost')" />
  <People v-if="work.base && allowed(work.base.rights, 'people')" :work="work" @lost="emit('lost')" />
  <Pages v-if="work.base?.documents.length" ref="pages" :snapshot="work.base" :work="work" @lost="emit('lost')" @unavailable="emit('unavailable')" @stale="emit('stale')" />
  <p v-for="edit in removed" :key="edit.id" role="alert">
    The field “<bdi>{{ visible(edit.label) }}</bdi>” is gone. Its settings can't be applied.
    <button type="button" @click="forget(work, edit.id)">Discard these settings</button>
  </p>
  <Notices v-if="work.base && allowed(work.base.rights, 'notices')" :work="work" @store="store" />
  <form @submit.prevent="store">
    <template v-if="work.base && allowed(work.base.rights, 'messages')">
    <h3>{{ words.title }}</h3>
    <template v-if="work.base.brands?.length || work.base.brand">
      <label for="draft-brand">{{ labels.setBrand }}</label>
      <select id="draft-brand" :disabled="work.base.brandLock" :value="local(work, 'setBrand')"
        @change="edit('setBrand', $event); store()">
        <option v-if="!work.base.brand" value="" :disabled="!!local(work, 'setBrand')">None (signxline)</option>
        <option v-for="b in work.base.brands" :key="b.id" :value="b.id">{{ visible(b.name) }}</option>
      </select>
      <p v-if="work.base.brandLock">This brand is locked.</p>
    </template>
    <label>{{ labels.setSubject }}
      <input name="subject" autocomplete="off" :value="local(work, 'setSubject')"
        @input="edit('setSubject', $event)" @blur="store" />
    </label>
    <label>{{ labels.setMessage }}
      <textarea name="message" rows="6" :value="local(work, 'setMessage')" :aria-invalid="tooLong"
        :aria-describedby="tooLong ? 'message-error' : undefined"
        @input="edit('setMessage', $event)" @blur="store" />
    </label>
    <p v-if="tooLong" id="message-error" role="alert">{{ words.long }}</p>
    </template>
    <p role="status">{{ words.states[work.refused && work.state === "saved" ? "failed" : work.state] }}</p>
    <p v-if="work.state === 'failed'" role="alert">{{ words.failure }}</p>
    <button :disabled="work.state === 'saving' || work.state === 'saved'">
      {{ work.state === "failed" ? words.retry : words.save }}
    </button>
    <button v-if="work.state === 'failed'" type="button" @click="drop">{{ words.discard }}</button>
  </form>
  <button v-if="work.base && allowed(work.base.rights, 'send')" ref="opener" type="button" @click="reviewing = true">{{ words.review }}</button>
  <slot />
  </div>
  </template>
</template>

<style scoped>
label { display: grid; margin-block: 1rem; }
textarea { font: inherit; max-width: 100%; box-sizing: border-box; }
</style>
