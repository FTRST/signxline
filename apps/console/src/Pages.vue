<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, shallowRef, watch } from "vue";
import { imageWidth, scale } from "../../page-layout/index.ts";
import { LostSession, Refused, pages as load, type ImageQuery, type PageInfo, type PlacementInfo, type Snapshot } from "./api";
import { label } from "./display";
import { Pictures, plan, windowOf } from "./pages";
import { visible } from "./switch";

const props = defineProps<{ snapshot: Snapshot }>();
const emit = defineEmits<{ lost: []; stale: [] }>();
const count = new Intl.NumberFormat();
const inches = new Intl.NumberFormat(undefined, { minimumFractionDigits: 2, maximumFractionDigits: 2 });
const words = {
  title: "Pages", file: "File", page: "Page", field: "Go to a field", choose: "Choose a field", zoom: "Zoom", fit: "Fit the width",
  previous: "Previous page", next: "Next page", loading: "Loading the page…", retry: "Retry",
  waiting: "The pages are shown once the file is prepared.",
  failure: "Could not load the page.", impossible: "This page is too long or too narrow to be shown. Its fields are listed below.",
  shown: (page: number, of: number, name: string) => `Page ${count.format(page)} of ${count.format(of)} of ${name}`,
  size: (w: number, h: number) => `${inches.format(w / 72)} × ${inches.format(h / 72)} in`,
  fields: "Fields on this page", none: "No fields on this page.",
  at: (x: number, y: number) => `${inches.format(x / 72)} in from the left, ${inches.format(y / 72)} in from the top`,
  anchor: (text: string) => `Placed at the text “${text}”`, imported: "Made from the form in the file",
  missing: "Fields without a place",
  required: (text: string) => `The text “${text}” may be missing in the files. It is required.`,
  absent: (text: string) => `The text “${text}” is in none of the files. The field is left out.`,
  kinds: { signHere: "Signature", initialHere: "Initials", dateSigned: "Date signed", fullName: "Name", email: "Email",
    company: "Company", title: "Title", text: "Text", checkbox: "Checkbox", radio: "Option", list: "List", number: "Number",
    numerical: "Number", date: "Date", signerAttachment: "Attachment", note: "Note", approve: "Approve", decline: "Decline" },
};
const zooms = [50, 75, 100, 150, 200];

const chosen = ref<string>();
const number = ref(1);
const zoom = ref(0);
const room = ref(0);
const ratio = ref(window.devicePixelRatio || 1);
const list = shallowRef<PageInfo[]>([]);
const failed = ref(false);
const frame = ref<HTMLElement>();
const marked = ref<string>();
const pictures = new Pictures(refused);

const file = computed(() => props.snapshot.documents.find(d => d.id === chosen.value) ?? props.snapshot.documents[0]);
const ready = computed(() => file.value?.state === "ready");
const page = computed(() => list.value.find(p => p.number === number.value));
// At 100 % an inch is as long as in CSS, 96 pixels.
const factor = computed(() => !page.value ? 1 : zoom.value ? zoom.value / 100 * 96 / 72 : room.value / page.value.width);
const wanted = computed<ImageQuery[]>(() => {
  const { value: at } = page;
  if (!at || !file.value || !room.value) return [];
  const { id: documentId, revision } = file.value;
  return plan(list.value, at.number, imageWidth(at.width * factor.value, ratio.value))
    .map(p => ({ id: props.snapshot.id, documentId, revision, ...p }));
});
const picture = computed(() => wanted.value.length ? pictures.of(wanted.value[0]) : undefined);
const fields = computed(() => list.value.flatMap(p => p.placements.map(field => ({ page: p.number, field }))));

function refused(error: unknown) {
  if (error instanceof LostSession) emit("lost");
  // The file may have changed, or the envelope may be gone.
  else if (error instanceof Refused && error.final) emit("stale");
}

let request = new AbortController();
let source = "";
async function fetchWindow() {
  request.abort();
  const stop = request = new AbortController();
  failed.value = false;
  const at = file.value;
  const start = windowOf(number.value);
  // The sizes stay while only the fields on them can have changed.
  const from = JSON.stringify([at?.id, at?.revision, start]);
  if (from !== source || !ready.value) list.value = [];
  source = from;
  if (!at || !ready.value) return;
  try {
    const { pages } = await load({ id: props.snapshot.id, documentId: at.id, start }, stop.signal);
    if (!stop.signal.aborted) list.value = pages;
  } catch (error) {
    if (stop.signal.aborted) return;
    list.value = [];
    failed.value = true;
    refused(error);
  }
}
watch(() => [props.snapshot.revision, file.value?.id, file.value?.revision, file.value?.state, windowOf(number.value)].join(),
  fetchWindow, { immediate: true });
watch(() => file.value?.pages, most => { number.value = Math.max(1, Math.min(number.value, most ?? 1)); });
watch(wanted, now => pictures.want(now));

function open(id: string) {
  chosen.value = id;
  number.value = 1;
}
function go(to: number) {
  if (Number.isInteger(to) && to >= 1 && to <= (file.value?.pages ?? 0)) number.value = to;
}
function type(event: Event) {
  const input = event.target as HTMLInputElement;
  go(Number(input.value));
  input.value = String(number.value);
}
async function jump(id: string) {
  const target = fields.value.find(f => f.field.id === id);
  if (!target) return;
  marked.value = id;
  go(target.page);
  await nextTick();
  frame.value?.querySelector(".marked")?.scrollIntoView({ block: "center", inline: "center" });
}
function again() {
  if (failed.value) void fetchWindow();
  else if (wanted.value.length) pictures.retry(wanted.value[0]);
}

