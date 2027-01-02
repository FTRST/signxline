<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { LostSession, operatorRequest, type HostedAccount, type HostedRow } from "./api";
import { localInstant, zone } from "./display";
import { discard } from "./members";
import { editingSettings, resetSettings, settings } from "./queue";
import { en } from "./strings";
import { visible } from "./switch";

type Mode = "default" | "unlimited" | "limit";
interface Limit { field: string; mode: Mode; value: string }
type Draft = { kind: "limits"; id: string; limits: Limit[] }
  | { kind: "suspend"; id: string; level: "" | "sending" | "all"; reason: string };
const emit = defineEmits<{ lost: []; close: [] }>();
const reasons: Record<string, string> = {
  limit: "A limit is a whole number from 0 to 4294967295.",
  reason: "Give a reason of up to 500 characters, on one line.",
  organisation: "Your address belongs to an account with a login provider of its own. This page needs another user.",
  second_factor: "This page needs a second factor. Ask whoever runs the server to turn it on with “signxline user totp enable”, then sign in again.",
};
const names: Record<string, string> = {
  envelopes_per_month: "Envelopes a month",
  recipients_per_day: "Recipients a day",
  users: "Users",
  storage_mib: "Storage in MiB",
  api_calls_per_hour: "API calls an hour",
  api_calls_per_30_seconds: "API calls in 30 seconds",
};
const levels = { sending: "Sending is stopped", all: "Everything is stopped" };
const size = 50;
const rows = ref<HostedRow[]>();
const total = ref(0);
const offset = ref(0);
const filter = ref({ search: "", suspended: false });
const typed = ref({ search: "", suspended: false });
const account = ref<HostedAccount>();
const busy = ref(false);
const status = ref("");
const error = ref("");
const draft = computed(() => settings.value.draft as Draft | undefined);
watch(draft, value => {
  editingSettings.value = !!value && JSON.stringify(value) !== settings.value.original;
}, { deep: true, immediate: true, flush: "sync" });
let active = true;
onUnmounted(() => { active = false; });

const heading = computed(() => !account.value ? "All accounts" : draft.value?.kind === "limits" ? "Change limits"
  : draft.value ? "Suspend account" : "Account");
