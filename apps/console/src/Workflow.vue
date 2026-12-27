<script setup lang="ts">
import { computed } from "vue";
import type { Clock, Snapshot } from "./api";
import { label, localInstant, zone } from "./display";
import { effect, labels } from "./strings";
import { visible } from "./switch";

const props = defineProps<{ snapshot: Snapshot; editing: boolean }>();
const count = new Intl.NumberFormat();
const words = {
  title: "Rules of this envelope", fixed: "They were set outside of this page and can't be changed here.",
  locks: {
    bulk: "Copies of this envelope are still being made for a bulk send. It can be viewed, but not changed, until the last one is done.",
    unknown: "This envelope has rules that this version doesn't know. It can be viewed, but not changed.",
  },
  bulk: { source: "Copies of this envelope were sent in bulk.", copy: "A bulk send made this envelope." },
  visit: (host: string, signer: string) => `${signer} signs in person with ${host}.`,
  access: "Who sees which document", none: "None",
  pauses: "Pauses", start: "Before anybody is invited", turn: (n: number) => `Before turn ${count.format(n)}`,
  sender: "until the sender goes on", decided: "until the answers decide who signs",
  after: (span: string) => `for ${span}`, until: (at: string) => `until ${at}`,
  days: (n: number, rest: string) => `${n === 1 ? "1 day" : `${count.format(n)} days`} ${rest}`,
  schedule: "Planned sending", scheduled: { delay: (span: string) => `${span} after it is sent off`, at: (at: string) => at },
  branches: "Who signs depends on earlier answers",
  branch: (signer: string, slot: string) => `${signer} signs as ${slot}, if:`,
  premise: (person: string, field: string, operator: string, value: string) => `${person} · ${field} · ${operator} ${value}`,
  due: { reminder: "Reminder", warning: "Expiry warning", send: "Will be sent", resume: "Pause ends", expire: "Expires" },
};
const info = computed(() => props.snapshot.workflow);
const locks = computed(() => props.snapshot.locks.map(lock => label(words.locks, lock.reason)));
const ruled = computed(() => {
  const { visits, access, pauses, schedule, branches } = info.value;
  return !!(visits.length || access || pauses.length || schedule || branches.length);
});
const name = (id: string) => visible(props.snapshot.people.find(p => p.id === id)?.name || id);
const seen = computed(() => props.snapshot.people.map(person => ({
  person, files: props.snapshot.documents.filter(d => info.value.access?.some(a => a.personId === person.id && a.documentId === d.id)),
})));
function span(delay: string) {
  const [days, rest] = delay.includes(".") ? delay.split(".") : ["0", delay];
  return Number(days) ? words.days(Number(days), rest) : rest;
}
const wait = (clock: Clock, as: { delay: (span: string) => string; at: (at: string) => string }) =>
  clock.at ? as.at(localInstant(clock.at, zone)) : as.delay(span(clock.delay ?? ""));
</script>

<template>
  <p v-for="text in locks" :key="text" role="status">{{ text }}</p>
  <p v-if="info.bulk">{{ label(words.bulk, info.bulk) }}</p>
  <template v-if="!editing">
    <h3>{{ labels.notices }}</h3>
    <p>{{ effect(snapshot.notice, snapshot.defaults).join(" ") }}</p>
  </template>
  <p v-for="(due, i) in info.due" :key="i">{{ label(words.due, due.kind) }}<template v-if="due.person"> · <bdi>{{ visible(due.person) }}</bdi></template>: <time :datetime="due.at">{{ localInstant(due.at, zone) }}</time></p>
  <section v-if="ruled">
    <h3>{{ words.title }}</h3>
    <p>{{ words.fixed }}</p>
    <p v-for="(visit, i) in info.visits" :key="i"><bdi>{{ words.visit(visible(visit.host), visible(visit.signer)) }}</bdi></p>
    <template v-if="info.schedule">
      <h4>{{ words.schedule }}</h4>
      <p>{{ wait(info.schedule, words.scheduled) }}</p>
    </template>
    <template v-if="info.pauses.length">
      <h4>{{ words.pauses }}</h4>
      <ul>
        <li v-for="pause in info.pauses" :key="pause.order ?? 0">
          {{ pause.order === undefined ? words.start : words.turn(pause.order) }}
          <span v-if="pause.decided">{{ words.decided }}</span>
          <span v-if="pause.clock"> {{ wait(pause.clock, { delay: words.after, at: words.until }) }}</span>
          <span v-else-if="!pause.decided">{{ words.sender }}</span>
        </li>
      </ul>
    </template>
    <template v-if="info.access">
      <h4>{{ words.access }}</h4>
      <dl v-for="{ person, files } in seen" :key="person.id">
        <dt><bdi>{{ name(person.id) }}</bdi></dt>
        <dd v-for="file in files" :key="file.id"><bdi>{{ visible(file.name) }}</bdi></dd>
        <dd v-if="!files.length">{{ words.none }}</dd>
      </dl>
    </template>
    <template v-if="info.branches.length">
      <h4>{{ words.branches }}</h4>
      <div v-for="(branch, i) in info.branches" :key="i">
        <p><bdi>{{ words.branch(visible(branch.signer), name(branch.slot)) }}</bdi></p>
        <ul>
          <li v-for="(when, j) in branch.when" :key="j">
            <bdi>{{ words.premise(name(when.person), visible(when.field), visible(when.operator), visible(when.value ?? "")) }}</bdi>
          </li>
        </ul>
      </div>
    </template>
  </section>
</template>
