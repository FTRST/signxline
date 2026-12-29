<script setup lang="ts">
import {
  computed,
  nextTick,
  onBeforeUnmount,
  onBeforeUpdate,
  onMounted,
  onUpdated,
  ref,
  useTemplateRef,
  watch,
} from "vue";
import {
  getDocument,
  knownError,
  saveCopy,
  type DocumentError,
  type DocumentField,
  type DocumentView,
  type FieldValue,
  type Placed,
  type Rect,
  type SaveError,
} from "../api";
import { strings } from "../strings";
import FieldInput from "./FieldInput.vue";
import { inside, margins, scale, toPixels, toPoints } from "./geometry";
import PageCanvas from "./PageCanvas.vue";
import PlacedItem from "./PlacedItem.vue";
import Toolbar from "./Toolbar.vue";
import { isEmpty, useValues, type Item, type ItemName } from "./values";

// A field at one of its places, or an item. The key names no content.
type Entry =
  | { key: string; rect: Rect; field: DocumentField; group: number; item?: undefined }
  | { key: string; rect: Rect; item: Item; field?: undefined };
type FieldEntry = Extract<Entry, { group: number }>;

// In points.
const ITEM_SIZES: Record<ItemName, [number, number]> = {
  text: [200, 40],
  date: [80, 16],
  check: [14, 14],
  signature: [150, 50],
  initials: [60, 40],
};
// How far a new item is moved if there is one in its place.
const SHIFT = 12;
// How many pages after those in view are fetched, and how many on each side stay.
const PAGES_AHEAD = 2;
const PAGES_KEPT = 3;

const SAVE_ERRORS: Partial<Record<SaveError["kind"], string>> = {
  ...strings.saveErrors,
  refused: strings.refused,
};

// The parent makes a new one of these for each document, so `view` doesn't change.
const props = defineProps<{
  view: DocumentView;
  // The page was loaded again, so the app may lack the last values.
  loadedAgain: boolean;
  // A file is being opened, or the document closed. What was changed now could be lost.
  busy: boolean;
}>();
const emit = defineEmits<{
  press: [action: "open" | "close"];
  // At the end also whether it failed. Then the message says why.
  saving: [isSaving: boolean, hasFailed?: boolean];
  saved: [];
  message: [text: string];
  // What the app didn't take, and why.
  trouble: [kind: "updating" | "refused" | undefined];
}>();

const values = useValues(props.view, props.loadedAgain);
const { fields, items, unsaved, unusable } = values;
const saving = ref(false);
// Whether to save although a required field is empty.
const asking = ref(false);
const locked = computed(() => values.locked.value || props.busy);

const trouble = computed<"updating" | "refused" | undefined>(() => {
  if (values.locked.value) return "updating";
  return values.refused.value ? "refused" : undefined;
});
watch(trouble, (kind) => emit("trouble", kind));

// ---------------------------------------------------------------- fields and items

// The places of all fields, for each page. The app has one value for a group and checks
// it by all of its places, so each place gets the strictest of their limits.
function placesOf(view: DocumentView): FieldEntry[][] {
  const groups = new Map<string, { number: number; places: DocumentField[] }>();
  for (const field of view.fields) {
    const group = groups.get(field.group) ?? { number: groups.size, places: [] };
    group.places.push(field);
    groups.set(field.group, group);
  }
  const limits = new Map(
    [...groups].map(([name, { number, places }]) => {
      const lengths = places.flatMap((place) =>
        place.kind === "text" && place.maxLength !== null ? [place.maxLength] : [],
      );
      return [
        name,
        {
          number,
          readOnly: places.some((place) => place.readOnly),
          required: places.some((place) => place.required),
          maxLength: lengths.length > 0 ? Math.min(...lengths) : null,
        },
      ] as const;
    }),
  );
  const pages: FieldEntry[][] = view.pages.map(() => []);
  view.fields.forEach((own, index) => {
    const limit = limits.get(own.group);
    // Every group has a value.
    if (!limit || !fields[own.group]) return;
    const { number, readOnly, required, maxLength } = limit;
    const field: DocumentField =
      own.kind === "text"
        ? { ...own, readOnly, required, maxLength }
        : { ...own, readOnly, required };
    pages[own.page - 1]?.push({ key: `field-${index}`, rect: own.bounds, field, group: number });
  });
  return pages;
}
const places = placesOf(props.view);
const hasRequired = places.some((page) =>
  page.some(({ field }) => field.required && !field.readOnly),
);

