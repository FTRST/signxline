<script setup lang="ts">
import { computed, nextTick, ref, useTemplateRef } from "vue";
import type { DocumentView } from "../api";
import PageCanvas from "../document/PageCanvas.vue";
import { server as s, strings } from "../strings";
import SignerField from "./SignerField.vue";
import { fieldSizes, type Signer, type SignerFieldKind, type SignerField as Field } from "./types";

const props = defineProps<{ view: DocumentView; signers: Signer[]; locked: boolean }>();
const emit = defineEmits<{ change: [Signer[]] }>();
const root = useTemplateRef<HTMLElement>("root");
const chosen = ref(0);
const kind = ref<SignerFieldKind>("signature");
const page = ref(1);
const size = computed(() => props.view.pages[page.value - 1]);
const width = computed(() => Math.min(2400, Math.ceil(size.value.width * 1.5)));
const ratio = window.devicePixelRatio || 1;
const note = ref("");
const places = computed(() =>
  props.signers
    .flatMap((person, i) =>
      person.fields.map((field, j) => ({
        field,
        i,
        j,
        name: (person.name || s.signer + " " + (i + 1)) + " " + s.dot + " " + s.kinds[field.kind],
      })),
    )
    .filter(({ field }) => field.page === page.value),
);
function focus(selector: string) {
  void nextTick(() => root.value?.querySelector<HTMLElement>(selector)?.focus());
}
function update(i: number, change: Partial<Signer>) {
  emit(
    "change",
    props.signers.map((person, index) => (index === i ? { ...person, ...change } : person)),
  );
}
function add() {
  chosen.value = props.signers.length;
  emit("change", [...props.signers, { name: "", email: "", fields: [] }]);
  focus("#signer-" + chosen.value);
}
function remove(i: number) {
  chosen.value = Math.min(i, props.signers.length - 2);
  emit(
    "change",
    props.signers.filter((_, index) => index !== i),
  );
  focus("#signer-" + chosen.value);
}
function place() {
  const { width, height } = fieldSizes[kind.value];
  if (width > size.value.width || height > size.value.height) {
    note.value = s.small;
    return;
  }
  const i = chosen.value;
  const fields = props.signers[i].fields;
  const x = Math.min(24, Math.floor(size.value.width - width));
  const y = Math.min(24 + places.value.length * 48, Math.floor(size.value.height - height));
  update(i, { fields: [...fields, { kind: kind.value, page: page.value, x, y }] });
  note.value = s.position(x, y);
  focus("#place-" + i + "-" + fields.length);
}
function position(i: number, j: number, axis: "x" | "y", event: Event) {
  const input = event.target as HTMLInputElement;
  const field = props.signers[i].fields[j];
  const side = axis === "x" ? "width" : "height";
  const max = Math.floor(size.value[side] - fieldSizes[field.kind][side]);
  const value = Number.isFinite(input.valueAsNumber)
    ? Math.max(0, Math.min(max, Math.round(input.valueAsNumber)))
    : field[axis];
  input.value = String(value);
  if (value !== field[axis]) change(i, j, { ...field, [axis]: value });
}
function change(i: number, j: number, field?: Field) {
  const fields = props.signers[i].fields.slice();
  if (field) {
    fields[j] = field;
    note.value = s.position(field.x, field.y);
  } else {
    fields.splice(j, 1);
    note.value = "";
    focus(".add-field");
  }
  update(i, { fields });
}
</script>
<template>
  <div ref="root">
    <h3>{{ s.signers }}</h3>
    <p>{{ s.needed }}</p>
    <fieldset v-for="(person, i) in signers" :key="i">
      <legend>{{ s.signer }} {{ i + 1 }}</legend>
      <label
        >{{ s.name
        }}<input
          :id="'signer-' + i"
          required
          :value="person.name"
          @input="update(i, { name: ($event.target as HTMLInputElement).value })"
      /></label>
      <label
        >{{ s.email
        }}<input
          type="email"
          required
          :value="person.email"
          @input="update(i, { email: ($event.target as HTMLInputElement).value })"
      /></label>
      <button type="button" v-if="signers.length > 1" @click="remove(i)">
        {{ s.removeSigner }}
      </button>
    </fieldset>
    <button type="button" :disabled="signers.length >= 20" @click="add">{{ s.add }}</button>
    <h3>{{ s.fields }}</h3>
    <label
      >{{ s.signer
      }}<select v-model="chosen">
        <option v-for="(person, i) in signers" :key="i" :value="i">
          {{ i + 1 }} {{ s.dot }} {{ person.name }}
        </option>
      </select></label
    >
    <label
      >{{ s.page
      }}<select v-model="page">
        <option v-for="n in view.pages.length" :key="n" :value="n">{{ n }}</option>
      </select></label
    >
    <label
      >{{ s.kind
      }}<select v-model="kind">
        <option v-for="(name, key) in s.kinds" :key="key" :value="key">{{ name }}</option>
      </select></label
    >
    <button type="button" class="add-field" @click="place">{{ s.place }}</button>
    <p>{{ s.keys }}</p>
    <p role="status">{{ note }}</p>
    <div
      class="field-page"
      role="region"
      tabindex="0"
      :aria-label="strings.page(page, view.pages.length)"
    >
      <PageCanvas
        :key="page"
        :style="{ width: width + 'px' }"
        :document="view.id"
        :page="page"
        :count="view.pages.length"
        :size="size"
        :width="width"
        :ratio="ratio"
        wanted
        kept
        :in-turn="(job) => void job()"
      >
        <SignerField
          v-for="{ field, i, j, name } in places"
          :id="'place-' + i + '-' + j"
          :key="i + '-' + j"
          :field="field"
          :name="name"
          :size="size"
          :width="width"
          :locked="locked"
          @change="change(i, j, $event)"
          @remove="change(i, j)"
        />
      </PageCanvas>
    </div>
    <ul>
      <li v-for="{ field, i, j, name } in places" :key="i + '-' + j">
        <fieldset>
          <legend>{{ name }}</legend>
          <label
            >{{ s.left
            }}<input type="number" :value="field.x" @change="position(i, j, 'x', $event)"
          /></label>
          <label
            >{{ s.top }}<input type="number" :value="field.y" @change="position(i, j, 'y', $event)"
          /></label>
        </fieldset>
        <button type="button" @click="change(i, j)">{{ strings.removeItem(name) }}</button>
      </li>
    </ul>
  </div>
</template>
<style>
.field-page {
  overflow: auto;
  max-height: 65vh;
  padding: 2rem;
}
.field-page:focus {
  outline: 3px solid var(--accent);
}
</style>
