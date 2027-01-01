<script setup lang="ts">
import { visible } from "./switch";
import { discard, editor, type Group, type Profile, type Save } from "./members";

const props = defineProps<{ groups: Group[]; profiles: Profile[]; brands: { id: string; name: string }[]; save: Save }>();
const { draft, open } = editor<Group>();
function submit(g: Group) {
  props.save(g.id ? "groups/" + g.id : "groups", g.id ? "PATCH" : "POST", "Group saved.", g.revision,
    { name: g.kind === "custom" ? g.name : undefined, profile: g.profile,
      brands: props.brands.length ? g.brands : undefined });
}
function remove(g: Group) {
  if (discard() && confirm("Delete this group? Its members will lose the rights that only this group gave them."))
    props.save("groups/" + g.id, "DELETE", "Group deleted.", g.revision);
}
</script>

<template>
  <template v-if="!draft">
    <button @click="open({ id: 0, kind: 'custom', name: '', profile: null, members: 0, revision: '', brands: [] })">New group</button>
    <ul>
      <li v-for="g in groups" :key="g.id">
        <bdi v-if="g.kind === 'administrators'">{{ visible(g.name) }}</bdi>
        <button v-else @click="open(g)">Edit <bdi>{{ visible(g.name) }}</bdi></button>
        · Members {{ g.members }} · <bdi>{{ visible(profiles.find(p => p.id === g.profile)?.name ?? "No profile") }}</bdi>
      </li>
    </ul>
  </template>
  <template v-else>
    <form @submit.prevent="submit(draft)">
      <label v-if="draft.kind === 'custom'">Group name <input required v-model="draft.name"></label>
      <bdi v-else>{{ visible(draft.name) }}</bdi>
      <label>Profile <select v-model="draft.profile">
        <option :value="null">No profile</option>
        <option v-for="p in profiles.filter(p => !p.admin)" :key="p.id" :value="p.id" dir="auto">{{ visible(p.name) }}</option>
      </select></label>
      <fieldset v-if="brands.length && draft.brands">
        <legend>Brands</legend>
        <p>Only the members of its groups can choose a brand. A brand without a group and a default brand are for everybody.</p>
        <label v-for="b in brands" :key="b.id" class="choice"><input type="checkbox" v-model="draft.brands" :value="b.id"> <bdi>{{ visible(b.name) }}</bdi></label>
      </fieldset>
      <button>Save group</button>
    </form>
    <button v-if="draft.id && draft.kind === 'custom'" @click="remove(draft)">Delete group</button>
    <button @click="open()">Back to groups</button>
  </template>
</template>

<style scoped>
.choice { display: flex; align-items: center; gap: .5rem; }
.choice input { flex: none; margin: 0; }
</style>