const person = (id: string) => visible(props.snapshot.people.find(p => p.id === id)?.name ?? id);
const kind = (of: string) => label(words.kinds, of);
const px = (n: number) => n + "px";
function place(field: PlacementInfo) {
  const { x, y, width, height } = scale(field.box, factor.value);
  return { left: px(x), top: px(y), width: px(width), height: px(height) };
}
function origin(field: PlacementInfo) {
  if (field.source === "imported") return words.imported;
  return field.source === "anchor" ? words.anchor(visible(field.query ?? "")) : "";
}

function measure() {
  room.value = frame.value?.clientWidth || 600;
  ratio.value = window.devicePixelRatio || 1;
}
let size: ResizeObserver | undefined;
onMounted(() => {
  measure();
  size = new ResizeObserver(measure);
  size.observe(frame.value!);
  // Zooming the browser changes the pixels, not always the frame.
  window.addEventListener("resize", measure);
});
onBeforeUnmount(() => {
  request.abort();
  size?.disconnect();
  window.removeEventListener("resize", measure);
  pictures.close();
});
</script>

<template>
  <section>
    <h3>{{ words.title }}</h3>
    <div class="tools">
      <label>{{ words.file }}
        <select name="file" :value="file?.id" @change="open(($event.target as HTMLSelectElement).value)">
          <option v-for="d in snapshot.documents" :key="d.id" :value="d.id">{{ visible(d.name) }}</option>
        </select>
      </label>
      <button type="button" :disabled="!ready || number <= 1" @click="go(number - 1)">{{ words.previous }}</button>
      <label>{{ words.page }}
        <input name="page" type="number" min="1" :max="file?.pages" :value="number" :disabled="!ready" @change="type" />
      </label>
      <button type="button" :disabled="!ready || number >= (file?.pages ?? 0)" @click="go(number + 1)">{{ words.next }}</button>
      <label>{{ words.zoom }}
        <select v-model.number="zoom" name="zoom">
          <option :value="0">{{ words.fit }}</option>
          <option v-for="z in zooms" :key="z" :value="z">{{ count.format(z) }} %</option>
        </select>
      </label>
      <label v-if="fields.length">{{ words.field }}
        <select name="field" value="" @change="jump(($event.target as HTMLSelectElement).value)">
          <option value="">{{ words.choose }}</option>
          <option v-for="{ page: on, field } in fields" :key="field.id" :value="field.id">
            {{ words.page }} {{ count.format(on) }}: {{ kind(field.kind) }}, {{ person(field.personId) }}
          </option>
        </select>
      </label>
    </div>
    <p v-if="file && !ready">{{ words.waiting }}</p>
    <p v-if="page && file" aria-live="polite">
      <bdi>{{ words.shown(number, file.pages, visible(file.name)) }}</bdi> · {{ words.size(page.width, page.height) }}
    </p>
    <p v-if="page && !page.widths.length" role="alert">{{ words.impossible }}</p>
    <p v-else-if="failed || picture?.failed" role="alert">
      {{ words.failure }} <button type="button" @click="again">{{ words.retry }}</button>
    </p>
    <p v-else-if="ready && !picture?.url" role="status">{{ words.loading }}</p>
    <div ref="frame" class="frame">
      <div v-if="page?.widths.length && file" class="sheet"
        :style="{ width: px(page.width * factor), height: px(page.height * factor) }">
        <img v-if="picture?.url" :src="picture.url" :alt="words.shown(number, file.pages, visible(file.name))" />
        <div v-for="field in page.placements" :key="field.id" aria-hidden="true" class="field"
          :class="{ marked: field.id === marked, derived: field.source !== 'ordinary' }" :style="place(field)">
          {{ kind(field.kind) }}
        </div>
      </div>
    </div>
    <template v-if="page">
      <h4>{{ words.fields }}</h4>
      <p v-if="!page.placements.length">{{ words.none }}</p>
      <ul>
        <li v-for="field in page.placements" :key="field.id">
          {{ kind(field.kind) }} · <bdi>{{ person(field.personId) }}</bdi> · <bdi>{{ visible(field.label) }}</bdi> ·
          {{ words.at(field.box.x, field.box.y) }}
          <span v-if="origin(field)"> · <bdi>{{ origin(field) }}</bdi></span>
        </li>
      </ul>
    </template>
    <template v-if="snapshot.missing.length">
      <h4>{{ words.missing }}</h4>
      <ul>
        <li v-for="source in snapshot.missing" :key="source.id">
          {{ kind(source.kind) }} · <bdi>{{ person(source.personId) }}</bdi> ·
          <bdi>{{ (source.required ? words.required : words.absent)(visible(source.query)) }}</bdi>
        </li>
      </ul>
    </template>
  </section>
</template>

<style scoped>
.tools { display: flex; flex-wrap: wrap; gap: 0.75rem; align-items: end; }
.frame { overflow: auto; max-height: 85vh; }
.sheet { position: relative; outline: 1px solid; background: #fff; }
.sheet img { display: block; width: 100%; height: 100%; }
/* The page is white in either colour scheme. */
.field { position: absolute; box-sizing: border-box; overflow: hidden; border: 2px solid #1a4fa3; color: #1a4fa3;
  background: #1a4fa31a; font-size: 0.75rem; line-height: 1; }
.derived { border-style: dashed; }
.marked { border-width: 4px; }
</style>
