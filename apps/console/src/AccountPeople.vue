<script setup lang="ts">
import { ref } from "vue";
import { visible } from "./switch";
import { label } from "./display";
import { discard, editor, type Member, type Group, type Profile, type Save } from "./members";

const props = defineProps<{ rows: Member[]; groups: Group[]; profiles: Profile[]; save: Save;
  mail: boolean; filter: { search: string; status: string } }>();
defineEmits<{ search: [query: { search: string; status: string }] }>();
const query = ref({ ...props.filter });
const states = { Active: "Active", ActivationSent: "Invited", Closed: "Closed", Disabled: "Disabled" };
const { draft, open } = editor<Member>();
const notice = props.mail ? "Invitation mail queued." :
  "The operator can make the invitation link with signxline user activate.";
const warning = " You will lose access to this page.";
function invite() {
  open({ id: "", name: "", email: "", status: "", profile: 0, groups: [], admin: false, self: false, invited: true, revision: "" });
}
function submit(m: Member) {
  const body = { profile: m.profile, groups: m.groups };
  if (!m.id) return props.save("members", "POST", notice, undefined, { ...body, name: m.name, email: m.email });
  const leave = m.self && m.admin && !props.profiles.find(p => p.id === m.profile)?.admin;
  if (leave && !confirm("Give up your administrator rights?" + warning)) return;
  props.save("members/" + m.id, "PATCH", "Member saved.", m.revision, body, leave);
}
function act(m: Member, action: "close" | "reopen" | "resend") {
  if (!discard()) return;
  if (action === "close" && !confirm("Close this membership? Signing in to this account and shared access to and from this person will end. Envelopes already sent will continue." + (m.self ? warning : ""))) return;
  props.save("members/" + m.id + "/" + action, "POST", action === "resend" || action === "reopen" && m.invited ? notice :
    action === "close" ? "Membership closed." : "Membership opened.", m.revision, undefined, m.self && action === "close");
}
</script>

<template>
  <template v-if="!draft">
    <form @submit.prevent="$emit('search', { ...query })">
      <label>Name or email <input type="search" v-model="query.search"></label>
      <label>Status <select v-model="query.status">
        <option value="">All</option>
        <option v-for="(name, key) in states" :key :value="key">{{ name }}</option>
      </select></label>
      <button>Search</button>
    </form>
    <button @click="invite">Invite</button>
    <ul>
      <li v-for="m in rows" :key="m.id">
        <button @click="open(m)">Edit <bdi>{{ visible(m.name) }}</bdi></button>
        <bdi>{{ visible(m.email) }}</bdi> · {{ label(states, m.status) }} ·
        <bdi>{{ visible(profiles.find(p => p.id === m.profile)?.name ?? "Unknown profile") }}</bdi>
        <span v-for="g in groups.filter(g => m.groups.includes(g.id))" :key="g.id"> · <bdi>{{ visible(g.name) }}</bdi></span>
      </li>
    </ul>
  </template>
  <template v-else>
    <p v-if="draft.id"><bdi>{{ visible(draft.name) }}</bdi> · <bdi>{{ visible(draft.email) }}</bdi> · {{ label(states, draft.status) }}</p>
    <p v-if="draft.status === 'Disabled'">The server operator has disabled this person.</p>
    <template v-else>
      <form v-if="draft.status !== 'Closed'" @submit.prevent="submit(draft)">
        <template v-if="!draft.id">
          <label>Name <input required v-model="draft.name"></label>
          <label>Email address <input required type="email" v-model="draft.email"></label>
        </template>
        <label>Profile <select required v-model="draft.profile">
          <option disabled :value="0">Choose a profile</option>
          <option v-for="p in profiles" :key="p.id" :value="p.id" dir="auto">{{ visible(p.name) }}</option>
        </select></label>
        <fieldset>
          <legend>Groups</legend>
          <label v-for="g in groups.filter(g => g.kind === 'custom')" :key="g.id">
            <input type="checkbox" v-model="draft.groups" :value="g.id"> <bdi>{{ visible(g.name) }}</bdi>
          </label>
        </fieldset>
        <button :disabled="!draft.profile">{{ draft.id ? "Save member" : "Send invitation" }}</button>
      </form>
      <button v-if="draft.status === 'ActivationSent'" @click="act(draft, 'resend')">Send again</button>
      <button v-if="['ActivationSent', 'Active'].includes(draft.status)" @click="act(draft, 'close')">Close</button>
      <button v-if="draft.status === 'Closed'" @click="act(draft, 'reopen')">Open again</button>
    </template>
    <button @click="open()">Back to people</button>
  </template>
</template>
