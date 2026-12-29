<script setup lang="ts">
import { disabledField } from "./strings";
import { allowed } from "./rights";
import { computed, nextTick, ref } from "vue";
import { affected, LostSession, prepare, type DocumentInfo, type Edit } from "./api";
import { attach, detach, enqueue, flush, ready, send, track, type Work } from "./queue";
import { reveal, visible } from "./switch";

const props = defineProps<{ work: Work }>();
const emit = defineEmits<{ lost: [] }>();
const count = new Intl.NumberFormat();
const words = {
  title: "Files", none: "This draft has no files yet.", add: "Add a file",
  states: { waiting: "Waiting", ready: "Ready", failed: "Failed" },
  remedies: { retry: "This file could not be prepared yet.", replace: "Check the file and replace it with a valid one." },
  again: "Prepare again", unprepared: "Could not start the preparation. Try again.",
  up: (name: string) => `Move ${name} up`, down: (name: string) => `Move ${name} down`,
  replace: (name: string) => `Replace ${name}`, remove: (name: string) => `Remove ${name}`,
  kept: "This file can't be replaced or removed here, because fields depend on it that were made from its text, its form or a rule:",
  removing: (name: string) => `Remove ${name} from this draft?`,
  replacing: (name: string) => `Replace ${name} with another file.`,
  fields: (n: number) => n === 1 ? "1 field on it is deleted:" : `${count.format(n)} fields on it are deleted:`,
  nothing: "It has no fields.", confirm: "Remove the file", choose: "New file", cancel: "Cancel",
  sending: "Adding the file:", failed: "This file was not added. Check that its type is accepted and that it isn't too large:",
  retry: "Try again", drop: "Don't add it",
};
const documents = computed(() => props.work.base?.documents ?? []);
const canUpload = computed(() => allowed(props.work.base?.rights ?? [], "files"));
const locked = computed(() => !ready(props.work));
const review = ref<{ file: DocumentInfo; action: "remove" | "replace"; ids: string[]; kept: boolean }>();
const panel = ref<HTMLElement>();
const list = ref<HTMLElement>();
const starting = ref(false);
const unprepared = ref(false);
const retryable = computed(() => documents.value.some(d => d.remedy === "retry"));

function guard(work: Promise<unknown>) {
  return work.catch(error => {
    if (error instanceof LostSession) emit("lost");
    else throw error;
  });
}
function save(edit: Edit) {
  enqueue(props.work.id, [edit]);
  return guard(flush(props.work.id));
}
async function move(index: number, by: number) {
  const ids = documents.value.map(d => d.id);
  const [id] = ids.splice(index, 1);
  ids.splice(index + by, 0, id);
  await save({ op: "orderFiles", ids });
}
async function ask(file: DocumentInfo, action: "remove" | "replace") {
  const rows = props.work.base?.dependencies ?? [];
  review.value = { file, action, ids: affected(file.id, rows),
    kept: rows.some(row => row.parent === file.id && row.protected) };
  await nextTick();
  reveal(panel.value);
}
async function close() {
  review.value = undefined;
  await nextTick();
  reveal(list.value);
}
async function remove() {
  const { file, ids } = review.value!;
  await close();
  await save({ op: "removeFile", id: file.id, deleteIds: ids });
}
async function choose(event: Event) {
  const input = event.target as HTMLInputElement;
  const file = input.files?.[0];
  const old = review.value;
  if (!file) return;
  input.value = "";
  if (old) await close();
  await guard(attach(props.work.id, file, old && { id: old.file.id, revision: old.file.source ?? old.file.revision, deleteIds: old.ids }));
}
async function again() {
  starting.value = true;
  unprepared.value = false;
  try {
    track(await prepare(props.work));
  } catch (error) {
    if (error instanceof LostSession) emit("lost");
    else unprepared.value = true;
  } finally {
    starting.value = false;
  }
}
</script>

<template>
  <section>
    <h3 ref="list" tabindex="-1">{{ words.title }}</h3>
    <p v-if="!documents.length">{{ words.none }}</p>
    <ol>
      <li v-for="(file, index) in documents" :id="`file-${file.id}`" :key="file.id" tabindex="-1">
        <p>
          <bdi>{{ visible(file.name) }}</bdi> · {{ words.states[file.state] }}
          <span v-if="file.error">{{ file.error === "ACCOUNT_LACKS_PERMISSIONS" ? disabledField : visible(file.error) }}</span>
          {{ file.remedy && file.state === "failed" ? words.remedies[file.remedy] : "" }}
        </p>
        <button type="button" :disabled="locked || !index" @click="move(index, -1)">{{ words.up(visible(file.name)) }}</button>
        <button type="button" :disabled="locked || index === documents.length - 1" @click="move(index, 1)">{{ words.down(visible(file.name)) }}</button>
        <button v-if="canUpload && (allowed(work.base?.rights ?? [], 'delete') || !work.base?.dependencies.some(row => row.parent === file.id))" type="button" :disabled="locked" @click="ask(file, 'replace')">{{ words.replace(visible(file.name)) }}</button>
        <button v-if="allowed(work.base?.rights ?? [], 'delete') || !work.base?.dependencies.some(row => row.parent === file.id)" type="button" :disabled="locked" @click="ask(file, 'remove')">{{ words.remove(visible(file.name)) }}</button>
      </li>
    </ol>
    <div v-if="review" ref="panel" role="group" tabindex="-1" aria-labelledby="review">
      <p id="review">{{ review.kept ? words.kept
        : review.action === "remove" ? words.removing(visible(review.file.name)) : words.replacing(visible(review.file.name)) }}</p>
      <p v-if="!review.kept">{{ review.ids.length ? words.fields(review.ids.length) : words.nothing }}</p>
      <ul><li v-for="id in review.ids" :key="id">{{ id }}</li></ul>
      <template v-if="!review.kept">
        <button v-if="review.action === 'remove'" type="button" :disabled="locked" @click="remove">{{ words.confirm }}</button>
        <label v-else-if="canUpload">{{ words.choose }} <input type="file" name="replacement" :disabled="locked" @change="choose" /></label>
      </template>
      <button type="button" @click="close">{{ words.cancel }}</button>
    </div>
    <button v-if="retryable" type="button" :disabled="starting" @click="again">{{ words.again }}</button>
    <p v-if="unprepared" role="alert">{{ words.unprepared }}</p>
    <p v-if="work.fileChanged" role="alert">The file has changed. Check it and replace it again.</p>
    <p v-if="work.upload" :role="work.upload.failed ? 'alert' : 'status'">
      {{ work.upload.failed ? words.failed : words.sending }} <bdi>{{ visible(work.upload.file.name) }}</bdi>
    </p>
    <template v-if="work.upload?.failed">
      <button v-if="canUpload" type="button" @click="guard(send(work.id))">{{ words.retry }}</button>
      <button type="button" @click="detach(work.id)">{{ words.drop }}</button>
    </template>
    <label v-if="!review && canUpload">{{ words.add }} <input type="file" name="addition" :disabled="locked" @change="choose" /></label>
  </section>
</template>
