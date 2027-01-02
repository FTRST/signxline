<script setup lang="ts">
import { checks, details, invitations, codeError } from "./strings";
import { allowed } from "./rights";
import { computed, nextTick, ref } from "vue";
import { affected, LostSession, turns, type Edit, type Person, type PersonEdit } from "./api";
import { contact, sameContact, enqueue, flush, ready, type Work } from "./queue";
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
  delivery: "Send the invitation by", address: "Number for messages", country: "Country code", number: "Phone number",
  check: "Phone check", numbers: "Numbers for the check", addNumber: "Add a number",
  hint: "Start with + and the country code. Without + we use country code 1.",
  entry: (i: number) => `Number ${i + 1}`, drop: (i: number) => `Remove number ${i + 1}`,
  bad: "Check the country code and phone number.",
  apply: "Apply", cancel: "Cancel",
  invalid: "Enter a name and a turn of 1 or more. Give an email address unless sending by text or WhatsApp alone.",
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
const current = computed(() => people.value.find(p => p.id === form.value?.id));
const sms = computed(() => props.work.base?.allowSmsDelivery);
const whatsapp = computed(() => props.work.base?.allowWhatsappDelivery);
const offered = (method: string) => method === "email" || !!(method.toLowerCase().endsWith("whatsapp") ? whatsapp.value : sms.value);
/** Without set-up nobody has to read about WhatsApp. */
const ways = computed(() => Object.entries(invitations).filter(([method]) => offered(method) || method === current.value?.delivery
  || !method.toLowerCase().endsWith("whatsapp")));
const auth = computed(() => props.work.base?.allowPhoneAuthentication);

async function numberAt(index?: number) {
  const numbers = form.value!.numbers;
  if (index === undefined) numbers.push("");
  else numbers.splice(index, 1);
  const work = props.work;
  work.badNumber = undefined;
  await nextTick();
  document.getElementById(`check-${Math.min(index ?? numbers.length, numbers.length - 1)}`)?.focus();
}
const leaving = ref<{ person: Person; ids: string[]; kept: boolean; fate: string }>();
const tried = ref(false);
const heading = ref<HTMLElement>();
const panel = ref<HTMLElement>();
const heirs = computed(() => people.value.filter(p => p.eligible && p.id !== leaving.value?.person.id));
const called = (person: Person) => visible(person.name || person.role || person.id);
// The server decides. This only catches what is plainly unfinished.
const complete = computed(() => !!form.value?.name.trim() && (/^[^\s@]+@[^\s@]+$/.test(form.value.email.trim())
  || (!form.value.email.trim() && ["text", "whatsapp"].includes(form.value.delivery)))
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
  work.badNumber = undefined;
  work.form = { ...contact(person), before: JSON.stringify(person), id: person?.id, kind: person?.kind ?? "signer", name: person?.name ?? "", email: person?.email ?? "",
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
      typed.warning = `Now ${called(now)} · ${visible(now.email)} · ${words.turn(now.order)} · ${details(now)}. Apply again to replace these details.`;
      return;
    }
  }
  if (!complete.value) return;
  const edit: PersonEdit = { op: "person", kind: typed.kind, name: typed.name.trim(),
    email: typed.email.trim(), order: Number(typed.order) };
  const now = current.value;
  if (now?.locked || props.work.base?.workflow?.ruled) {
    typed.warning = words.locked;
    return;
  }
  const delivery = typed.delivery === "email" ? { method: typed.delivery } : { method: typed.delivery, address: typed.address };
  if (offered(delivery.method) && !sameContact(now, { delivery })) edit.delivery = delivery;
  const check = typed.check === "none" ? { method: typed.check } : { method: typed.check, numbers: typed.numbers };
  if (typed.kind !== "carbonCopy" && (auth.value || check.method === "none") && !sameContact(now, { check })) edit.check = check;
  if (typed.id) edit.id = typed.id;
  if (typed.clear) edit.accessCode = "";
  else if (typed.code) edit.accessCode = typed.code;
  void close();
  await save(edit);
  if (props.work.badCode || props.work.badNumber !== undefined) {
    await show();
    panel.value?.closest("form")?.querySelector<HTMLElement>('[aria-invalid="true"]')?.focus();
  }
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
            <span v-if="person.delivery && (!person.embedded || person.number)"> · {{ invitations[person.delivery] }} <bdi>{{ person.number }}</bdi></span>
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
        <label v-if="sms || whatsapp || current?.address">{{ words.delivery }}
          <select v-model="form.delivery" name="delivery">
            <option v-for="[method, text] in ways" :key="method" :value="method"
              :disabled="!offered(method) && method !== current?.delivery">{{ text }}</option>
          </select>
        </label>
        <fieldset v-if="form.delivery !== 'email'" :disabled="!offered(form.delivery)">
          <legend>{{ words.address }}</legend>
          <label>{{ words.country }} <input v-model="form.address.countryCode" name="country" inputmode="tel" autocomplete="off"
            :aria-invalid="work.badNumber === -1" :aria-describedby="work.badNumber === -1 ? 'bad-address' : undefined" /></label>
          <label>{{ words.number }} <input v-model="form.address.number" name="number" inputmode="tel" autocomplete="off"
            :aria-invalid="work.badNumber === -1" :aria-describedby="work.badNumber === -1 ? 'bad-address' : undefined" /></label>
          <p v-if="work.badNumber === -1" id="bad-address" role="alert">{{ words.bad }}</p>
        </fieldset>
        <template v-if="form.kind !== 'carbonCopy' && (auth || current?.verification)">
          <label>{{ words.check }}
            <select v-model="form.check" name="check">
              <option v-for="(text, method) in checks" :key="method" :value="method"
                :disabled="!auth && method !== 'none' && method !== current?.verification?.method">{{ text }}</option>
            </select>
          </label>
          <fieldset v-if="form.check !== 'none'" :disabled="!auth">
            <legend>{{ words.numbers }}</legend>
            <p id="number-hint">{{ words.hint }}</p>
            <div v-for="(_, i) in form.numbers" :key="i">
              <label>{{ words.entry(i) }} <input :id="`check-${i}`" v-model="form.numbers[i]" :name="`check-${i}`"
                inputmode="tel" autocomplete="off" :aria-invalid="work.badNumber === i"
                :aria-describedby="work.badNumber === i ? 'number-hint bad-check' : 'number-hint'" /></label>
              <p v-if="work.badNumber === i" id="bad-check" role="alert">{{ words.bad }}</p>
              <button v-if="form.numbers.length > 1" type="button" @click="numberAt(i)">{{ words.drop(i) }}</button>
            </div>
            <button v-if="form.numbers.length < 5" type="button" @click="numberAt()">{{ words.addNumber }}</button>
          </fieldset>
        </template>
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
