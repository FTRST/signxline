<script setup lang="ts">
import { allowed } from "./rights";
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { act } from "./actions";
import { LostSession, Refused, review, type Proposal, type Delivery, type MailInfo, type Problem, type Review, type Snapshot } from "./api";
import { label, localInstant, zone } from "./display";
import { changed, flush, work as current, type Work } from "./queue";
import { en, effect, kinds, labels, place } from "./strings";
import { reveal, visible } from "./switch";
import Banner from "./Banner.vue";
import { shown } from "./visit";

const props = defineProps<{ work: Work; proposal?: Proposal }>();
const proposed = computed<Proposal>(() => props.proposal ?? { action: "send" });
const button = computed(() => {
  const p = proposed.value;
  if (p.action === "move" || p.action === "restore") return en[p.action];
  if (p.action === "correct") return p.resend ? words.bothActions : words.apply;
  return p.action === "void" ? words.void : words.resend;
});
const emit = defineEmits<{ unavailable: []; lost: []; stale: []; close: []; show: [problem: Problem]; sent: [snapshot: Snapshot] }>();
const count = new Intl.NumberFormat();
const words = {
  cancel: "Cancel", now: "Right away", revised: "The action changed. Check the new review.",
  apply: "Apply", bothActions: "Apply and resend", void: "Void envelope", resend: "Resend invitations",
  action: {
    unknown: "The outcome is unknown. Try again to check before repeating the same request.",
    expired: "The receipt expired. Check the envelope before trying again.", sending: "Applying…",
  },
  title: "Review before sending", back: "Back to editing", again: "Review again", nothing: "Nothing has been sent.",
  phases: {
    saving: "Saving your changes…", preparing: "The files are being prepared. The review starts by itself.",
    asking: "Checking the envelope…", done: "",
    unsaved: "Some changes are not saved yet. Go back and apply or discard them.",
    changed: "The envelope has changed since this review.",
    sending: "Sending…", unknown: "No answer came from the server. The envelope may or may not have been sent. “Try again” asks first and never sends it twice.",
    expired: "It can't be found out here any more whether the envelope was sent. Look at its status, then review it again.",
    failed: "The review could not be made.", busy: "The server is busy. Try again in a moment.",
  },
  ready: "The envelope can be sent as shown here.",
  differs: "Something has changed since the last review, so nothing was sent. This is the new one.",
  seen: "I have checked this", unseen: "Check every point above first.", retry: "Try again",
  confirm: "Send now", plan: "Schedule delivery",
  planned: (at: string) => `Nobody is invited before ${at}.`,
  paused: "Nobody is invited until you end the pause.", both: "The pause has to be ended as well.",
  errors: "This has to be put right first", show: "Show",
  envelope: { noFiles: "There is no file.", noPeople: "There is nobody who has to act.",
    requiredCustomField: "The application or an administrator must fill in this required account field before sending.",
    datePassed: "The time it was planned to be sent at has passed. Set a new one where the envelope was made.",
    ENVELOPE_IS_INCOMPLETE: "Something is missing in the envelope.",
    ENVELOPE_INVALID_STATUS: "This can't be done in the present state of the envelope." },
  file: { waiting: "is not prepared yet.", failed: "could not be prepared.",
    PDF_VALIDATION_FAILED: "can't be completed: a text in it or in its fields can't be drawn." },
  person: { role: "has a role without a name or an email address.",
    INVALID_EMAIL_ADDRESS_FOR_RECIPIENT: "needs a valid email address.",
    RECIPIENT_UPDATE_FAILED: "has already opened or finished it and can't be changed.",
    ENVELOPE_INVALID_STATUS: "can't have a turn before somebody who has already opened it." },
  field: { clipped: "The text doesn't fit into the field, not even in the smallest size. Make the field larger or the text shorter." },
  text: { missing: "may be the missing text that caused preparation to fail." },
  other: (code: string) => `The server refused it: ${code}`,
  warnings: "Please check", overlap: "This field overlaps another one.",
  files: "Files", pages: (n: number) => n === 1 ? "1 page" : `${count.format(n)} pages`,
  turns: "Who acts, and what they are told", turn: (n: number) => `Turn ${count.format(n)}`,
  kinds: { signer: "Signs", carbonCopy: "Gets a copy", certifiedDelivery: "Has to view it" },
  methods: {
    text: "Invited by text.", both: "Invited by email and text.",
    whatsapp: "Invited by WhatsApp.", bothWhatsapp: "Invited by email and WhatsApp.",
    mail: "Invited by email.", host: "Their host is invited by email and hands over the device.",
    application: "Gets no invitation. Your own application has to open the signing page for them.",
    copy: "Gets no invitation.", decided: "Invited once the answers decide who it is.",
  },
  code: "Has to enter an access code.", held: (n: number) => n === 1 ? "1 field" : `${count.format(n)} fields`,
  fields: "Fields", noFields: "No fields.",
  copied: "Gets a link to the completed files.", uncopied: "Doesn't get a link to the completed files.",
  subject: "Subject", body: "Message",
  mails: "Messages", when: { soon: "Within a few minutes, unless the application opens the page itself", maybe: "Only if the rule selects this person", now: "Right after sending", later: "When their turn comes", end: "Once everybody is done" },
  nobody: "None.", someone: "Not known yet",
  mail: { voided: "Notice that it is void", invitation: "Invitation", completed: "Completed files" },
  deadlines: "Deadlines", due: { purge: en.purge, reminder: "Reminder", warning: "Expiry warning", send: "Will be sent", resume: "Pause ends", expire: "Expires" },
  counted: "The time until it expires is counted from now here, but starts when the envelope is sent.",
};
type Phase = keyof typeof words.phases;
const phases = computed(() => props.proposal ? { ...words.phases, ...words.action } : words.phases);
const phase = ref<Phase>("saving");
const made = ref<Review>();
const differs = ref(false);
const seen = ref<string[]>([]);
const alarming = computed(() => ["failed", "busy", "unsaved", "changed", "unknown", "expired"].includes(phase.value));
const heading = ref<HTMLElement>();
const errors = ref<HTMLElement>();
const root = ref<HTMLElement>();
const base = computed(() => props.work.base);
const permitted = computed(() => {
  const rights = base.value?.rights ?? [];
  const action = props.proposal?.action ?? "send";
  return allowed(rights, action) || (action === "move" && allowed(rights, "discard"));
});
const preparing = computed(() => !!base.value?.documents.some(d => d.state === "waiting" && !d.remedy));

