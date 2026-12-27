<script setup lang="ts">
import { computed, ref, watch } from "vue";
import type { FieldInfo, FieldType, Person, Spot } from "./api";
import { label } from "./display";
import { kinds, place } from "./strings";
import { visible } from "./switch";

const props = defineProps<{ fields: FieldInfo[]; people: Person[]; types: FieldType[]; selected?: string; editable: boolean; pages: number }>();
const emit = defineEmits<{ select: [id: string]; place: [id: string, spot: Spot] }>();
const words = {
  title: "Fields in this file", none: "No fields in this file.", edit: "Position and person",
  owner: "Person", page: "Page", x: "From the left", y: "From the top", width: "Width", height: "Height",
  unit: "Lengths are in points. 72 points are 1 inch.", apply: "Apply", unnamed: "Being saved…",
  shape: "The height follows the width.",
  anchor: (text: string) => `Placed at the text “${text}”. It can't be moved here.`,
  imported: "Made from the form in the file. It can't be moved here.",
};
const sides = ["x", "y", "width", "height"] as const;
const person = (id: string) => visible(props.people.find(p => p.id === id)?.name ?? id);
const origin = (f: FieldInfo) => f.source === "imported" ? words.imported
  : f.source === "anchor" ? words.anchor(visible(f.query ?? "")) : "";
const chosen = computed(() => props.fields.find(f => f.id && f.id === props.selected));
const signers = computed(() => props.people.filter(p => p.eligible));
const scaled = computed(() => props.types.find(t => t.type === chosen.value?.type)?.scaled);
const option = computed(() => chosen.value?.type === "radio");

const form = ref({ ownerId: "", page: 1, x: 0, y: 0, width: 0, height: 0 });
watch(chosen, field => {
  if (field) form.value = { ownerId: field.ownerId, page: field.page, ...field.box };
}, { immediate: true });
function apply() {
  const { ownerId, page, ...box } = form.value;
  const { id, type, documentId } = chosen.value!;
  emit("place", id, { type, ownerId, documentId, page, box });
}
</script>

<template>
  <section>
    <h4>{{ words.title }}</h4>
    <p v-if="!fields.length">{{ words.none }}</p>
    <ol>
      <li v-for="(field, i) in fields" :key="field.id || i">
        <button type="button" :disabled="!field.id" :aria-pressed="!!field.id && field.id === selected" @click="emit('select', field.id)">
          {{ label(kinds, field.type) }} · <bdi>{{ person(field.ownerId) }}</bdi>
          <template v-if="field.label && field.label !== field.type"> · <bdi>{{ visible(field.label) }}</bdi></template>
          · {{ place.page(field.page) }} · {{ place.at(field.box.x, field.box.y) }}
        </button>
        <span v-if="!field.id"> {{ words.unnamed }}</span>
        <span v-if="origin(field)"> <bdi>{{ origin(field) }}</bdi></span>
      </li>
    </ol>
    <form v-if="chosen && editable && chosen.source === 'ordinary'" @submit.prevent="apply">
      <fieldset>
        <legend>{{ words.edit }}: {{ label(kinds, chosen.type) }}</legend>
        <p id="unit">{{ words.unit }} <template v-if="scaled">{{ words.shape }}</template></p>
        <label>{{ words.owner }}
          <select v-model="form.ownerId" name="owner" :disabled="option">
            <option v-for="p in signers" :key="p.id" :value="p.id">{{ visible(p.name) }}</option>
          </select>
        </label>
        <label>{{ words.page }} <input v-model.number="form.page" name="on" type="number" min="1" :max="pages" required /></label>
        <label v-for="side in sides" :key="side">{{ words[side] }}
          <input v-model.number="form[side]" :name="side" type="number" step="1" :min="side === 'x' || side === 'y' ? 0 : 1" required
            aria-describedby="unit" :disabled="(option && side !== 'x' && side !== 'y') || (scaled && side === 'height')" />
        </label>
        <button>{{ words.apply }}</button>
      </fieldset>
    </form>
  </section>
</template>

<style scoped>
fieldset { display: flex; flex-wrap: wrap; gap: 0.75rem; align-items: end; }
legend + p { flex-basis: 100%; margin: 0; }
input { max-width: 7rem; }
li button { text-align: start; min-height: 2.75rem; }
</style>
