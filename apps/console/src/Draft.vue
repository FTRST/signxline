<script setup lang="ts">
import { computed, watch } from "vue";
import { LostSession, type Edit } from "./api";
import Conflict from "./Conflict.vue";
import { enqueue, flush, local, valid, type Work } from "./queue";
import { labels } from "./strings";
import { visible } from "./switch";

const props = defineProps<{ work: Work }>();
const emit = defineEmits<{ lost: []; discarded: []; resolved: [] }>();
const words = {
  preparation: { waiting: "Waiting", ready: "Ready", failed: "Failed" },
  title: "Email", save: "Save", retry: "Try again",
  long: "The message can have at most 10,000 characters.",
  failure: "Your changes are not saved. They are kept on this page only.",
  states: { saved: "Saved", unsaved: "Unsaved changes", saving: "Saving…", failed: "Not saved",
    conflict: "Not saved. Your decision is needed." },
};
const tooLong = computed(() => !valid({ op: "setMessage", value: local(props.work, "setMessage") }));

watch(() => props.work.halted, (now, before) => { if (before && !now) emit("resolved"); });

function edit(op: Edit["op"], event: Event) {
  enqueue(props.work.id, [{ op, value: (event.target as HTMLInputElement).value }]);
}
function store() {
  flush(props.work.id).catch(error => { if (error instanceof LostSession) emit("lost"); });
}
</script>

<template>
  <Conflict v-if="work.halted" :work="work" @lost="emit('lost')" @discarded="emit('discarded')" @retry="store" />
  <form v-else @submit.prevent="store">
    <p v-for="file in work.base?.documents" :key="file.id">
      <bdi>{{ visible(file.name) }}</bdi> · {{ words.preparation[file.state] }}
      <span v-if="file.error">{{ visible(file.error) }} {{ visible(file.remedy ?? "") }}</span>
    </p>
    <h3>{{ words.title }}</h3>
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
    <p role="status">{{ words.states[work.state] }}</p>
    <p v-if="work.state === 'failed'" role="alert">{{ words.failure }}</p>
    <button :disabled="work.state === 'saving' || work.state === 'saved'">
      {{ work.state === "failed" ? words.retry : words.save }}
    </button>
  </form>
</template>

<style scoped>
label { display: grid; margin-block: 1rem; }
textarea { font: inherit; max-width: 100%; box-sizing: border-box; }
</style>