const hasMultiSelect = props.view.fields.some(
  (field) => field.kind === "choice" && field.multiSelect,
);

const itemKey = (id: number) => `item-${id}`;

// From the top to the bottom, then from left to right: the order for the keyboard too.
const sheets = computed(() =>
  props.view.pages.map((size, index) => {
    const own = items.value
      .filter((item) => item.page === index + 1)
      .map((item): Entry => ({ key: itemKey(item.id), rect: item.rect, item }));
    const entries: Entry[] = [...places[index], ...own];
    entries.sort((a, b) => a.rect.y - b.rect.y || a.rect.x - b.rect.x);
    return { number: index + 1, size, entries };
  }),
);
const inOrder = computed(() => sheets.value.flatMap((sheet) => sheet.entries));

function isMarked(entry: Entry) {
  return entry.field
    ? unusable.groups.has(entry.field.group)
    : unusable.items.has(entry.item.id);
}

// Whether the image of the signature or that of the initials is drawn there.
function uses(entry: Entry, which: "signature" | "initials") {
  if (!entry.field) return entry.item.kind === which;
  const { group, kind } = entry.field;
  return which === "signature" && kind === "signature" && fields[group].value === true;
}

const missing = computed(() =>
  inOrder.value.find(
    ({ field }) => field?.required && !field.readOnly && isEmpty(fields[field.group]),
  ),
);

// ------------------------------------------------------------- sizes and what is in view

const root = useTemplateRef<HTMLElement>("root");
const bar = useTemplateRef<HTMLElement>("bar");
const pageList = useTemplateRef<HTMLElement>("pageList");
// Of each page, in CSS pixels.
const width = ref(0);
const ratio = ref(1);
// The pages in view, or the last ones that were.
const first = ref(1);
const last = ref(1);

function measure() {
  width.value = pageList.value?.clientWidth ?? 0;
  ratio.value = window.devicePixelRatio || 1;
}

let sizes: ResizeObserver | undefined;
let views: IntersectionObserver | undefined;
let frame = 0;
// In the next frame. A change of the layout in the observer's own one would be an error.
function measureSoon() {
  window.cancelAnimationFrame(frame);
  frame = window.requestAnimationFrame(measure);
}
onMounted(() => {
  measure();
  sizes = new ResizeObserver(measureSoon);
  if (pageList.value) sizes.observe(pageList.value);
  // For another zoom, which can leave the width as it is.
  window.addEventListener("resize", measureSoon);

  const inView = new Set<number>();
  views = new IntersectionObserver((entries) => {
    for (const { target, isIntersecting } of entries) {
      const page = Number((target as HTMLElement).dataset.page);
      if (isIntersecting) inView.add(page);
      else inView.delete(page);
    }
    if (inView.size === 0) return;
    first.value = Math.min(...inView);
    last.value = Math.max(...inView);
  });
  for (const page of pageElements()) views.observe(page);
});
onBeforeUnmount(() => {
  sizes?.disconnect();
  views?.disconnect();
  window.cancelAnimationFrame(frame);
  window.removeEventListener("resize", measureSoon);
});

function pageElements() {
  return [...(root.value?.querySelectorAll<HTMLElement>("[data-page]") ?? [])];
}

// The app draws one page at a time.
let lastJob: Promise<void> = Promise.resolve();
function inTurn(job: () => Promise<void>) {
  lastJob = lastJob.then(job);
}