async function focus(id: string) {
  await nextTick();
  if (active) document.getElementById(id)?.focus();
}
async function run(task: () => Promise<void>) {
  if (busy.value) return;
  busy.value = true;
  error.value = status.value = "";
  try { await task(); }
  catch (e) {
    if (!active) return;
    if (e instanceof LostSession) return emit("lost");
    const { status: code = 0, reason = "" } = e as { status?: number; reason?: string };
    if (code >= 400 && code < 500) settings.value.unsure = false;
    error.value = Object.hasOwn(reasons, reason) ? reasons[reason]
      : code === 404 ? "This account doesn’t exist. Check the list."
      : "The request failed. Load again to see what was changed.";
  } finally {
    busy.value = false;
    await focus(error.value ? "operator-error" : "operator");
  }
}
function list(start = offset.value, by = filter.value) {
  return run(async () => {
    const query = new URLSearchParams({ offset: String(start) });
    if (by.search) query.set("search", by.search);
    if (by.suspended) query.set("suspended", "true");
    const data = await operatorRequest("?" + query);
    // Until then the old rows stay, with the page and search that they belong to.
    offset.value = start;
    filter.value = by;
    rows.value = data.accounts;
    total.value = data.total;
    account.value = undefined;
  });
}
function show(id: string) {
  return run(async () => { account.value = await operatorRequest("/" + id); });
}
/** Back to how it is now, without what was typed. */
function reload() {
  if (draft.value && !account.value) return show(draft.value.id);
  if (!discard()) return;
  resetSettings();
  return account.value ? show(account.value.id) : list();
}
function open(value: Draft) {
  settings.value = { draft: value, original: JSON.stringify(value) };
  void focus("operator");
}
function change(path: string, method: string, body: object, done: string) {
  return run(async () => {
    const form = settings.value;
    form.unsure = true;
    const now = await operatorRequest("/" + account.value!.id + path, method, body);
    if (settings.value !== form) return;
    resetSettings();
    account.value = now;
    status.value = done;
  });
}
function editLimits(a: HostedAccount) {
  open({ kind: "limits", id: a.id, limits: a.limits.map(l => ({ field: l.field,
    mode: l.own === null ? "default" : l.own === "unlimited" ? "unlimited" : "limit",
    value: typeof l.own === "number" ? String(l.own) : "" })) });
}
const chosen = (l: Limit) => l.mode === "limit" ? Number(l.value) : l.mode;
function saveLimits(d: Draft & { kind: "limits" }) {
  const before = (JSON.parse(settings.value.original!) as typeof d).limits;
  const body: Record<string, string | number> = {};
  // Another operator may have changed the others meanwhile.
  d.limits.forEach((l, n) => {
    if (chosen(l) !== chosen(before[n])) body[l.field] = chosen(l);
  });
  return change("/limits", "PUT", body, "Limits changed.");
}
function suspend(d: Draft & { kind: "suspend" }) {
  return change("/suspension", "PUT", { level: d.level, reason: d.reason }, "Account suspended.");
}
function resume(a: HostedAccount) {
  if (confirm(`Lift the suspension of “${visible(a.name)}”? Links that are still valid work again.`))
    return change("/suspension", "DELETE", {}, "Suspension lifted.");
}
const number = (n: number) => n.toLocaleString("en");
const mebibytes = (n: number) => (n / 1048576).toLocaleString("en", { maximumFractionDigits: 1 }) + " MiB";
const limit = (n: number | null) => n === null ? "no limit" : number(n);
const shown = (l: HostedAccount["limits"][number]) => l.own === null ? limit(l.default) + " (server’s default)"
  : l.own === "unlimited" ? "no limit" : number(l.own);
onMounted(async () => {
  // What was typed outlives a hidden tab.
  const { unsure } = settings.value, form = draft.value;
  await (form ? show(form.id) : list());
  if (unsure && active) error.value ||= en.settingsUnsure;
});
</script>

