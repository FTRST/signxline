<script setup lang="ts">
import SignatureImage from "../parts/SignatureImage.vue";
import { clipped } from "./layout.ts";
import { computed, ref, watchPostEffect } from "vue";
import { type Field, type Place, type Value } from "../api.ts";
import { t } from "../strings.ts";
import { choices, fixed, label, pageName, toISO, valid } from "./order.ts";

const props = defineProps<{
  field: Field;
  modelValue: Value | null;
  placement: "page" | "card";
  place?: Place;
  focused?: boolean;
  documentName?: string;
  optionDocument?: (id: number) => string | undefined;
  readonly?: boolean;
  invalid?: boolean;
}>();
const emit = defineEmits<{
  "update:modelValue": [value: Value | null];
  incomplete: [];
  save: [];
  adopt: [field: Field];
}>();

const kind = computed(() => props.field.kind);
const locked = computed(() => props.readonly || fixed(props.field));
const fieldName = (place: Place) => t("pages.name", {
  label: label(props.field),
  page: pageName(place, props.optionDocument?.(place.document) ?? props.documentName),
});
// Senders can leave the names of radio buttons empty, or repeat them.
const radioName = (place: Place) => {
  const { places } = props.field;
  const option = place.text?.trim();
  const number = String(places.findIndex(other => other.option === place.option) + 1);
  if (!option) return t("pages.unnamed", { number });
  return places.filter(other => other.text?.trim() === option).length > 1 ? t("pages.same", { option, number }) : option;
};
const name = computed(() => fieldName(props.place ?? props.field.places[0]));
const multiline = typeof props.modelValue === "string" && /[\r\n]/.test(props.modelValue);
const options = computed(() => choices(props.field));
const selection = computed(() => options.value.findIndex(option => option.value === props.modelValue));
const asOutput = computed(() => kind.value === "note" || kind.value === "dateSigned" ||
  (locked.value && (kind.value === "list" || !valid(props.field, props.modelValue))));
const display = computed(() => options.value[selection.value]?.text ?? props.modelValue);
const control = ref<HTMLElement>();
// Native lists and dates cut their text without scrolling, and can report more
// height than they have. Measure a copy with the same font and the browser's own
// arrow or picker, a list's with just the selected option.
function pickerClipped(element: HTMLSelectElement | HTMLInputElement) {
  const probe = element.cloneNode(false) as typeof element;
  if (element instanceof HTMLSelectElement) {
    const option = element.selectedOptions[0];
    if (!option) return false;
    probe.append(option.cloneNode(true));
  } else {
    probe.value = element.value;
  }
  probe.style.position = "absolute";
  probe.style.visibility = "hidden";
  probe.style.width = "max-content";
  probe.style.maxWidth = "none";
  element.after(probe);
  const overflow = probe.offsetWidth > element.offsetWidth;
  probe.remove();
  return overflow;
}

const preview = ref(false);
watchPostEffect(onCleanup => {
  const element = control.value;
  const value = display.value;
  if (!element || props.focused) return;
  const measure = () => {
    if (props.focused) return;
    preview.value = (value !== null || kind.value === "dateSigned") &&
      (element instanceof HTMLSelectElement || (element instanceof HTMLInputElement && element.type === "date")
        ? pickerClipped(element)
        : clipped(element.clientWidth, element.clientHeight, element.scrollWidth, element.scrollHeight));
  };
  measure();
  const observer = new ResizeObserver(measure);
  observer.observe(element);
  onCleanup(() => observer.disconnect());
});

const hint = computed(() => {
  const bounds = props.field.numerical;
  if (!bounds) return "";
  const format = (locale: string) => new Intl.NumberFormat(locale, { minimumFractionDigits: 2 });
  let numbers;
  try {
    numbers = format(bounds.locale || "en");
  } catch {
    numbers = format("en");
  }
  return t("pages.amount", {
    currency: bounds.currency, min: numbers.format(Number(bounds.min)), max: numbers.format(Number(bounds.max)),
  });
});
const attributes = computed(() => ({
  "aria-label": name.value,
  "aria-description": hint.value || undefined,
  "aria-invalid": props.invalid || undefined,
  required: props.field.required && !locked.value,
}));
const auto: Record<string, string> = {
  fullName: "name", firstName: "given-name", lastName: "family-name",
  email: "email", emailAddress: "email", company: "organization", title: "organization-title",
};
const type = computed(() => auto[kind.value] === "email" ? "email" : kind.value === "date" ? "date" : "text");
const mode = computed(() => ["number", "numerical"].includes(kind.value) ? "decimal"
  : type.value === "date" ? "numeric" : type.value === "email" ? "email" : "text");

function update(value: Value | null) {
  if (!locked.value) emit("update:modelValue", value);
}

function choose(value: Value | null) {
  update(value);
  emit("save");
}

