<script setup lang="ts">
import { allowed } from "./rights";
import { computed, nextTick, onBeforeUnmount, onMounted, ref, shallowRef, watch } from "vue";
import { imageWidth, scale, type Box } from "../../page-layout/index.ts";
import { LostSession, Refused, pages as load, type FieldInfo, type ImageQuery, type Edit, type PageInfo, type PropertiesEdit, type Snapshot, type Spot } from "./api";
import { label } from "./display";
import FieldList from "./FieldList.vue";
import { centred, commitBox, dragged, pointOn, stepped, type Point } from "./gesture";
import { Pictures, plan, windowOf } from "./pages";
import Properties from "./Properties.vue";
import { beside, groupOf, overlaps } from "./properties";
import { enqueue, fields as edited, flush, placeable, type as keep, type Work } from "./queue";
import { kinds, place as where } from "./strings";
import { reveal, visible } from "./switch";

const props = defineProps<{ snapshot: Snapshot; work?: Work }>();
const emit = defineEmits<{ unavailable: []; lost: []; stale: [] }>();
const count = new Intl.NumberFormat();
const words = {
  title: "Pages", file: "File", page: "Page", zoom: "Zoom", fit: "Fit the width",
  previous: "Previous page", next: "Next page", loading: "Loading the page…", retry: "Retry",
  waiting: "The pages are shown once the file is prepared.",
  failure: "Could not load the page.", impossible: "This page is too long or too narrow to be shown. Its fields are listed below.",
  shown: (page: number, of: number, name: string) => `Page ${count.format(page)} of ${count.format(of)} of ${name}`,
  add: "Add a field", person: "For", type: "Type", drag: "Drag onto the page, or press and then choose a place on it",
  centre: "Add in the middle of the page", armed: "Now choose a place on the page. Escape cancels.",
  nobody: "Add somebody who signs, then you can place fields.",
  outside: "The field doesn't fit on the page there. Nothing was changed.",
  refused: "The server didn't accept that. Nothing was changed.", full: "There is no room for a copy on this page.",
  copied: "Copied.", deleted: "Deleted.", applied: "Settings applied.",
  placed: (kind: string, at: string) => `${kind}: ${at}`, cancelled: "Cancelled. Nothing was changed.",
  move: "Move this field", resize: "Change the size of this field",
  missing: "Fields without a place",
  required: (text: string) => `Preparation failed because a required text was missing. It may be “${text}”.`,
  absent: (text: string) => `The text “${text}” is in none of the files. The field is left out.`,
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
const sheet = ref<HTMLElement>();
const heading = ref<HTMLElement>();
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
const fields = computed(() => (props.work ? edited(props.work) : props.snapshot.fields).filter(f => f.documentId === file.value?.id));
const covered = computed(() => overlaps(fields.value));
const here = computed(() => fields.value.filter(f => f.page === number.value));

function refused(error: unknown) {
  if (error instanceof LostSession) emit("lost");
  else if (error instanceof Refused && error.code === "ENVELOPE_DOES_NOT_EXIST") emit("unavailable");
  else if (error instanceof Refused && error.final) emit("stale");
}

let request = new AbortController();
async function fetchWindow() {
  request.abort();
  const stop = request = new AbortController();
  failed.value = false;
  const at = file.value;
  const start = windowOf(number.value);
  list.value = [];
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
watch(() => [file.value?.id, file.value?.revision, file.value?.state, windowOf(number.value)].join(),
  fetchWindow, { immediate: true });
watch(() => [file.value?.id, number.value], () => { drag.value = undefined; });
watch(() => file.value?.pages, most => { number.value = Math.max(1, Math.min(number.value, most ?? 1)); });
watch(wanted, now => pictures.want(now));

function open(id: string) {
  chosen.value = id;
  number.value = 1;
  marked.value = undefined;
}
function go(to: number) {
  if (Number.isInteger(to) && to >= 1 && to <= (file.value?.pages ?? 0)) number.value = to;
}
function turn(event: Event) {
  const input = event.target as HTMLInputElement;
  go(Number(input.value));
  input.value = String(number.value);
}
async function select(id: string) {
  const target = fields.value.find(f => f.id === id);
  if (!target) return;
  marked.value = id;
  go(target.page);
  await nextTick();
  frame.value?.querySelector(".marked")?.scrollIntoView({ block: "nearest", inline: "nearest" });
}
/** Goes to a field in any of the files. */
async function show(id: string) {
  const target = (props.work ? edited(props.work) : props.snapshot.fields).find(f => f.id === id);
  reveal(heading.value);
  if (!target) return;
  if (file.value?.id !== target.documentId) open(target.documentId);
  await nextTick();
  await select(id);
}
defineExpose({ show });
function again() {
  if (failed.value) void fetchWindow();
  else if (wanted.value.length) pictures.retry(wanted.value[0]);
}

const person = (id: string) => visible(props.snapshot.people.find(p => p.id === id)?.name ?? id);
const kind = (of: string) => label(kinds, of);
const px = (n: number) => n + "px";
function place(box: Box) {
  const { x, y, width, height } = scale(box, factor.value);
  return { left: px(x), top: px(y), width: px(width), height: px(height) };
}

// Editing. Each finished gesture is one edit and is saved at once.
const editable = computed(() => !!props.work && allowed(props.snapshot.rights, "place") && ready.value && placeable(props.work));
const signers = computed(() => props.snapshot.people.filter(p => p.eligible));
const chosenOwner = ref<string>();
const owner = computed(() => (signers.value.find(p => p.id === chosenOwner.value) ?? signers.value[0])?.id);
const type = ref("signHere");
const shape = (of: string) => props.snapshot.fieldTypes.find(t => t.type === of);
const said = ref("");
const armed = ref(false);
interface Drag { field?: FieldInfo; mode: "move" | "size"; type: string; start: Box; from: Point; box?: Box; moved: boolean }
const drag = ref<Drag>();

function commit(box: Box, spot: Omit<Spot, "box">, id?: string) {
  const target = list.value.find(p => p.number === spot.page);
  // The server knows the pages that aren't loaded.
  const whole = target ? commitBox(box, target) : box;
  if (!whole || !props.work || !editable.value) {
    said.value = words.outside;
    return;
  }
  const { type: t, ownerId, documentId, page: on } = spot;
  const edit: Edit = { op: "place", ...id && { id }, type: t, ownerId, documentId, page: on, box: whole };
  save(edit, !id);
  said.value = words.placed(kind(t), [where.page(on), where.at(whole.x, whole.y), where.size(whole.width, whole.height)].join(", "));
}
/** Saves an edit at once and marks the field that it makes. */
function save(edit: Edit, made = false) {
  const { work } = props;
  if (!work) return;
  const known = new Set(props.snapshot.fields.map(f => f.id));
  enqueue(work.id, [edit]);
  flush(work.id).then(saved => {
    if (work.refused) said.value = words.refused;
    if (made) marked.value = saved?.snapshot.fields.find(f => !known.has(f.id))?.id ?? marked.value;
  }, refused);
}
const current = computed(() => fields.value.find(f => f.id && f.id === marked.value && f.source === "ordinary"));
const locked = computed(() => props.snapshot.dependencies.some(d => d.protected && d.id === current.value?.id));
const typed = computed(() => Object.keys(props.work?.settings ?? {}));
function apply(edit: PropertiesEdit) {
  keep(props.work!, edit.id);
  save(edit);
  said.value = words.applied;
}
function duplicate() {
  const field = current.value!;
  const all = groupOf(field, fields.value).filter(f => f.page === field.page).map(f => f.box);
  const [x, y] = [Math.min(...all.map(b => b.x)), Math.min(...all.map(b => b.y))];
  const whole = { x, y, width: Math.max(...all.map(b => b.x + b.width)) - x, height: Math.max(...all.map(b => b.y + b.height)) - y };
  const to = page.value && beside(whole, page.value);
  if (!to) return void (said.value = words.full);
  save({ op: "duplicate", id: field.id, box: { ...field.box, x: field.box.x + to.x - x, y: field.box.y + to.y - y } }, true);
  said.value = words.copied;
}
function remove() {
  const { id } = current.value!;
  for (const f of groupOf(current.value!, fields.value)) keep(props.work!, f.id);
  save({ op: "delete", id });
  marked.value = undefined;
  said.value = words.deleted;
  reveal(heading.value);
}
function add(at: Point) {
  const size = shape(type.value);
  if (!size || !owner.value || !file.value) return;
  commit(centred(at, size), { type: type.value, ownerId: owner.value, documentId: file.value.id, page: number.value });
}
const middle = () => page.value && add({ x: page.value.width / 2, y: page.value.height / 2 });
function change(id: string, spot: Spot) {
  commit(spot.box, spot, id);
  if (spot.page !== number.value) go(spot.page);
}

const locate = (event: MouseEvent) => pointOn({ x: event.clientX, y: event.clientY }, sheet.value!.getBoundingClientRect(), page.value!);
function grab(event: PointerEvent, mode: "move" | "size", field?: FieldInfo) {
  const size = shape(type.value);
  if (event.button || !editable.value || !sheet.value || !page.value || (!field && (!size || !owner.value))) return;
  if (field && (field.source !== "ordinary" || !field.id)) return;
  const from = locate(event);
  if (field) marked.value = field.id;
  (event.currentTarget as HTMLElement).setPointerCapture?.(event.pointerId);
  drag.value = { field, mode, type: field?.type ?? type.value, start: field?.box ?? centred(from, size!), from, moved: false };
}
/** A finger scrolls the page. It moves a field by the handle. */
function press(event: PointerEvent, field: FieldInfo) {
  if (event.pointerType !== "touch") grab(event, "move", field);
}
function pull(event: PointerEvent) {
  const now = drag.value;
  if (!now) return;
  const size = shape(now.type);
  now.moved = true;
  now.box = dragged(now.start, now.mode, now.from, locate(event), size?.scaled ? size.height / size.width : undefined);
}
let dropped = false;
function drop(event: PointerEvent) {
  const now = drag.value;
  if (!now) return;
  if (now.moved) pull(event);
  drag.value = undefined;
  if (!now.moved || !now.box) return;
  dropped = true;
  setTimeout(() => { dropped = false; });
  if (now.field) return commit(now.box, now.field, now.field.id);
  const at = locate(event);
  if (at.x < 0 || at.y < 0 || at.x > page.value!.width || at.y > page.value!.height) said.value = words.cancelled;
  else add(at);
}
function cancel() {
  if (!drag.value && !armed.value) return;
  drag.value = undefined;
  armed.value = false;
  said.value = words.cancelled;
}
function arm() {
  // The click that ends a drag means nothing.
  if (dropped) return;
  armed.value = !armed.value;
  said.value = armed.value ? words.armed : "";
}
function tap(event: MouseEvent) {
  if (!armed.value) return;
  armed.value = false;
  add(locate(event));
}
function pick(field: FieldInfo) {
  if (!armed.value) marked.value = field.id;
}
function key(event: KeyboardEvent, field: FieldInfo) {
  const box = editable.value && field.source === "ordinary" && field.id ? stepped(field.box, event.key, event.shiftKey) : undefined;
  if (!box) return;
  event.preventDefault();
  marked.value = field.id;
  commit(box, field, field.id);
}
// A moved field can come elsewhere in the reading order, and its button with it.
watch(() => here.value.map(f => f.id).join(), async () => {
  const held = document.activeElement as HTMLElement | null;
  const mine = held?.classList.contains("field") && frame.value?.contains(held);
  await nextTick();
  if (mine && held!.isConnected && document.activeElement !== held) held!.focus({ preventScroll: true });
});
const boxOf = (field: FieldInfo) => drag.value?.field?.id === field.id && drag.value.box ? drag.value.box : field.shown ?? field.box;
const described = (field: FieldInfo) => `${kind(field.type)}, ${person(field.ownerId)}, ${where.at(field.box.x, field.box.y)}`;

function measure() {
  room.value = frame.value?.clientWidth || 600;
  ratio.value = window.devicePixelRatio || 1;
}
let size: ResizeObserver | undefined;
onMounted(() => {
  measure();
  // In the next frame: a change during the report would be one more to report.
  size = new ResizeObserver(() => requestAnimationFrame(measure));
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
  <section @keydown.esc="cancel">
    <h3 ref="heading" tabindex="-1">{{ words.title }}</h3>
    <div class="tools">
      <label>{{ words.file }}
        <select name="file" :value="file?.id" @change="open(($event.target as HTMLSelectElement).value)">
          <option v-for="d in snapshot.documents" :key="d.id" :value="d.id">{{ visible(d.name) }}</option>
        </select>
      </label>
      <button type="button" :disabled="!ready || number <= 1" @click="go(number - 1)">{{ words.previous }}</button>
      <label>{{ words.page }}
        <input name="page" type="number" min="1" :max="file?.pages" :value="number" :disabled="!ready" @change="turn" />
      </label>
      <button type="button" :disabled="!ready || number >= (file?.pages ?? 0)" @click="go(number + 1)">{{ words.next }}</button>
      <label>{{ words.zoom }}
        <select v-model.number="zoom" name="zoom">
          <option :value="0">{{ words.fit }}</option>
          <option v-for="z in zooms" :key="z" :value="z">{{ count.format(z) }} %</option>
        </select>
      </label>
    </div>
    <p v-if="file && !ready">{{ words.waiting }}</p>
    <div v-if="editable && page?.widths.length" class="tools" role="group" :aria-label="words.add">
      <p v-if="!signers.length">{{ words.nobody }}</p>
      <template v-else>
        <label>{{ words.person }}
          <select name="for" :value="owner" @change="chosenOwner = ($event.target as HTMLSelectElement).value">
            <option v-for="p in signers" :key="p.id" :value="p.id">{{ visible(p.name) }}</option>
          </select>
        </label>
        <label>{{ words.type }}
          <select v-model="type" name="type">
            <option v-for="t in snapshot.fieldTypes" :key="t.type" :value="t.type">{{ kind(t.type) }}</option>
          </select>
        </label>
        <button type="button" class="palette" :aria-pressed="armed" @click="arm" @pointerdown="grab($event, 'move')"
          @pointermove="pull" @pointerup="drop" @pointercancel="cancel">{{ words.drag }}</button>
        <button type="button" @click="middle">{{ words.centre }}</button>
      </template>
    </div>
    <p role="status">{{ said }}</p>
    <p v-if="page && file" aria-live="polite">
      <bdi>{{ words.shown(number, file.pages, visible(file.name)) }}</bdi> · {{ where.size(page.width, page.height) }}
    </p>
    <p v-if="page && !page.widths.length" role="alert">{{ words.impossible }}</p>
    <p v-else-if="failed || picture?.failed" role="alert">
      {{ words.failure }} <button type="button" @click="again">{{ words.retry }}</button>
    </p>
    <p v-else-if="ready && !picture?.url" role="status">{{ words.loading }}</p>
    <div ref="frame" class="frame" dir="ltr" tabindex="0" role="group" :aria-label="words.title">
      <div v-if="page?.widths.length && file" ref="sheet" class="sheet" :class="{ armed }" @click="tap"
        :style="{ width: px(page.width * factor), height: px(page.height * factor) }">
        <img v-if="picture?.url" :src="picture.url" :alt="words.shown(number, file.pages, visible(file.name))" />
        <template v-for="(field, i) in here" :key="field.id || i">
          <button type="button" class="field" :disabled="!field.id" :aria-label="described(field)" :aria-pressed="!!field.id && field.id === marked"
            :class="{ marked: !!field.id && field.id === marked, derived: field.source !== 'ordinary', covered: covered.has(field) }" :style="place(boxOf(field))"
            @click="pick(field)" @keydown="key($event, field)" @pointerdown="press($event, field)"
            @pointermove="pull" @pointerup="drop" @pointercancel="cancel">{{ kind(field.type) }}</button>
          <span v-if="editable && field.id && field.id === marked && field.source === 'ordinary'" class="handles"
            :style="{ left: place(boxOf(field)).left, top: `calc(${place(boxOf(field)).top} + ${place(boxOf(field)).height})` }">
            <button v-for="mode in field.type === 'radio' ? (['move'] as const) : (['move', 'size'] as const)" :key="mode" type="button"
              tabindex="-1" :aria-label="mode === 'move' ? words.move : words.resize" @pointerdown="grab($event, mode, field)"
              @pointermove="pull" @pointerup="drop" @pointercancel="cancel" @click.stop>{{ mode === "move" ? "✥" : "⤡" }}</button>
          </span>
        </template>
        <div v-if="drag && !drag.field && drag.box" class="field ghost" aria-hidden="true" :style="place(drag.box)">{{ kind(drag.type) }}</div>
      </div>
    </div>
    <FieldList v-if="ready && file" :fields="fields" :people="snapshot.people" :types="snapshot.fieldTypes" :selected="marked"
      :editable="editable" :pages="file.pages" :typed="typed" @select="select" @place="change" />
    <Properties v-if="ready && work && editable && current && allowed(snapshot.rights, 'properties')" :key="current.id" :field="current" :fields="fields" :people="signers" :locked="locked"
      :page="page && current.page === page.number ? page : undefined" :work="work" @apply="apply" @duplicate="duplicate" @remove="remove" />
    <template v-if="snapshot.missing.length">
      <h4>{{ words.missing }}</h4>
      <ul>
        <li v-for="source in snapshot.missing" :key="source.id" :id="`text-${source.id}`" tabindex="-1">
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
.sheet { position: relative; outline: 1px solid; outline-offset: -1px; background: #fff; }
.sheet img { display: block; width: 100%; height: 100%; }
/* The page is white in either colour scheme. */
.field { position: absolute; box-sizing: border-box; margin: 0; padding: 0; min-width: 0; min-height: 0; text-align: start; border-radius: 0; overflow: hidden; border: 2px solid #1a4fa3; color: #1a4fa3;
  background: #1a4fa31a; font-size: 0.75rem; line-height: 1; }
.derived { border-style: dashed; }
.covered { border-color: #a3321a; color: #a3321a; background: #a3321a1a; }
button.field { cursor: move; }
button.derived { cursor: default; }
.marked { border-width: 4px; z-index: 1; }
.ghost { pointer-events: none; }
.armed, .armed .field { cursor: crosshair; }
/* A finger on these drags. Everywhere else it scrolls. */
.palette, .handles button { touch-action: none; }
.handles { position: absolute; z-index: 2; display: flex; gap: 0.5rem; }
.handles button { width: 2.75rem; height: 2.75rem; }
</style>
