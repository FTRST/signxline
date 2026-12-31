<!-- One field at one of its places. Adapted from
     apps/signing-ui/src/fields/FieldControl.vue, and the styles from
     apps/signing-ui/src/screens/PageView.vue. -->
<script setup lang="ts">
import { computed, ref, useTemplateRef, watchEffect } from "vue";
import type { DocumentField, FieldValue } from "../api";
import { drawPicture } from "../sign/images";
import { strings } from "../strings";

const props = defineProps<{
  // `readOnly`, `required` and `maxLength` are those of the whole group.
  field: DocumentField;
  value: FieldValue;
  // The number of the group in this document. Its name can have any character in it.
  group: number;
  // Of a radio button: how many of the group's places before it have the same state.
  repeat?: number;
  unusable: boolean;
  // The signature, for a field where it is drawn. Without it, the field has only words.
  picture?: ImageBitmap;
}>();
const emit = defineEmits<{ change: [value: FieldValue] }>();

const focused = ref(false);

const name = computed(() => {
  const { group } = props.field;
  // Without a name, it is "#" and an index.
  return group.startsWith("#")
    ? strings.unnamedField(Number(group.slice(1)) + 1)
    : group.slice(1);
});
const label = computed(() => {
  if (props.field.kind === "signature") return strings.signField(name.value);
  if (props.field.kind === "radio") return strings.radio(name.value, props.field.onState);
  return name.value;
});

// All places with the chosen state are on, as in the copy. But a browser has at most one
// checked button for each name, so a state that is there again gets another name.
const radioName = computed(() =>
  props.repeat ? `group-${props.group}-${props.repeat}` : `group-${props.group}`,
);

const text = computed(() => (props.field.kind === "text" ? props.field : undefined));
const choice = computed(() => (props.field.kind === "choice" ? props.field : undefined));
const isRequired = computed(() => props.field.required && !props.field.readOnly);
const isOn = computed(() => {
  const { field, value } = props;
  if (field.kind === "checkBox" || field.kind === "radio") return value.value === field.onState;
  return value.value === true;
});

const canvas = useTemplateRef<HTMLCanvasElement>("canvas");
watchEffect(() => drawPicture(canvas.value, props.picture), { flush: "post" });

// Which option is chosen. The value in the file can be one that isn't in the list.
const OTHER = "other";
const selected = computed(() => {
  const { value } = props.value;
  if (value === null) return "";
  const index = choice.value?.options.findIndex((option) => option.export === value) ?? -1;
  return index < 0 ? OTHER : String(index);
});

const unusableHint = computed(() => {
  if (!props.unusable) return "";
  return choice.value ? strings.unusableChoiceHint : strings.unusableHint;
});

const attributes = computed(() => ({
  "aria-label": label.value,
  "aria-description":
    [
      unusableHint.value,
      choice.value?.multiSelect ? strings.firstValueOnly : "",
      // A button can't have `required`.
      props.field.kind === "signature" && isRequired.value ? strings.required : "",
    ]
      .filter(Boolean)
      .join(" ") || undefined,
  "aria-invalid": props.unusable || undefined,
}));

function change(value: FieldValue) {
  if (!props.field.readOnly) emit("change", value);
}

function onText(event: Event) {
  change({ kind: "text", value: (event.target as HTMLInputElement | HTMLTextAreaElement).value });
}

function onButton(event: Event) {
  if (props.field.kind !== "checkBox" && props.field.kind !== "radio") return;
  const { checked } = event.target as HTMLInputElement;
  change({ kind: "button", value: checked ? props.field.onState : null });
}

function onChoice(event: Event) {
  const { value } = event.target as HTMLSelectElement;
  if (value === OTHER) return;
  const option = value === "" ? undefined : choice.value?.options[Number(value)];
  change({ kind: "choice", value: option?.export ?? null });
}
</script>

