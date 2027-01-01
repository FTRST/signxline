<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, shallowRef, type ObjectDirective } from "vue";

import { ApiError, finish, imageLoaded, pageImage, type Content, type Field } from "../api.ts";
import FieldControl from "../fields/FieldControl.vue";
import { imageWidth } from "../../../page-layout/index.ts";
import { layout, sheets } from "../fields/layout.ts";
import { label, pageName } from "../fields/order.ts";
import { useFields } from "../fields/store.ts";
import ModeSwitch from "../parts/ModeSwitch.vue";
import ActionBar from "../parts/ActionBar.vue";
import { loadImage, useSession } from "../session.ts";
import { problemText, t } from "../strings.ts";
import PageText from "./PageText.vue";

const props = defineProps<{ content: Content; changed?: boolean }>();
const emit = defineEmits<{ reload: [] }>();
const { state, draft, busy, run, leave } = useSession();
const readonly = state.value.step === "read_only";
const fields = useFields(props.content, readonly ? new Map() : draft);
const editing = ref<string>();
const current = ref<string>();
const root = ref<HTMLElement>();
const width = ref(0);
const ratio = ref(window.devicePixelRatio || 1);
const first = ref(0);
const pages = sheets(props.content);
const arranged = computed(() => pages.map(page => layout(page, width.value)));
const pixels = computed(() => imageWidth(width.value, ratio.value));
const blocked = computed(() => busy.value || fields.waiting);

// Documents made from HTML can be shown as text that fits the screen (Plan 2.4).
const ReflowView = shallowRef<typeof import("./ReflowView.vue").default>();
const withText = props.content.documents.filter(doc => doc.reflow);
/** The documents shown as text; the others show their pages. */
const asText = ref(new Set<number>());
/** The documents whose text couldn't be shown: only their pages are left. */
const noText = ref(new Set<number>());
const fieldsOn = (document: number) =>
  new Set(props.content.fields.filter(f => f.places.some(p => p.document === document)).map(f => f.id));
const canSwitch = (document: number) =>
  !!withText.find(doc => doc.id === document)?.reflow?.toggle && !noText.value.has(document);

const SimpleMode = shallowRef<typeof import("./SimpleMode.vue").default>();
const card = ref<{ focus(): void }>();
const simple = ref(false);
const loading = ref(false);
const sessionId = location.pathname.match(/^\/signing\/s\/([^/]+)$/)?.[1];

const TEXT = "textView";
function chooseViews() {
  let chosen: Record<string, boolean> = {};
  try {
    const kept = JSON.parse(sessionStorage.getItem(TEXT) ?? "null");
    if (kept?.session === sessionId && !props.changed) chosen = kept.documents ?? {};
  } catch {
    // Choose by the width.
  }
  const width = window.innerWidth;
  for (const { id, reflow } of withText) {
    const fits = reflow!.maxScreenWidth === null || width <= reflow!.maxScreenWidth;
    if (reflow!.toggle && typeof chosen[id] === "boolean" ? chosen[id] : fits) asText.value.add(id);
  }
  if (asText.value.size) void loadText();
}

async function loadText() {
  try {
    ReflowView.value ??= (await import("./ReflowView.vue")).default;
  } catch {
    // Without the part, the pages.
    for (const id of asText.value) noText.value.add(id);
    asText.value = new Set();
    await afterChange();
  }
}

async function afterChange() {
  await nextTick();
  if (!root.value || simple.value) return;
  measure();
  observePages();
}

/** A field to focus once its document's text view has read its tree. */
let pending: string | undefined;

function onReady(document: number) {
  const field = fields.fields.find(f => f.id === pending);
  if (field?.places[0].document !== document) return;
  pending = undefined;
  void focus(field);
}

async function fallBack(document: number) {
  noText.value.add(document);
  asText.value.delete(document);
  await afterChange();
  onReady(document);
}

async function switchText(document: number) {
  if (asText.value.has(document)) asText.value.delete(document);
  else asText.value.add(document);
  try {
    const documents = Object.fromEntries(withText.filter(doc => !noText.value.has(doc.id))
      .map(doc => [doc.id, asText.value.has(doc.id)]));
    if (sessionId) sessionStorage.setItem(TEXT, JSON.stringify({ session: sessionId, documents }));
  } catch {
    // Storage can be unavailable in an embedded view.
  }
  if (asText.value.has(document)) await loadText();
  await afterChange();
  root.value?.querySelector<HTMLElement>(`[data-view="${document}"]`)?.focus();
}

