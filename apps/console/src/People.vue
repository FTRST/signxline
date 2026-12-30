<script setup lang="ts">
import { codeError } from "./strings";
import { allowed } from "./rights";
import { computed, nextTick, ref } from "vue";
import { affected, LostSession, turns, type Edit, type Person, type PersonEdit } from "./api";
import { enqueue, flush, ready, type Work } from "./queue";
import { reveal, visible } from "./switch";

const props = defineProps<{ work: Work }>();
const emit = defineEmits<{ lost: [] }>();
const count = new Intl.NumberFormat();
const words = {
  title: "People", none: "This draft has nobody yet.", add: "Add a person",
  turn: (n: number) => `Turn ${count.format(n)}`, together: "They act at the same time.",
  kinds: { signer: "Signer", carbonCopy: "Gets a copy", certifiedDelivery: "Must open it" },
  coded: "Access code set", embedded: "Signs in another application",
  incomplete: "A name or an email address is still missing",
  role: (role: string) => `Role: ${role}`, locked: "Set by the rules of this envelope. It can't be changed here.",
  edit: (name: string) => `Change ${name}`, remove: (name: string) => `Remove ${name}`,
  kind: "Part", name: "Name", email: "Email address", order: "Turn (1 is first)",
  code: "New access code", keep: "Leave this empty to keep the current code.", clear: "Remove the current access code",
  apply: "Apply", cancel: "Cancel",
  invalid: "Enter a name, an email address and a turn of 1 or more.",
  removing: (name: string) => `Remove ${name} from this draft?`,
  kept: "This person can't be removed here, because these fields were made from a text or a form:",
  fields: (n: number) => n === 1 ? "1 field belongs to this person:" : `${count.format(n)} fields belong to this person:`,
  fate: "What happens to the fields", choose: "Choose", destroy: "Delete them",
  give: (name: string) => `Give them to ${name}`, confirm: "Remove the person",
};
const people = computed(() => props.work.base?.people ?? []);
const groups = computed(() => turns(people.value));
const locked = computed(() => !ready(props.work));
const form = computed(() => props.work.form);
const leaving = ref<{ person: Person; ids: string[]; kept: boolean; fate: string }>();
const tried = ref(false);
const heading = ref<HTMLElement>();
const panel = ref<HTMLElement>();
const heirs = computed(() => people.value.filter(p => p.eligible && p.id !== leaving.value?.person.id));
const called = (person: Person) => visible(person.name || person.role || person.id);
// The server decides. This only catches what is plainly unfinished.
const complete = computed(() => !!form.value?.name.trim() && (/^[^\s@]+@[^\s@]+$/.test(form.value.email.trim())
  || (!form.value.email.trim() && people.value.some(p => p.id === form.value?.id && p.delivery === "text" && !p.email)))
  && /^[1-9]\d{0,8}$/.test(form.value.order.trim()));

async function save(edit: Edit) {
  enqueue(props.work.id, [edit]);
  try {
    await flush(props.work.id);
  } catch (error) {
    if (!(error instanceof LostSession)) throw error;
    emit("lost");
  }
}
async function show() {
  await nextTick();
  reveal(panel.value ?? heading.value);
}
function open(person?: Person) {
  const work = props.work;
  leaving.value = undefined;
  tried.value = false;
  work.badCode = false;
  work.form = { before: JSON.stringify(person), id: person?.id, kind: person?.kind ?? "signer", name: person?.name ?? "", email: person?.email ?? "",
    order: String(person?.order ?? Math.max(0, ...people.value.map(p => p.order)) + 1), code: "", clear: false };
  return show();
}
function close() {
  const work = props.work;
  work.form = leaving.value = undefined;
  return show();
}
async function apply() {
  const typed = form.value!;
  tried.value = true;
  if (typed.id) {
    const now = people.value.find(p => p.id === typed.id);
    if (!now) {
      typed.warning = "This person is no longer on the draft.";
      return;
    }
    if (typed.before !== JSON.stringify(now)) {
      typed.before = JSON.stringify(now);
      typed.warning = `Now ${called(now)} · ${visible(now.email)} · ${words.turn(now.order)}. Apply again to replace these details.`;
      return;
    }
  }
  if (!complete.value) return;
  const edit: PersonEdit = { op: "person", kind: typed.kind, name: typed.name.trim(),
    email: typed.email.trim(), order: Number(typed.order) };
  if (typed.id) edit.id = typed.id;
  if (typed.clear) edit.accessCode = "";
  else if (typed.code) edit.accessCode = typed.code;
  void close();
  await save(edit);
  if (props.work.badCode) await show();
}
function ask(person: Person) {
  const work = props.work;
  const rows = work.base?.held ?? [];
  work.form = undefined;
  leaving.value = { person, ids: affected(person.id, rows), fate: "",
    kept: rows.some(row => row.parent === person.id && row.protected) };
  return show();
}
async function remove() {
  const { person, ids, fate } = leaving.value!;
  const gone = fate === "delete" || !ids.length;
  await close();
  await save({ op: "removePerson", id: person.id, deleteIds: gone ? ids : [],
    assign: gone ? [] : ids.map(fieldId => ({ fieldId, ownerId: fate })) });
}
</script>