const styles = computed(() => {
  const all = new Map<string, Record<string, string>>();
  props.view.pages.forEach((size, index) => {
    const point = scale(size.width, width.value);
    const rects = places[index].map(({ rect }) => toPixels(rect, size.width, width.value));
    places[index].forEach(({ key }, number) => {
      const rect = rects[number];
      const around = margins(rect, rects, width.value, size.height * point);
      all.set(key, {
        left: `${rect.x}px`,
        top: `${rect.y}px`,
        width: `${rect.width}px`,
        height: `${rect.height}px`,
        "--point": `${point}px`,
        "--side": `${Math.min(rect.width, rect.height)}px`,
        "--before": `${around.before}px`,
        "--after": `${around.after}px`,
        "--above": `${around.above}px`,
        "--below": `${around.below}px`,
      });
    });
  });
  return all;
});

// --------------------------------------------------------------------------- placing

// The page of which most is in view, and the middle of that part, in points.
function middleOfView() {
  const top = bar.value?.getBoundingClientRect().bottom ?? 0;
  let number = first.value;
  let most = 0;
  let middle = 0;
  pageElements().forEach((element, index) => {
    const rect = element.getBoundingClientRect();
    const from = Math.max(rect.top, top);
    const to = Math.min(rect.bottom, window.innerHeight);
    if (to - from <= most) return;
    number = index + 1;
    most = to - from;
    middle = (from + to) / 2 - rect.top;
  });
  const size = props.view.pages[number - 1];
  const pixels = { x: 0, y: middle, width: 0, height: 0 };
  const y = most > 0 ? toPoints(pixels, size.width, width.value).y : size.height / 2;
  return { number, size, x: size.width / 2, y };
}

function newKind(name: ItemName): Placed["kind"] {
  if (name === "text") return { text: { value: "", multiline: true } };
  if (name === "date") return { text: { value: today(), multiline: false } };
  return name;
}

// Where the person is, not in UTC.
function today() {
  const now = new Date();
  const [year, month, day] = [now.getFullYear(), now.getMonth() + 1, now.getDate()];
  return [String(year).padStart(4, "0"), ...[month, day].map(twoDigits)].join("-");
}
function twoDigits(part: number) {
  return String(part).padStart(2, "0");
}

function place(name: ItemName) {
  if (locked.value) return;
  const { number, size, x, y } = middleOfView();
  const [itemWidth, itemHeight] = ITEM_SIZES[name];
  const middle = {
    x: x - itemWidth / 2,
    y: y - itemHeight / 2,
    width: itemWidth,
    height: itemHeight,
  };
  let rect = inside(middle, size);
  const isTaken = () =>
    items.value.some(
      (item) =>
        item.page === number &&
        Math.abs(item.rect.x - rect.x) < SHIFT / 2 &&
        Math.abs(item.rect.y - rect.y) < SHIFT / 2,
    );
  // Not for ever: in the corner of the page there is no other place.
  for (let tries = 0; tries < 50 && isTaken(); tries++) {
    rect = inside({ ...rect, x: rect.x + SHIFT, y: rect.y + SHIFT }, size);
  }
  const id = values.addItem({ page: number, rect, kind: newKind(name) });
  void focusEntry(itemKey(id));
}

async function remove(id: number) {
  const index = inOrder.value.findIndex(({ item }) => item?.id === id);
  const next = inOrder.value[index + 1] ?? inOrder.value[index - 1];
  values.removeItem(id);
  if (next) await focusEntry(next.key);
}

// ---------------------------------------------------------------------------- saving

async function save() {
  if (saving.value || locked.value) return;
  emit("message", "");
  asking.value = false;
  const marked = inOrder.value.find(isMarked);
  if (marked) {
    emit("message", strings.unusable);
    await focusEntry(marked.key);
    return;
  }
  if (missing.value) {
    asking.value = true;
    await nextTick();
    question.value?.focus();
    return;
  }
  await write();
}