function remember() {
  try {
    if (simple.value && sessionId) sessionStorage.setItem("simpleMode", sessionId);
    else sessionStorage.removeItem("simpleMode");
  } catch {
    // Storage can be unavailable in an embedded view.
  }
}
const index = computed(() => Math.max(0, fields.fields.findIndex(f => f.id === current.value)));
const selected = computed(() => fields.fields[index.value]);
const following = computed(() => simple.value ? fields.fields[index.value + 1] : undefined);

async function switchMode() {
  if (loading.value) return;
  if (!SimpleMode.value) {
    loading.value = true;
    try {
      SimpleMode.value = (await import("./SimpleMode.vue")).default;
    } catch {
      fields.warning = t("error.offline");
      return;
    } finally {
      loading.value = false;
    }
    if (!root.value) return;
  }
  await fields.proceed(() => {
    if (!simple.value) {
      observer.disconnect();
      visible.clear();
    }
    simple.value = !simple.value;
    current.value = selected.value.id;
    remember();
  });
  if (root.value && !simple.value && !fields.warning) {
    await nextTick();
    measure();
    observePages();
    await focus(selected.value);
  }
}

function move(field: Field) {
  if (simple.value) {
    fields.save(selected.value.id);
    if (selected.value.id === field.id) card.value?.focus();
    current.value = field.id;
  } else focus(field);
}

function measure() {
  width.value = root.value?.clientWidth || window.innerWidth;
  ratio.value = window.devicePixelRatio || 1;
}

const visible = new Set<number>();
let observer: IntersectionObserver;
let size: ResizeObserver;
chooseViews();
onMounted(() => {
  measure();
  size = new ResizeObserver(measure);
  size.observe(root.value!);
  window.addEventListener("resize", measure);

  observer = new IntersectionObserver(entries => {
    for (const entry of entries) {
      const index = Number((entry.target as HTMLElement).dataset.page);
      if (entry.isIntersecting) visible.add(index);
      else visible.delete(index);
    }
    if (visible.size) first.value = Math.min(...visible);
  });
  observePages();
  try {
    if (!props.changed && fields.fields.length && sessionStorage.getItem("simpleMode") === sessionId) void switchMode();
  } catch {
    // Start in page view when storage is unavailable.
  }
});

function observePages() {
  root.value!.querySelectorAll("[data-page]").forEach(el => observer.observe(el));
}
onBeforeUnmount(() => {
  size.disconnect();
  for (const image of images.values()) image.release();
  images.clear();
  observer.disconnect();
  window.removeEventListener("resize", measure);
});

// Reattach the same image on the way back. The response is no-store.
const images = new Map<number, { url: string; image: HTMLImageElement; release: () => void }>();
const failed = ref(new Set<number>());
function attach(el: HTMLElement, index: number) {
  const page = pages[index];
  const url = pageImage(page.document, page.page, pixels.value);
  const cached = images.get(index);
  if (cached?.url === url) {
    el.replaceChildren(cached.image);
    return;
  }
  cached?.release();
  const image = new Image();
  image.alt = "";
  image.fetchPriority = index === first.value ? "high" : "low";
  image.onerror = () => {
    if (images.get(index)?.image === image) failed.value.add(index);
  };
  const renew = imageLoaded();
  image.onload = () => {
    renew();
    // The next frame paints the image and its controls together.
    if (index === 0) requestAnimationFrame(() => requestAnimationFrame(() => {
      if (image.isConnected && images.get(index)?.image === image) performance.mark("usable");
    }));
  };
  images.set(index, { url, image, release: loadImage(image, url) });
  el.replaceChildren(image);
}
const vImage: ObjectDirective<HTMLElement, number> = {
  mounted: (el, binding) => attach(el, binding.value),
};

function retry(index: number) {
  images.get(index)?.release();
  images.delete(index);
  failed.value.delete(index);
}