<template>
  <section>
    <h3 ref="heading" tabindex="-1">{{ words.title }}</h3>
    <p v-if="!people.length">{{ words.none }}</p>
    <section v-for="group in groups" :key="group[0].order">
      <h4>{{ words.turn(group[0].order) }}</h4>
      <p v-if="group.length > 1">{{ words.together }}</p>
      <ul>
        <li v-for="person in group" :id="`person-${person.id}`" :key="person.id" tabindex="-1">
          <p>
            <bdi>{{ called(person) }}</bdi> <bdi>{{ visible(person.email) }}</bdi> · {{ words.kinds[person.kind] }}
            <span v-if="person.role"> · <bdi>{{ words.role(visible(person.role)) }}</bdi></span>
            <span v-if="person.delivery && !person.embedded"> · {{ person.delivery === "both" ? "Email and text" : person.delivery === "text" ? "Text" : "Email" }} <bdi>{{ person.number }}</bdi></span>
            <span v-if="person.check"> · <bdi>{{ person.check }}</bdi></span>
            <span v-if="person.hasCode"> · {{ words.coded }}</span>
            <span v-if="person.embedded"> · {{ words.embedded }}</span>
          </p>
          <p v-if="person.incomplete">{{ words.incomplete }}</p>
          <p v-if="person.locked">{{ words.locked }}</p>
          <template v-else>
            <button type="button" :disabled="locked || !!form" @click="open(person)">{{ words.edit(called(person)) }}</button>
            <button v-if="allowed(work.base?.rights ?? [], 'delete') || !work.base?.held.some(row => row.parent === person.id)" type="button" :disabled="locked || !!form" @click="ask(person)">{{ words.remove(called(person)) }}</button>
          </template>
        </li>
      </ul>
    </section>
    <form v-if="form" @submit.prevent="apply">
      <fieldset :disabled="locked">
        <legend ref="panel" tabindex="-1">{{ form.id ? words.edit(visible(form.name)) : words.add }}</legend>
        <label>{{ words.kind }}
          <select v-model="form.kind" name="kind" :disabled="!!form.id">
            <option v-for="(text, kind) in words.kinds" :key="kind" :value="kind">{{ text }}</option>
          </select>
        </label>
        <label>{{ words.name }} <input v-model="form.name" name="name" autocomplete="off" /></label>
        <label>{{ words.email }} <input v-model="form.email" name="email" type="text" inputmode="email" autocomplete="off" /></label>
        <label>{{ words.order }} <input v-model="form.order" name="order" type="text" inputmode="numeric" autocomplete="off" /></label>
        <label>{{ words.code }} <input v-model="form.code" name="code" autocomplete="off" :disabled="form.clear" /></label>
        <p v-if="work.badCode" role="alert">{{ codeError }}</p>
        <template v-if="people.some(p => p.id === form?.id && p.hasCode)">
          <p>{{ words.keep }}</p>
          <label><input v-model="form.clear" name="clear" type="checkbox" /> {{ words.clear }}</label>
        </template>
        <p v-if="tried && !complete" role="alert">{{ words.invalid }}</p>
        <p v-if="form.warning" role="alert">{{ form.warning }}</p>
        <button>{{ words.apply }}</button>
        <button type="button" @click="close">{{ words.cancel }}</button>
      </fieldset>
    </form>
    <div v-else-if="leaving" ref="panel" role="group" tabindex="-1" aria-labelledby="leaving">
      <p id="leaving">{{ leaving.kept ? words.kept : words.removing(called(leaving.person)) }}</p>
      <p v-if="leaving.ids.length && !leaving.kept">{{ words.fields(leaving.ids.length) }}</p>
      <ul><li v-for="id in leaving.ids" :key="id">{{ id }}</li></ul>
      <template v-if="!leaving.kept">
        <label v-if="leaving.ids.length">{{ words.fate }}
          <select v-model="leaving.fate" name="fate">
            <option value="" disabled>{{ words.choose }}</option>
            <option v-for="heir in heirs" :key="heir.id" :value="heir.id">{{ words.give(called(heir)) }}</option>
            <option value="delete">{{ words.destroy }}</option>
          </select>
        </label>
        <button type="button" :disabled="locked || (!!leaving.ids.length && !leaving.fate)" @click="remove">{{ words.confirm }}</button>
      </template>
      <button type="button" @click="close">{{ words.cancel }}</button>
    </div>
    <p v-else-if="work.base?.workflow?.ruled">{{ words.locked }}</p>
    <button v-else type="button" :disabled="locked" @click="open()">{{ words.add }}</button>
  </section>
</template>