async function saveAnyway() {
  if (locked.value) return;
  asking.value = false;
  await nextTick();
  toolbar.value?.focusSave();
  await write();
}

async function goBack() {
  asking.value = false;
  if (missing.value) await focusEntry(missing.value.key);
}

async function write() {
  if (saving.value || locked.value) return;
  saving.value = true;
  emit("saving", true);
  let hasFailed = true;
  try {
    if (await values.readyToCopy()) hasFailed = !(await copy());
    else emit("message", strings.refused);
  } finally {
    saving.value = false;
    emit("saving", false, hasFailed);
  }
}

// False if it failed.
async function copy(): Promise<boolean> {
  // What is in the copy. `unusable` names an item by its position in this moment.
  const inCopy = { fields: { ...fields }, items: items.value };
  const before = values.changeCount();
  try {
    const outcome = await saveCopy(props.view.id, false, null);
    if (outcome === "saved") await noteSaved(before);
    return true;
  } catch (error) {
    await explain(knownError<SaveError>(error, "save_copy"), inCopy);
    return false;
  }
}

// The person can have gone on working while the copy was written. What they changed is
// on its way to the app then, which has to have it before it is asked.
async function noteSaved(before: number) {
  const hasAll = await values.settled();
  const count = values.changeCount();
  // Without an answer, everything after the beginning of the copy isn't in it.
  let isUnsaved = count !== before;
  try {
    const now = await getDocument();
    // The app doesn't know of a change that never reached it.
    if (now?.id === props.view.id) isUnsaved = now.unsaved || !hasAll;
  } catch (error) {
    knownError<DocumentError>(error, "document");
  }
  values.noteSaved(isUnsaved, count);
  emit("saved");
  emit("message", unsaved.value ? strings.savedNotAll : strings.saved);
}

async function explain(
  error: SaveError | undefined,
  inCopy: { fields: Record<string, FieldValue>; items: readonly Item[] },
) {
  if (error?.kind === "updating") {
    // This locks everything, and says why.
    values.resend();
    return;
  }
  let place: string | undefined;
  let text = (error && SAVE_ERRORS[error.kind]) ?? strings.saveErrors.other;
  if (error?.kind === "unusable") {
    // Only what is still as it was in the copy: each change makes a new object.
    if ("field" in error) {
      const { field: group } = error;
      if (fields[group] === inCopy.fields[group]) {
        unusable.groups.add(group);
        place = inOrder.value.find(({ field }) => field?.group === group)?.key;
      }
    } else {
      const item = inCopy.items[error.placed];
      if (items.value.includes(item)) {
        unusable.items.add(item.id);
        place = itemKey(item.id);
      }
    }
    text = place ? strings.unusable : strings.changedMeanwhile;
  } else if (error?.kind === "noImage") {
    const { which } = error;
    text = strings.noImage[which];
    place = inOrder.value.find((entry) => uses(entry, which))?.key;
  }
  emit("message", text);
  if (place) await focusEntry(place);
}

// ----------------------------------------------------------------------------- focus

const heading = useTemplateRef<HTMLElement>("heading");
const question = useTemplateRef<HTMLElement>("question");
const toolbar = useTemplateRef<InstanceType<typeof Toolbar>>("toolbar");

// An item itself, or the input of a field.
async function focusEntry(key: string) {
  await nextTick();
  const entry = root.value?.querySelector<HTMLElement>(`[data-entry="${key}"]`);
  const target = entry?.hasAttribute("tabindex")
    ? entry
    : entry?.querySelector<HTMLElement>("input, textarea, select, button");
  target?.focus();
}