async function focus(field: Field) {
  current.value = field.id;
  if (simple.value) {
    await nextTick();
    card.value?.focus();
    return;
  }
  const { document, page } = field.places[0];
  first.value = pages.findIndex(p => p.document === document && p.page === page);
  await nextTick();
  if (!root.value) return;
  const target = [...root.value.querySelectorAll<HTMLElement>("[data-field]")]
    .find(el => el.dataset.field === field.id);
  // A text view still reading its tree has no control yet: focus it when ready.
  pending = !target && asText.value.has(document) ? field.id : undefined;
  target?.querySelector<HTMLElement>("input, textarea, select, button, output")?.focus({ preventScroll: true });
}

function onFocus(event: FocusEvent, field: Field) {
  current.value = field.id;
  const target = event.currentTarget as HTMLElement;
  // Measure after the full text has appeared, while it still opens down.
  nextTick(() => {
    if (event.target !== document.activeElement || event.target instanceof HTMLButtonElement) return;
    const sheet = target.parentElement!;
    const top = parseFloat(target.style.top);
    const below = parseFloat(sheet.style.height) - top;
    if (top > below && target.scrollHeight > below) {
      target.classList.add("up");
      target.addEventListener("focusout", () => target.classList.remove("up"), { once: true });
    }
  });
  center(target);
}

function onTextFocus(event: FocusEvent, field: Field) {
  current.value = field.id;
  center(event.currentTarget as HTMLElement);
}

function center(target: HTMLElement) {
  // Moving a button before its click can cancel that. A finger brings the focus
  // after `pointerup` and still before the click, so wait for the whole gesture.
  const middle = () => setTimeout(() => {
    if (target.contains(document.activeElement)) target.scrollIntoView({ block: "center" });
  });
  if (pressed) released = middle;
  else middle();
}

let pressed = false;
let released: (() => void) | undefined;
function press({ type, target }: Event) {
  // Leaving the window can hide how a press ends. A field's own blur is not that.
  if (type === "blur" && target instanceof Node) return;
  if (type === "pointerup") released?.();
  released = undefined;
  pressed = type === "pointerdown";
}
const presses = ["pointerdown", "pointerup", "pointercancel", "blur"];
onMounted(() => presses.forEach(type => window.addEventListener(type, press, true)));
onBeforeUnmount(() => {
  released = undefined;
  presses.forEach(type => window.removeEventListener(type, press, true));
});

const Adopt = shallowRef<typeof import("../adopt/Adopt.vue").default>();
const adopting = ref<Field>();
const adopted = { ...props.content.adopted };
const which = (field: Field) => field.kind === "signHere" ? "signature" : "initials";

function apply(field: Field, id: string) {
  fields.set(field.id, { adopted: id });
  fields.save(field.id);
}

async function adopt(field: Field) {
  if (loading.value) return;
  const id = adopted[which(field)];
  if (id && !fields.values[field.id]) apply(field, id);
  else {
    loading.value = true;
    try {
      Adopt.value ??= (await import("../adopt/Adopt.vue")).default;
      adopting.value = field;
      if (fields.warning === t("error.offline")) fields.warning = "";
    } catch {
      fields.warning = t("error.offline");
    } finally {
      loading.value = false;
    }
  }
}

const affected = computed(() => fields.fields.filter(field =>
  !field.locked && field.kind === adopting.value?.kind &&
  (field.id === adopting.value.id || fields.values[field.id])));

function replace(id: string) {
  adopted[which(adopting.value!)] = id;
  for (const field of affected.value) apply(field, id);
  adopting.value = undefined;
}

function existing(field: Field) {
  const value = fields.values[field.id];
  return value && typeof value === "object" ? value.adopted : undefined;
}

async function complete() {
  await fields.proceed(async () => {
    try {
      await run(() => finish(props.content.revision, fields.values));
    } catch (e) {
      if (e instanceof ApiError && e.code === "conflict") {
        simple.value = false;
        remember();
        emit("reload");
        return;
      }
      if (e instanceof ApiError && e.fields?.length) {
        const missing = fields.fields.filter(f => e.fields!.includes(f.id));
        if (missing.length) {
          fields.warning = t("pages.invalid", { fields: missing.map(label).join(", ") });
          await focus(missing[0]);
          return;
        }
      }
      fields.warning = problemText(e);
    }
  });
}