let active = true;
let runs = 0;
async function run() {
  const mine = ++runs;
  const stopped = () => !active || mine !== runs;
  made.value = undefined;
  seen.value = [];
  if (props.work.action) return void (phase.value = "unknown");
  phase.value = "saving";
  try {
    await flush(props.work.id);
    if (stopped()) return;
    const now = current(props.work.id);
    if (!now || (!props.proposal && changed(now))) return void (phase.value = "unsaved");
    if (!props.proposal && preparing.value) return void (phase.value = "preparing");
    phase.value = "asking";
    const revision = now.revision;
    const answer = await review({ id: now.id, revision, proposal: proposed.value });
    if (stopped()) return;
    if (current(now.id)?.revision !== revision) return void (phase.value = "changed");
    made.value = answer;
    phase.value = "done";
    if (answer.errors.length) {
      await nextTick();
      // Whoever went on elsewhere hears of it, but keeps typing there.
      const now = document.activeElement;
      if (!now || now === document.body || root.value?.contains(now)) reveal(errors.value);
    }
  } catch (error) {
    if (stopped()) return;
    if (error instanceof LostSession) return emit("lost");
    phase.value = "failed";
    if (!(error instanceof Refused)) return;
    if (error.code === "ENVELOPE_DOES_NOT_EXIST") return emit("unavailable");
    if (error.status === 503) phase.value = "busy";
    else if (error.final) {
      phase.value = "changed";
      emit("stale");
    }
  }
}
async function confirm(again = false) {
  const { work: item } = props;
  const token = made.value?.token;
  if (phase.value === "sending" || (!again && !token)) return;
  runs++;
  phase.value = "sending";
  const proposal = proposed.value;
  try {
    const outcome = await act(item, again ? undefined
      : { id: item.id, revision: item.revision, action: proposal.action, confirmation: { proposal, token: token!, acknowledged: seen.value } });
    if (!active) return;
    if (typeof outcome === "object") return emit("sent", outcome);
    made.value = undefined;
    phase.value = outcome;
  } catch (error) {
    if (!active) return;
    if (error instanceof LostSession) return emit("lost");
    if (error instanceof Refused && error.code === "ENVELOPE_DOES_NOT_EXIST") return emit("unavailable");
    // It was refused for good. A new review says why, or shows what is different.
    differs.value = true;
    if (error instanceof Refused && error.code !== "REVIEW_CHANGED") {
      emit("stale");
      made.value = undefined;
      phase.value = "changed";
    }
    if (!props.proposal || phase.value !== "changed") await run();
  }
  await nextTick();
  reveal(heading.value);
}
watch(preparing, now => { if (!now && phase.value === "preparing") void run(); });
// What somebody else saved isn't what was reviewed.
watch(() => props.work.revision, () => {
  if (phase.value !== "done") return;
  made.value = undefined;
  phase.value = "changed";
});
onMounted(() => { reveal(heading.value); void run(); });
onUnmounted(() => { active = false; });

