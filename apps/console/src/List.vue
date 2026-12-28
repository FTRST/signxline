<script setup lang="ts">
import { dates, zone, label, localInstant } from "./display";
import Progress from "./Progress.vue";
import New from "./New.vue";
import { nextTick, onMounted, ref } from "vue";
import { browse, folders, LostSession, type Listing, type ListQuery } from "./api";
import { en } from "./strings";
import { creation, opened } from "./queue";
import { reveal, visible } from "./switch";

const props = defineProps<{ canCreate?: boolean; start?: string; returns?: boolean }>();
const creating = ref(!!creation.value);
const words = { create: "New" };
const emit = defineEmits<{ lost: []; left: [] }>();
// A draft that was open when the tab was hidden opens again.
const selected = ref(opened() ?? props.start);
const rows = ref<HTMLElement>();
async function back(saved: boolean) {
  const id = selected.value;
  if (id === props.start) {
    emit("left");
    if (props.returns) return;
  }
  selected.value = undefined;
  if (saved || !listing.value) await load(query.value.offset);
  await nextTick();
  const index = listing.value?.rows.findIndex(row => row.id === id) ?? -1;
  reveal(rows.value?.querySelectorAll<HTMLElement>("h2 button")[index] ?? document.getElementById("main"));
}
const size = 50;
const listing = ref<Listing>();
const query = ref<ListQuery>({ offset: 0 });
const filters = ref<Omit<ListQuery, "offset">>({});
const names = ref<string[]>();
const expanded = ref(false);

const failed = ref(false);
const folderFailed = ref(false);
function failure(error: unknown, folder: boolean) {
  if (error instanceof LostSession) emit("lost");
  else if (folder) {
    expanded.value = false;
    folderFailed.value = true;
  } else failed.value = true;
}

async function toggle() {
  expanded.value = !expanded.value;
  if (expanded.value && !names.value) {
    folderFailed.value = false;
    try {
      names.value = (await folders()).names;
    } catch (error) {
      failure(error, true);
    }
  }
}

async function load(offset: number, selection = query.value) {
  failed.value = false;
  listing.value = undefined;
  query.value = { ...selection, offset };
  try {
    const result = await browse(query.value);
    if (!selected.value) listing.value = result;
  } catch (error) {
    failure(error, false);
  }
}

// The button goes away, and the focus would go with it.
function again() {
  reveal(document.getElementById("main"));
  void load(query.value.offset);
}

function apply(clear = false) {
  if (clear) filters.value = {};
  void load(0, { ...filters.value, offset: 0 });
}

onMounted(() => load(0));
</script>

<template>
  <Progress v-if="selected" :id="selected" @unavailable="listing = undefined" @back="back" @lost="emit('lost')" />
  <New v-if="creating" @lost="emit('lost')" @back="creating = false; back(true)" @open="id => { creating = false; listing = undefined; selected = id; }" />
  <div v-show="!selected && !creating">
    <button v-if="canCreate" @click="creating = true">{{ words.create }}</button>
    <div class="controls">
      <button :aria-expanded="expanded" :disabled="expanded && !names" @click="toggle">{{ en.filters }}</button>
      <button :disabled="!listing && !failed" @click="load(query.offset)">{{ en.refresh }}</button>
    </div>
    <div v-if="folderFailed" role="alert">{{ en.folderError }} <button @click="toggle">{{ en.retryLoad }}</button></div>
    <div v-if="failed" role="alert">{{ en.listError }} <button @click="again">{{ en.retryLoad }}</button></div>
    <form v-if="expanded && names" class="controls" @submit.prevent="apply()">
      <label>{{ en.folder }}
        <select v-model="filters.folder" name="folder">
          <option :value="undefined">{{ en.all }}</option>
          <option v-for="name in names" :key="name" :value="name">{{ label(en.folders, name) }}</option>
        </select>
      </label>
      <label>{{ en.status }}
        <select v-model="filters.status" name="status">
          <option :value="undefined">{{ en.all }}</option>
          <option v-for="(text, key) in en.statuses" :key="key" :value="key">{{ text }}</option>
        </select>
      </label>
      <label>{{ en.from }}<input v-model="filters.from" name="from" type="date" /></label>
      <label>{{ en.to }}<input v-model="filters.to" name="to" type="date" /></label>
      <button :disabled="!listing && !failed">{{ en.apply }}</button>
      <button type="button" :disabled="!listing && !failed" @click="apply(true)">{{ en.clear }}</button>
    </form>
    <div v-if="!failed" role="status">
      <p v-if="!listing">{{ en.loading }}</p>
      <p v-else-if="!listing.rows.length">{{ en.empty }}</p>
      <p v-else>{{ en.count(query.offset / size + 1, listing.total) }}</p>
    </div>
    <ul v-if="listing?.rows.length" ref="rows">
      <li v-for="row in listing.rows" :key="row.id">
        <h2><button @click="selected = row.id"><bdi>{{ visible(row.subject) || en.untitled }}</bdi></button></h2>
        <dl>
          <dt>{{ en.owner }}</dt><dd><bdi>{{ visible(row.owner) }}</bdi></dd>
          <dt>{{ en.status }}</dt><dd><bdi>{{ label(en.statuses, row.status) }}</bdi></dd>
          <dt>{{ en.nextPeople }}</dt>
          <dd>
            <div v-for="(person, index) in row.nextPeople" :key="index"><bdi>{{ visible(person) }}</bdi></div>
            <span v-if="!row.nextPeople.length">{{ en.none }}</span>
          </dd>
          <template v-if="row.purgeAt">
            <dt>{{ en.purge }}</dt><dd><time :datetime="row.purgeAt">{{ localInstant(row.purgeAt, zone) }}</time></dd>
          </template>
          <dt>{{ en.changed }}</dt>
          <dd>
            <time :datetime="row.changedAt">{{ dates.format(new Date(row.changedAt)) }} ({{ zone }})</time>
            <small>{{ row.changedAt }}</small>
          </dd>
        </dl>
      </li>
    </ul>
    <div class="controls">
      <button :disabled="!listing || !query.offset" @click="load(query.offset - size)">{{ en.previous }}</button>
      <button :disabled="!listing || query.offset + size >= listing.total" @click="load(query.offset + size)">{{ en.next }}</button>
    </div>
  </div>
</template>

<style scoped>
.controls { display: flex; gap: .75rem; flex-wrap: wrap; align-items: end; margin-block: 1rem; }
label { display: grid; min-width: 0; }
small { display: block; }
</style>