// An input loses the focus when it is locked or goes away, and an item when it moves past
// another in the order. Someone with a keyboard would start again at the top.
let focused: HTMLElement | null = null;
// What had the focus when the inputs were locked.
let lockedOut: HTMLElement | null = null;
onBeforeUpdate(() => {
  const element = document.activeElement;
  focused = element instanceof HTMLElement && root.value?.contains(element) ? element : null;
});
onUpdated(() => {
  const refocus = (element: HTMLElement | null) => element?.focus({ preventScroll: true });
  if (locked.value) {
    const isLocked = focused?.matches("input, textarea, select, button");
    if (isLocked && pageList.value?.contains(focused)) {
      lockedOut = focused;
      refocus(heading.value);
      return;
    }
  } else if (lockedOut) {
    const back = lockedOut.isConnected ? lockedOut : heading.value;
    lockedOut = null;
    // Not if the person has gone somewhere else.
    if ([null, document.body, heading.value].includes(document.activeElement as HTMLElement)) {
      refocus(back);
    }
    return;
  }
  if (focused && document.activeElement !== focused) {
    refocus(focused.isConnected ? focused : heading.value);
  }
});

defineExpose({
  settled: values.settled,
  isUnheard: values.isUnheard,
  focusHeading: () => heading.value?.focus(),
});
</script>

<template>
  <section ref="root" aria-labelledby="document-heading">
    <h2 id="document-heading" ref="heading" tabindex="-1">{{ view.name }}</h2>
    <div ref="bar" class="bar">
      <Toolbar
        ref="toolbar"
        :unsaved="unsaved"
        :saving="saving"
        :locked="locked"
        @press="$event === 'save' ? save() : emit('press', $event)"
        @place="place"
      />
      <div v-if="asking" role="group" aria-labelledby="missing-question">
        <p id="missing-question" ref="question" tabindex="-1">{{ strings.missing.question }}</p>
        <div class="buttons">
          <button type="button" :aria-disabled="locked" @click="saveAnyway">
            {{ strings.missing.save }}
          </button>
          <button type="button" @click="goBack">{{ strings.missing.back }}</button>
        </div>
      </div>
    </div>
    <p v-if="hasRequired">{{ strings.requiredNote }}</p>
    <p v-if="hasMultiSelect">{{ strings.firstValueNote }}</p>
    <fieldset ref="pageList" class="pages" :disabled="locked" :aria-label="strings.pages">
      <PageCanvas
        v-for="sheet in sheets"
        :key="sheet.number"
        :data-page="sheet.number"
        :document="view.id"
        :page="sheet.number"
        :count="view.pages.length"
        :size="sheet.size"
        :width="width"
        :ratio="ratio"
        :wanted="sheet.number >= first && sheet.number <= last + PAGES_AHEAD"
        :kept="sheet.number >= first - PAGES_KEPT && sheet.number <= last + PAGES_KEPT"
        :in-turn="inTurn"
      >
        <template v-for="entry in sheet.entries" :key="entry.key">
          <FieldInput
            v-if="entry.field"
            :data-entry="entry.key"
            :style="styles.get(entry.key)"
            :field="entry.field"
            :value="fields[entry.field.group]"
            :group="entry.group"
            :unusable="unusable.groups.has(entry.field.group)"
            @change="values.setField(entry.field.group, $event)"
          />
          <PlacedItem
            v-else
            :data-entry="entry.key"
            :item="entry.item"
            :size="sheet.size"
            :width="width"
            :locked="locked"
            :unusable="unusable.items.has(entry.item.id)"
            @change="values.changeItem(entry.item.id, $event)"
            @remove="remove(entry.item.id)"
          />
        </template>
      </PageCanvas>
    </fieldset>
  </section>
</template>

<style>
.bar {
  position: sticky;
  top: 0;
  z-index: 3;
  padding: 0.25rem 0;
  border-bottom: 1px solid var(--border);
  background: var(--background);
}
.pages {
  min-width: 0;
  margin: 1rem 0 0;
  padding: 0;
  border: none;
}
/* What gets the focus must not be below the toolbar or the messages. */
.pages [data-entry],
.pages [data-entry] * {
  scroll-margin: 10rem 0 8rem;
}
</style>