<template>
  <section>
    <h2 id="operator" tabindex="-1">{{ heading }}</h2>
    <p role="status">{{ busy ? "Working…" : status }}</p>
    <p v-if="error" id="operator-error" tabindex="-1" role="alert">{{ error }}
      <button @click="reload">Load again</button>
    </p>
    <fieldset :disabled="busy">
      <template v-if="account">
        <h3><bdi>{{ visible(account.name) }}</bdi></h3>
        <p><code>{{ account.id }}</code></p>
        <form v-if="draft?.kind === 'limits'" @submit.prevent="saveLimits(draft)">
          <p>A limit never stops what was already sent.</p>
          <div v-for="(l, n) in draft.limits" :key="l.field" role="group" :aria-labelledby="'limit-' + l.field" class="limit">
            <span :id="'limit-' + l.field">{{ names[l.field] ?? l.field }}</span>
            <select v-model="l.mode" :aria-label="(names[l.field] ?? l.field) + ': kind of limit'">
              <option value="default">Server’s default ({{ limit(account.limits[n].default) }})</option>
              <option value="unlimited">No limit</option>
              <option value="limit">At most</option>
            </select>
            <input v-if="l.mode === 'limit'" v-model="l.value" :aria-label="(names[l.field] ?? l.field) + ': at most'"
              required inputmode="numeric" pattern="[0-9]{1,10}" title="A whole number" />
          </div>
          <button>Save limits</button>{{ " " }}
          <button type="button" @click="reload">Cancel</button>
        </form>
        <form v-else-if="draft" @submit.prevent="suspend(draft)">
          <div role="radiogroup" aria-labelledby="level">
            <p id="level">What to stop</p>
            <label class="choice"><input v-model="draft.level" type="radio" name="level" value="sending" required />
              <span>New envelopes and new members. Documents that are out can still be signed.</span></label>
            <label class="choice"><input v-model="draft.level" type="radio" name="level" value="all" required />
              <span>Everything, for fraud: signing links stop working and no mail goes out. Members can only read and download.</span></label>
          </div>
          <label>Reason <input v-model="draft.reason" required maxlength="500" aria-describedby="reason-help" /></label>
          <p id="reason-help">Only operators see it.</p>
          <button>Suspend account</button>{{ " " }}
          <button type="button" @click="reload">Cancel</button>
        </form>
        <template v-else>
          <p v-if="account.suspension"><strong>{{ levels[account.suspension.level] }}</strong> since
            {{ localInstant(account.suspension.since, zone) }}. Reason: <bdi>{{ visible(account.suspension.reason) }}</bdi></p>
          <dl>
            <dt>Made</dt><dd>{{ localInstant(account.created, zone) }}</dd>
            <dt>Envelopes this month</dt><dd>{{ number(account.usage.envelopesThisMonth) }}, {{ number(account.usage.envelopes) }} in all</dd>
            <dt>Recipients today</dt><dd>{{ number(account.usage.recipientsToday) }}, {{ number(account.usage.recipients) }} in all</dd>
            <dt>Users, with open invitations</dt><dd>{{ number(account.usage.users) }}</dd>
            <dt>Stored files</dt><dd>{{ mebibytes(account.usage.storedBytes) }}</dd>
          </dl>
          <p>Days and months are in UTC.</p>
          <h3>Limits</h3>
          <dl>
            <template v-for="l in account.limits" :key="l.field"><dt>{{ names[l.field] ?? l.field }}</dt><dd>{{ shown(l) }}</dd></template>
          </dl>
          <button @click="editLimits(account)">Change limits</button>{{ " " }}
          <button @click="open({ kind: 'suspend', id: account.id, level: account.suspension?.level ?? '', reason: account.suspension?.reason ?? '' })">{{
            account.suspension ? "Change suspension" : "Suspend account" }}</button>{{ " " }}
          <button v-if="account.suspension" @click="resume(account)">Lift suspension</button>{{ " " }}
          <button @click="list()">Back to all accounts</button>
        </template>
      </template>
      <template v-else>
        <form @submit.prevent="list(0, { ...typed })">
          <label>Name or whole account ID <input v-model="typed.search" type="search" maxlength="200" /></label>
          <label class="choice"><input v-model="typed.suspended" type="checkbox" /> <span>Only suspended accounts</span></label>
          <button>Search</button>
        </form>
        <template v-if="rows">
          <p>{{ number(total) }} in total</p>
          <ul>
            <li v-for="a in rows" :key="a.id">
              <a :href="'#' + a.id" @click.prevent="show(a.id)"><bdi>{{ visible(a.name) }}</bdi></a>
              <strong v-if="a.suspended"> {{ levels[a.suspended] }}</strong>
              <div><code>{{ a.id }}</code></div>
              <div>{{ number(a.envelopes) }} envelopes this month, {{ number(a.users) }} users</div>
            </li>
          </ul>
          <button v-if="offset" @click="list(Math.max(0, offset - size))">Previous</button>
          <button v-if="offset + size < total" @click="list(offset + size)">Next</button>
        </template>
        <button @click="emit('close')">Back to envelopes</button>
      </template>
    </fieldset>
  </section>
</template>

<style scoped>
fieldset { min-width: 0; }
code { overflow-wrap: anywhere; user-select: all; }
label, .limit { display: block; max-width: 100%; margin-block: .4rem; }
.limit { display: flex; flex-wrap: wrap; align-items: center; gap: .5rem; }
.limit > span { flex: 1 0 12rem; }
.choice { display: flex; align-items: center; gap: .5rem; }
.choice input { flex: none; margin: 0; }
ul { padding: 0; list-style: none; }
li { margin-block: 1rem; }
dd { margin: 0; }
</style>