const person = (id: string) => base.value?.people.find(p => p.id === id);
const called = (id: string) => visible(person(id)?.name || person(id)?.role || id);
const fieldsOf = (id: string) => base.value?.fields.filter(f => f.ownerId === id) ?? [];
function field(id: string) {
  const found = base.value?.fields.find(f => f.id === id);
  return found ? `${label(kinds, found.type)} · ${called(found.ownerId)} · ${place.page(found.page)}` : visible(id);
}
function about({ target, path }: Problem) {
  if (target === "envelope" && path) return visible(path);
  if (target === "file") return visible(base.value?.documents.find(d => d.id === path)?.name ?? path);
  if (target === "person") return called(path);
  if (target === "field") return field(path);
  if (target === "text") return `“${visible(base.value?.missing.find(m => m.id === path)?.query ?? path)}”`;
  return "";
}
function said({ target, message }: Problem) {
  const known: Record<string, string> = words[target];
  return Object.hasOwn(known, message) ? known[message] : words.other(visible(message));
}
const plan = computed(() => made.value?.deadlines.find(d => d.kind === "send"));
const pause = computed(() => !!base.value?.workflow.pauses.some(p => p.order === undefined));
/** The server's warnings are `kind:id`. */
const warnings = computed(() => (made.value?.warnings ?? []).map(key => {
  const [kind, id] = key.split(":");
  return { key, text: kind === "overlap" ? words.overlap : visible(kind), problem: { target: "field", path: id, message: kind } as Problem };
}));
/** Messages to a phone don't have the sender's words. */
const mailed = (one: Delivery) => ![one.method, person(one.id)?.delivery].some(way => way === "text" || way === "whatsapp");
const groups = computed(() => {
  const all = new Map<number, Delivery[]>();
  for (const one of made.value?.delivery ?? []) all.set(one.order, [...all.get(one.order) ?? [], one]);
  return [...all];
});
const mails = computed(() => (["now", "soon", "later", "end", "maybe"] as const).map(when =>
  ({ when, rows: made.value?.mail.filter(m => m.when === when) ?? [] as MailInfo[] }))
  .filter(({ when, rows }) => rows.length || (props.proposal ? when === "now" : when !== "maybe" && when !== "soon")));
</script>