defineExpose({ proceed: fields.proceed, fields, current, focus });
</script>

<template>
  <div ref="root" @focusin.capture="editing = ($event.target as HTMLElement).closest<HTMLElement>('[data-field]')?.dataset.field"
    @focusout="editing = undefined">
    <ModeSwitch v-if="fields.fields.length" :simple="simple" :busy="blocked || loading" @switch="switchMode" />
    <SimpleMode v-if="simple" ref="card" :field="selected" :fields="fields" :content="content" :readonly="readonly"
      :busy="blocked" @back="move(fields.fields[index - 1])" @show="switchMode" @adopt="adopt" />
    <div v-else>
      <template v-for="(page, i) in arranged" :key="i">
      <div v-if="asText.has(page.document) && page.page === 1">
        <button v-if="canSwitch(page.document)" type="button" :data-view="page.document" :aria-disabled="blocked"
          @click="!blocked && switchText(page.document)">{{ t("reflow.pages", { document: page.name }) }}</button>
        <component :is="ReflowView" v-if="ReflowView" :document="page.document" :name="page.name"
          :fields="fieldsOn(page.document)" @fallback="fallBack(page.document)" @ready="onReady(page.document)">
          <template #field="{ id, option }">
            <span v-for="field in fields.fields.filter(f => f.id === id)" :key="id" @focusin="onTextFocus($event, field)">
              <FieldControl placement="card" :field="field" :document-name="page.name"
                :place="option === undefined ? undefined : field.places.find(p => p.option === option)"
                :readonly="readonly || fields.waiting" :invalid="fields.status[field.id] === 'invalid'"
                :model-value="fields.values[field.id]" @update:model-value="fields.set(field.id, $event)"
                @incomplete="fields.set(field.id, null, true)" @save="fields.save(field.id)" @adopt="adopt" />
            </span>
          </template>
        </component>
        <p v-else>{{ t("wait") }}</p>
      </div>
      <section v-else-if="!asText.has(page.document)" :data-page="i">
        <button v-if="page.page === 1 && canSwitch(page.document)" type="button" :data-view="page.document"
          :aria-disabled="blocked" @click="!blocked && switchText(page.document)">{{ t("reflow.textOf", { document: page.name }) }}</button>
        <h2>{{ pageName(page, page.name) }}</h2>
        <PageText :document="page.document" :page="page.page" :has-text="page.hasText" />
        <div v-if="failed.has(i)">
          <p class="error">{{ t("pages.image") }}</p>
          <button type="button" @click="retry(i)">{{ t("retry") }}</button>
        </div>
        <div class="sheet" :style="{ height: page.height + 'px' }">
          <div v-if="!failed.has(i) && width && Math.abs(i - first) <= 3" :key="pixels" v-image="i"
            class="picture" :style="{ height: page.height + 'px' }"></div>
          <label v-for="({ field, place, style }, index) in page.targets" :key="index"
            class="target" :style="style" :data-field="field.id" @focusin="onFocus($event, field)">
            <FieldControl placement="page" :focused="editing === field.id"
              :field="field" :place="place" :document-name="page.name"
              :readonly="readonly || fields.waiting" :invalid="fields.status[field.id] === 'invalid'"
              :model-value="fields.values[field.id]" @update:model-value="fields.set(field.id, $event)"
              @incomplete="fields.set(field.id, null, true)" @save="fields.save(field.id)" @adopt="adopt" />
          </label>
        </div>
      </section>
      </template>
    </div>
    <p v-if="readonly && fields.warning" role="alert" class="error">{{ fields.warning }}</p>
    <Adopt v-if="adopting" :count="affected.length" :which="which(adopting)" :existing="existing(adopting)"
      @close="adopting = undefined" @apply="replace" />
    <ActionBar :card="simple ? index + 1 : undefined" :fields="fields" :current="current" :editing="editing" :busy="blocked" :readonly="readonly"
      :following="!!following" @next="move(following ?? fields.next(current)!)" @finish="complete"
      @close="leave().catch(e => fields.warning = problemText(e))" />
  </div>
</template>

