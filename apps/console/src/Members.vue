<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref } from "vue";
import { LostSession, settingsRequest } from "./api";
import { discard, type Group, type Profile, type Member, type Grant, type Save } from "./members";
import { resetSettings, settings } from "./queue";
import { en } from "./strings";
import People from "./AccountPeople.vue";
import Groups from "./Groups.vue";
import SharedAccess from "./SharedAccess.vue";

defineProps<{ mail: boolean }>();
const emit = defineEmits<{ lost: []; refresh: []; close: [] }>();
const reasons: Record<string, string> = {
  "last-admin": "The account needs at least one active administrator.",
  known: "This address already belongs to an active, invited or closed member of this account.",
  seats: "There are no seats left in this account.",
  mails: "The hourly invitation limit has been reached. Try again later.",
  suspended: "This account is suspended. You can still read its details.",
  disabled: "The server operator has disabled this person.",
  "name-taken": "Another group already has this name.",
  "admin-group": "A group cannot have an administrator profile.",
  invalid: "Check the details and try again.",
};
const parts = ["People", "Groups", "Shared access"];
const part = computed(() => settings.value.part ?? "People");
const groups = ref<Group[]>([]);
const profiles = ref<Profile[]>([]);
const brands = ref<{ id: string; name: string }[]>([]);
const members = ref<Member[]>([]);
const grants = ref<Grant[]>([]);
const offset = ref(0);
const total = ref(0);
const filter = ref({ search: "", status: "" });
const busy = ref(false);
const status = ref("");
const error = ref("");
const version = ref(0);
let active = true;
onUnmounted(() => { active = false; });

async function request(path: string, method = "GET", revision?: string, body?: object) {
  const response = await settingsRequest("members", path, method, revision, JSON.stringify(body));
  settings.value.unsure = false;
  if (response.ok) return response;
  const reason = (await response.json().catch(() => null))?.reason;
  if (response.status === 401) throw new LostSession();
  if (response.status === 403 && !reason) throw new LostSession("403");
  if (response.status === 412) throw "Something changed. Load again before making this change.";
  throw Object.hasOwn(reasons, reason) ? reasons[reason] : "The request failed. Please try again.";
}
async function run(task: () => Promise<void>) {
  if (busy.value) return;
  busy.value = true;
  error.value = status.value = "";
  try { await task(); }
  catch (e) {
    if (!active) return;
    if (e instanceof LostSession) return e.message === "403" ? emit("refresh") : emit("lost");
    error.value = typeof e === "string" ? e : "Could not reach the server. Please try again.";
  } finally {
    busy.value = false;
    await nextTick();
    if (active) document.getElementById(error.value ? "member-error" : "part")?.focus();
  }
}
async function load() {
  if (part.value !== "Shared access") {
    const data = await (await request("groups")).json();
    groups.value = data.groups;
    profiles.value = data.profiles;
    brands.value = data.brands ?? [];
  }
  if (part.value !== "Groups") {
    const path = part.value === "People" ? "members?" + new URLSearchParams(filter.value) + "&" : "grants?";
    const data = await (await request(path + "offset=" + offset.value)).json();
    total.value = data.total;
    members.value = data.members ?? [];
    grants.value = data.grants ?? [];
  }
  version.value++;
}
function show(name: string, start = 0, query = filter.value) {
  if (busy.value || !discard()) return;
  resetSettings(name);
  offset.value = start;
  filter.value = query;
  version.value = 0;
  void run(load);
}
const save: Save = (path, method, message, revision, body, leave) => run(async () => {
  const form = settings.value;
  form.unsure = true;
  await request(path, method, revision, body);
  if (settings.value === form) resetSettings(form.part);
  if (!active) return;
  if (leave) return emit("refresh");
  status.value = message;
  version.value = 0;
  await load();
});
onMounted(async () => {
  const unsure = settings.value.unsure;
  await run(load);
  if (unsure && active) error.value ||= en.settingsUnsure;
});
</script>

<template>
  <section class="members">
    <h2>Manage people</h2>
    <nav aria-label="Manage people">
      <a v-for="name in parts" :key="name" href="#part" :aria-current="part === name ? 'page' : undefined"
        @click.prevent="show(name)">{{ name }}</a>
    </nav>
    <p role="status">{{ busy ? "Working…" : status }}</p>
    <p v-if="error" id="member-error" tabindex="-1" role="alert">{{ error }}
      <button @click="show(part, offset)">Load again</button>
    </p>
    <h3 id="part" tabindex="-1">{{ part }}</h3>
    <fieldset :disabled="busy">
      <template v-if="version">
        <People v-if="part === 'People'" :key="version" :rows="members" :groups :profiles :save :mail :filter
          @search="show(part, 0, $event)" />
        <Groups v-else-if="part === 'Groups'" :key="version" :groups :profiles :brands :save />
        <SharedAccess v-else :rows="grants" :save />
        <template v-if="part !== 'Groups'">
          <p>{{ total }} in total</p>
          <button v-if="offset" @click="show(part, offset - 50)">Previous</button>
          <button v-if="offset + 50 < total" @click="show(part, offset + 50)">Next</button>
        </template>
      </template>
      <button @click="discard() && emit('close')">Back to envelopes</button>
    </fieldset>
  </section>
</template>

<style scoped>
nav { display: flex; gap: 1rem; flex-wrap: wrap; }
</style>