<template>
  <label
    class="field"
    :class="{ unusable, fixed: field.readOnly }"
    @focusin="focused = true"
    @focusout="focused = false"
  >
    <button
      v-if="field.kind === 'signature'"
      type="button"
      v-bind="attributes"
      :aria-pressed="isOn"
      :disabled="field.readOnly"
      @click="change({ kind: 'signature', value: !isOn })"
    >
      <canvas v-if="isOn && picture" ref="canvas" aria-hidden="true"></canvas>
      <template v-else>
        <span v-if="isOn" aria-hidden="true">{{ strings.checked }}</span>
        {{ strings.signHere }}
      </template>
    </button>
    <input
      v-else-if="field.kind === 'checkBox'"
      type="checkbox"
      v-bind="attributes"
      :required="isRequired"
      :disabled="field.readOnly"
      :checked="isOn"
      autocomplete="off"
      @change="onButton"
    />
    <input
      v-else-if="field.kind === 'radio'"
      type="radio"
      v-bind="attributes"
      :name="radioName"
      :required="isRequired"
      :disabled="field.readOnly"
      :checked="isOn"
      autocomplete="off"
      @change="onButton"
    />
    <select
      v-else-if="choice"
      v-bind="attributes"
      :required="isRequired"
      :disabled="field.readOnly"
      :value="selected"
      autocomplete="off"
      @change="onChoice"
    >
      <option value="">{{ strings.noChoice }}</option>
      <option v-for="(option, index) in choice.options" :key="index" :value="String(index)">
        {{ option.display }}
      </option>
      <option v-if="selected === OTHER" :value="OTHER">{{ value.value }}</option>
    </select>
    <textarea
      v-else-if="text?.multiline"
      v-bind="attributes"
      :required="isRequired"
      :readonly="field.readOnly"
      :maxlength="text.maxLength ?? undefined"
      :value="String(value.value ?? '')"
      autocomplete="off"
      spellcheck="false"
      @input="onText"
    ></textarea>
    <input
      v-else
      type="text"
      v-bind="attributes"
      :required="isRequired"
      :readonly="field.readOnly"
      :maxlength="text?.maxLength ?? undefined"
      :value="String(value.value ?? '')"
      autocomplete="off"
      spellcheck="false"
      @input="onText"
    />
    <span v-if="isRequired" class="mark required" aria-hidden="true">{{
      strings.requiredMark
    }}</span>
    <span v-if="unusable" class="mark invalid" aria-hidden="true">{{ strings.unusableMark }}</span>
    <!-- The description says the same to a screen reader. -->
    <span v-if="choice?.multiSelect && focused" class="hint" aria-hidden="true">{{
      strings.firstValueOnly
    }}</span>
  </label>
</template>

<style>
.field {
  position: absolute;
  isolation: isolate;
}
.field:focus-within {
  z-index: 2;
}
/* A small field reacts to a click around it too. */
.field::before {
  content: "";
  position: absolute;
  inset: calc(-1 * var(--above)) calc(-1 * var(--after)) calc(-1 * var(--below))
    calc(-1 * var(--before));
  z-index: -1;
}
.field :is(input, textarea, select, button) {
  display: block;
  width: 100%;
  height: 100%;
  min-width: 0;
  min-height: 0;
  margin: 0;
  padding: 0;
  border: none;
  border-radius: 0;
  outline: 1px solid var(--border);
  /* The copy has 10 points, or less if the text needs it. */
  font-size: min(calc(10 * var(--point)), calc(0.7 * var(--side)));
  line-height: 1.2;
  /* The field can lie over printed text, which must stay readable. */
  background: transparent;
  color: var(--text);
  overflow: hidden;
}
/* Drawn here, because the system's own ones don't grow with the page everywhere. */
.field input:is([type="checkbox"], [type="radio"]) {
  position: relative;
  -webkit-appearance: none;
  appearance: none;
  background: var(--background);
}
.field input[type="radio"] {
  border-radius: 50%;
}
.field input:is([type="checkbox"], [type="radio"]):checked::after {
  content: "";
  position: absolute;
  top: calc(50% - var(--side) / 2);
  left: calc(50% - var(--side) / 2);
  width: var(--side);
  height: var(--side);
  background: var(--accent);
  clip-path: polygon(17% 53%, 28% 42%, 43% 57%, 73% 24%, 84% 35%, 43% 79%);
  forced-color-adjust: none;
}
.field input[type="radio"]:checked::after {
  clip-path: circle(30%);
}
.field textarea {
  overflow: auto;
  resize: none;
}
.field :is(input[type="text"], textarea, select):focus {
  background: var(--background);
}
.field button[aria-pressed="true"] {
  outline: 2px solid var(--accent);
}
/* As in the copy: whole, and at the bottom left of its place. */
.field canvas {
  display: block;
  width: 100%;
  height: 100%;
  object-fit: contain;
  object-position: left bottom;
}
.field.fixed :is(input, textarea, select, button) {
  outline: 1px dotted var(--border);
}
.field.unusable :is(input, textarea, select, button) {
  outline: 3px dashed var(--danger);
}
/* Not `:focus-visible`, which the web view of macOS 12 can lack: with an outline of its
   own, an input wouldn't show the focus there. */
.field :is(input, textarea, select, button):focus {
  outline: 3px solid var(--accent);
}
.field .mark {
  position: absolute;
  top: -0.5rem;
  padding: 0 0.125rem;
  background: var(--background);
  color: var(--danger);
  font-size: 0.875rem;
  font-weight: bold;
  line-height: 1;
  pointer-events: none;
}
.field .required {
  right: -0.25rem;
}
.field .invalid {
  left: -0.25rem;
}
.field .hint {
  position: absolute;
  top: calc(100% + 0.25rem);
  left: 0;
  width: 15rem;
  padding: 0.25rem;
  border: 1px solid var(--border);
  background: var(--background);
  font-size: 0.875rem;
  pointer-events: none;
}
</style>