<style scoped>
.sheet {
  position: relative;
  outline: 1px solid var(--border);
}
.picture :deep(img) {
  width: 100%;
  height: 100%;
  display: block;
}
.target {
  position: absolute;
  isolation: isolate;
  --expanded: min(var(--column), max(100%, 15rem));
  margin: 0;
  font-weight: inherit;
}
.target :deep(span) { display: block; height: 100%; }
.target::before {
  content: "";
  position: absolute;
  inset: calc(-1 * var(--above)) calc(-1 * var(--after)) calc(-1 * var(--below)) calc(-1 * var(--before));
  z-index: -1;
}
.target :deep(:is(input, textarea, button, output, select)) {
  width: 100%;
  min-width: 0;
  min-height: 0;
  display: block;
  height: 100%;
  padding: 0;
  margin: 0;
  overflow: auto;
  font-size: min(1rem, calc(0.7 * var(--mark)));
  line-height: 1;
  border: none;
  outline: 1px solid var(--border);
}
/* A field can reach over printed text, which must stay readable. The page is
   white with either colour scheme. */
.target :deep(:is(input:not([type=checkbox], [type=radio]), textarea, output, select):not(:focus)) {
  color-scheme: light;
  color: #000;
  background-color: transparent;
}
.target :deep([aria-invalid=true]:not([type=radio])) {
  outline: 2px solid var(--danger);
}
.target :deep(input[type=radio][aria-invalid=true]::before) {
  border-color: var(--danger);
}
.target :deep(input:is([type=checkbox], [type=radio])) {
  width: 100%;
  height: 100%;
  min-height: 0;
  appearance: none;
  position: relative;
  border: none;
  outline: revert;
  background: transparent;
  cursor: pointer;
}
.target :deep(input:is([type=checkbox], [type=radio])::before) {
  content: "";
  display: block;
  position: absolute;
  left: clamp(0px, var(--cx) - var(--mark) / 2, 100% - var(--mark));
  top: clamp(0px, var(--cy) - var(--mark) / 2, 100% - var(--mark));
  width: var(--mark);
  height: var(--mark);
  border: 1px solid var(--accent);
  background: var(--background);
}
.target :deep(input[type=radio]::before) {
  border-radius: 50%;
}
.target :deep(input:checked::before) {
  background: var(--accent);
  forced-color-adjust: none;
}
/* 0.7 of the mark by 1.4 is one line that fits, whole letters and all. */
.target :deep(output) {
  line-height: 1.4;
}
/* The tick, and the dot of a radio button. */
.target :deep(input:checked::after) {
  content: "";
  position: absolute;
  left: clamp(0px, var(--cx) - var(--mark) / 2, 100% - var(--mark));
  top: clamp(0px, var(--cy) - var(--mark) / 2, 100% - var(--mark));
  width: var(--mark);
  height: var(--mark);
  background: var(--background);
  clip-path: polygon(17% 53%, 28% 42%, 43% 57%, 73% 24%, 84% 35%, 43% 79%);
  forced-color-adjust: none;
}
.target :deep(input[type=radio]:checked::after) {
  clip-path: circle(22%);
}
.target :deep(.more) {
  position: absolute;
  right: 0;
  bottom: 0;
  background: var(--accent);
  color: var(--background);
  font-size: min(1rem, var(--mark));
  line-height: 1;
  pointer-events: none;
}
.target:focus-within :deep(.more) {
  display: none;
}
.target :deep(.full) {
  pointer-events: none;
  position: relative;
  width: var(--expanded);
  left: min(0px, var(--room) - var(--expanded));
  padding: 0.5rem;
  outline: 1px solid var(--accent);
}
.target:focus-within {
  z-index: 2;
}
.target :deep(:is(input:not([type=checkbox], [type=radio]), textarea, select, output, button):focus) {
  position: relative;
  width: var(--expanded);
  left: min(0px, var(--room) - var(--expanded));
  max-width: none;
  min-height: max(100%, 3rem);
  font-size: 1.125rem;
  outline: 3px solid var(--accent);
}
.target.up:focus-within {
  display: flex;
  flex-direction: column-reverse;
}
.target.up:focus-within :deep(*) {
  flex-shrink: 0;
}
.target :deep(output:focus) {
  height: auto;
}
section :deep(button) {
  scroll-margin-bottom: 30vh;
}
</style>