function blur(event: FocusEvent) {
  if (type.value === "date" && !locked.value) {
    // Browsers can leave the value empty through several edits without firing input.
    const date = event.target as HTMLInputElement;
    if (date.validity.badInput) {
      emit("incomplete");
      return;
    }
    if (!date.value && props.modelValue === null && props.invalid) update(null);
  }
  emit("save");
}

function input(event: Event) {
  const { value, validity } = event.target as HTMLInputElement;
  if (type.value === "date" && validity.badInput) {
    emit("incomplete");
    return;
  }
  update(type.value === "date" ? value.replace(/^(\d{4})-(\d\d)-(\d\d)$/, "$2/$3/$1") || null : value || null);
}
</script>

<template>
  <output v-if="field.lines" ref="control" :aria-label="name" tabindex="0"
    :style="placement === 'page' ? { whiteSpace: 'pre', fontSize: `calc(${field.size} * var(--point))`, lineHeight: 1.2 }
      : { whiteSpace: 'pre-wrap' }" dir="auto">{{ field.lines.join("\n") }}</output>
  <output ref="control" v-else-if="asOutput" :aria-label="name" tabindex="0" dir="auto">{{
    display || (kind === 'dateSigned' ? t("pages.date") : "")
  }}</output>
  <button v-else-if="kind === 'signHere' || kind === 'initialHere'" type="button"
    :aria-label="t(kind === 'signHere' ? 'field.signHere' : 'field.initialHere') + ' ' + name + t(modelValue ? 'ink.signed' : 'ink.empty')" :disabled="locked" @click="emit('adopt', field)">
    <SignatureImage v-if="modelValue && typeof modelValue === 'object'" :id="modelValue.adopted" :alt="name"
      :class="{ reserved: placement === 'card' }" />
    <template v-else>{{ t(kind === 'signHere' ? 'field.signHere' : 'field.initialHere') }}</template>
  </button>
  <input v-else-if="kind === 'checkbox'" v-bind="attributes" type="checkbox" :disabled="locked"
    :checked="modelValue === true" @change="choose(($event.target as HTMLInputElement).checked)" @blur="emit('save')" />
  <template v-else-if="kind === 'radioGroup'">
    <component :is="placement === 'card' ? 'label' : 'span'" v-for="(radio, index) in place ? [place] : field.places" :key="index">
      <input v-bind="attributes" type="radio" :name="field.id" :disabled="locked"
        :aria-label="t('pages.option', { name: fieldName(radio), option: radioName(radio) })"
        :value="radio.option" :checked="modelValue === radio.option"
        @change="choose(radio.option ?? null)" @blur="emit('save')" />
      <template v-if="placement === 'card'">{{ radioName(radio) }}</template>
    </component>
  </template>
  <select ref="control" v-else-if="kind === 'list'" v-bind="attributes" autocomplete="off" :disabled="locked"
    :value="String(selection)" @blur="emit('save')"
    @change="choose(options[($event.target as HTMLSelectElement).selectedIndex - 1]?.value ?? null)">
    <option value="-1">{{ t("pages.choose") }}</option>
    <option v-for="(option, index) in options" :key="index" :value="String(index)">{{ option.text }}</option>
  </select>
  <textarea ref="control" v-else-if="multiline && type !== 'date'" v-bind="attributes" :readonly="locked"
    :value="String(modelValue ?? '')" @input="input" @blur="blur" />
  <input ref="control" v-else v-bind="attributes" :type="type" :inputmode="mode" :autocomplete="auto[kind] ?? 'off'"
    :readonly="locked" :value="type === 'date' ? toISO(String(modelValue ?? '')) : modelValue ?? ''"
    @input="input" @blur="blur" />
  <div v-if="hint && (placement === 'card' || focused)" class="full">{{ hint }}</div>
  <template v-if="preview">
    <b v-if="placement === 'page'" class="more" aria-hidden="true">…</b>
    <bdi v-if="!asOutput && (placement === 'card' || focused)" class="full" aria-hidden="true">{{ display }}</bdi>
  </template>
</template>

<style scoped>
.full {
  display: block;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
  background: var(--background);
}
output {
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}
input[type=radio][aria-invalid=true] {
  outline: 2px solid var(--danger);
}
output, select {
  display: block;
  background: var(--background);
  color: var(--text);
  font: inherit;
  max-width: 100%;
  min-height: 24px;
}
label {
  display: flex;
  gap: 0.5rem;
  align-items: center;
  margin: 0;
}
input:is([type=checkbox], [type=radio]) {
  width: 24px;
  height: 24px;
  min-height: 24px;
  margin: 0;
  padding: 0;
}
img {
  background: white;
  max-width: 100%;
  max-height: 100%;
}
/* Its place is there before the image is. Otherwise the buttons below move when it
   comes, and a press on one at that moment is lost (#133). */
.reserved {
  display: block;
  width: 12rem;
  height: 3rem;
  object-fit: contain;
}
</style>