<template>
  <section ref="root">
    <h3 ref="heading" tabindex="-1">{{ proposal ? button : words.title }}</h3>
    <p v-if="!proposal && base && allowed(base.rights, 'messages')">Brand · <bdi>{{ base.brand ? visible(base.brand.name) : "None (signxline)" }}</bdi></p>
    <Banner v-if="shown" :visit="shown" />
    <p v-if="!proposal">{{ words.nothing }}</p>
    <button type="button" :disabled="phase === 'sending' || phase === 'unknown'" @click="emit('close')">{{ proposal && proposal.action !== "correct" && proposal.action !== "void" ? words.cancel : words.back }}</button>
    <p v-if="differs && phase === 'done'" role="alert">{{ proposal ? words.revised : words.differs }}</p>
    <p :role="alarming ? 'alert' : 'status'">
      {{ phases[phase] }}
      <template v-if="!proposal && made?.token && phase === 'done'">{{ words.ready }}</template>
    </p>
    <button v-if="phase === 'unknown'" type="button" @click="confirm(true)">{{ words.retry }}</button>
    <button v-else-if="alarming" type="button" @click="run">{{ words.again }}</button>
    <template v-if="made && base">
      <section v-if="made.errors.length" ref="errors" tabindex="-1" role="alert">
        <h4>{{ words.errors }}</h4>
        <ul>
          <li v-for="(problem, i) in made.errors" :key="i">
            <bdi v-if="about(problem)">{{ about(problem) }}</bdi> {{ said(problem) }}
            <button v-if="problem.target !== 'envelope'" type="button" :aria-label="`${words.show}: ${about(problem)}`" @click="emit('show', problem)">{{ words.show }}</button>
          </li>
        </ul>
      </section>
      <template v-else>
        <section v-if="warnings.length">
          <h4>{{ words.warnings }}</h4>
          <ul>
            <li v-for="warning in warnings" :key="warning.key">
              <bdi>{{ about(warning.problem) }}</bdi>: {{ warning.text }}
              <button type="button" :aria-label="`${words.show}: ${about(warning.problem)}`" @click="emit('show', warning.problem)">{{ words.show }}</button>
              <label><input v-model="seen" type="checkbox" :value="warning.key" /> {{ words.seen }}</label>
            </li>
          </ul>
        </section>
        <template v-if="!proposal">
        <h4>{{ words.files }}</h4>
        <ol><li v-for="file in base.documents" :key="file.id"><bdi>{{ visible(file.name) }}</bdi> · {{ words.pages(file.pages) }}</li></ol>
        <h4>{{ words.turns }}</h4>
        <section v-for="[order, people] in groups" :key="order">
          <h5>{{ words.turn(order) }}</h5>
          <ul>
            <li v-for="one in people" :key="one.id">
              <p>
                <strong><bdi>{{ called(one.id) }}</bdi></strong>
                <template v-if="person(one.id)"> · {{ words.kinds[person(one.id)!.kind] }}</template>
                <template v-if="person(one.id)?.role"> · <bdi>{{ visible(person(one.id)!.role!) }}</bdi></template>
              </p>
              <p>{{ label(words.methods, one.method) }} <bdi>{{ person(one.id)?.number }}</bdi> <bdi>{{ person(one.id)?.check }}</bdi> <template v-if="person(one.id)?.hasCode">{{ words.code }}</template>
                <template v-if="one.method !== 'decided'">{{ one.completionCopy ? words.copied : words.uncopied }}</template></p>
              <dl v-if="mailed(one)">
                <dt>{{ words.subject }}</dt><dd><bdi>{{ visible(one.subject) }}</bdi></dd>
                <template v-if="one.body"><dt>{{ words.body }}</dt><dd class="body"><bdi>{{ one.body }}</bdi></dd></template>
              </dl>
              <details v-if="fieldsOf(one.id).length">
                <summary>{{ words.held(fieldsOf(one.id).length) }}</summary>
                <ul><li v-for="f in fieldsOf(one.id)" :key="f.id">{{ label(kinds, f.type) }} · {{ place.page(f.page) }}</li></ul>
              </details>
              <p v-else-if="person(one.id)?.eligible">{{ words.noFields }}</p>
            </li>
          </ul>
        </section>
        </template>
        <h4>{{ words.mails }}</h4>
        <template v-for="{ when, rows } in mails" :key="when">
          <h5>{{ proposal && when === 'now' ? words.now : words.when[when] }}</h5>
          <p v-if="!rows.length">{{ words.nobody }}</p>
          <ul v-else>
            <li v-for="(row, i) in rows" :key="i">
              {{ label(words.mail, row.kind) }} {{ row.channel === "whatsapp" ? "by WhatsApp" : row.channel === "text" ? "by text" : "by mail" }}: <bdi>{{ row.name ? visible(row.name) : words.someone }}</bdi> <span v-if="row.members !== undefined">({{ row.members }} {{ row.members === 1 ? "member" : "members" }})</span> <bdi v-if="row.email">{{ visible(row.email) }}</bdi>
            </li>
          </ul>
        </template>
        <template v-if="!proposal || proposal.action === 'move' && made.deadlines.length">
        <h4>{{ words.deadlines }}</h4>
        <p v-for="(due, i) in made.deadlines" :key="i">{{ label(words.due, due.kind) }}<template v-if="due.person"> · <bdi>{{ visible(due.person) }}</bdi></template>: <time :datetime="due.at">{{ localInstant(due.at, zone) }}</time></p>
        </template>
        <template v-if="!proposal">
        <p v-if="made.deadlines.some(d => d.kind === 'expire')">{{ words.counted }}</p>
        <p>{{ labels.notices }}: {{ effect(made.notice ?? base.notice, made.notice ?? base.defaults).join(" ") }}</p>
        <p v-if="plan">{{ words.planned(localInstant(plan.at, zone)) }} <template v-if="pause">{{ words.both }}</template></p>
        <p v-else-if="pause">{{ words.paused }}</p>
        </template>
        <button v-if="permitted" type="button" :disabled="!made.token || (proposal?.action === 'resend' && !made.mail.length) || phase !== 'done' || seen.length < warnings.length"
          :aria-describedby="seen.length < warnings.length ? 'unseen' : undefined" @click="confirm()">{{ proposal ? button : plan ? words.plan : words.confirm }}</button>
        <span v-if="seen.length < warnings.length" id="unseen"> {{ words.unseen }}</span>
      </template>
    </template>
  </section>
</template>

<style scoped>
.body { white-space: pre-wrap; }
dd { overflow-wrap: anywhere; }
button { min-height: 2.75rem; }
label { display: block; }
</style>
