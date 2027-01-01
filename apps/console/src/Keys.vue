<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { keyRequest, LostSession, type IntegrationKey } from "./api";
import { discard } from "./members";
import { editingSettings, resetSettings, settings } from "./queue";
import { en } from "./strings";
import { visible } from "./switch";

type Draft = { kind: "key"; name: string; uris: string; scopes: string[] }
  | { kind: "rsa"; id: string; name: string; pem: string }
  // Shown once. It waits here while the person looks for a place to keep it.
  | { kind: "secret"; id: string; name: string; secret: string };
const emit = defineEmits<{ lost: []; close: [] }>();
const reasons: Record<string, string> = {
  name: "Use a name of 1 to 100 characters, without invisible ones.",
  scope: "Choose at least one thing that the application may do.",
  limit: "This account already has 50 keys. Delete one that nobody uses.",
  credentials: "This key already has five of these. Remove an old one first.",
};
const scopes = [
  { name: "signature", label: "Work for a person who logs in" },
  { name: "impersonation", label: "Work for a person while they’re away, once they have agreed (JWT)" },
  { name: "extended", label: "Keep a person logged in for longer" },
];
const rows = ref<IntegrationKey[]>();
const busy = ref(false);
const status = ref("");
const error = ref("");
const draft = computed(() => settings.value.draft as Draft | undefined);
watch(draft, value => {
  editingSettings.value = !!value && (value.kind === "secret" || JSON.stringify(value) !== settings.value.original);
}, { deep: true, immediate: true, flush: "sync" });
let active = true;
onUnmounted(() => { active = false; });

function open(value: Draft) {
  settings.value = { draft: value, original: JSON.stringify(value) };
  void focus("keys");
}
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
    const { status: code = 0, reason = "", detail = "" } = e as { status?: number; reason?: string; detail?: string };
    if (code >= 400 && code < 500) settings.value.unsure = false;
    error.value = Object.hasOwn(reasons, reason) ? reasons[reason]
      : reason && detail ? "This can’t be used: " + detail + "."
      : code === 404 ? "This no longer exists. Load the list again."
      : "The request failed. Load the list again to see what was changed.";
  } finally {
    busy.value = false;
    await focus(error.value ? "key-error" : "keys");
  }
}
async function load() { rows.value = (await (await keyRequest()).json()).keys; }
function reload() {
  if (!discard()) return;
  resetSettings();
  return run(load);
}
/** Then shows `next` of the answer, unless the person has gone elsewhere. */
async function change(path: string, method: string, body?: object, next?: (answer: { secret: string }) => Draft) {
  const form = settings.value;
  form.unsure = true;
  const answer = await (await keyRequest(path, method, body)).json();
  if (settings.value !== form) return;
  resetSettings();
  if (next) settings.value = { draft: next(answer) };
}
function make(d: Draft & { kind: "key" }) {
  return run(async () => {
    const redirectUris = d.uris.split("\n").map(u => u.trim()).filter(Boolean);
    await change("", "POST", { name: d.name, redirectUris, scopes: d.scopes });
    status.value = "Key made.";
    await load();
  });
}
function addRsa(d: Draft & { kind: "rsa" }) {
  return run(async () => {
    await change("/" + d.id + "/rsa", "POST", { pem: d.pem });
    status.value = "Public key added.";
    await load();
  });
}
function addSecret(k: IntegrationKey) {
  return run(async () => {
    await change("/" + k.id + "/secrets", "POST", undefined, ({ secret }) => ({ kind: "secret", id: k.id, name: k.name, secret }));
    await load();
  });
}
function remove(path: string, question: string, done: string) {
  if (!confirm(question)) return;
  return run(async () => {
    await change(path, "DELETE");
    status.value = done;
    await load();
  });
}
/** What a screen reader says for the key. Two can have the same name. */
const label = (k: IntegrationKey) => visible(k.name)
  + (rows.value!.filter(r => visible(r.name) === visible(k.name)).length > 1 ? " " + k.id.slice(0, 8) : "");
const day = (at: string) => new Date(at).toLocaleDateString("en", { dateStyle: "medium" });
onMounted(async () => {
  const unsure = settings.value.unsure;
  await run(load);
  if (unsure && active) error.value ||= en.settingsUnsure;
});
</script>

<template>
  <section>
    <h2 id="keys" tabindex="-1">{{ draft?.kind === "key" ? "New integration key" : draft?.kind === "rsa" ? "Add a public key"
      : draft ? "New client secret" : "Integration keys" }}</h2>
    <p role="status">{{ busy ? "Working…" : status }}</p>
    <p v-if="error" id="key-error" tabindex="-1" role="alert">{{ error }}
      <button v-if="draft?.kind !== 'secret'" @click="reload">Load again</button>
    </p>
    <fieldset :disabled="busy">
      <form v-if="draft?.kind === 'key'" @submit.prevent="make(draft)">
        <label>Name <input v-model="draft.name" required maxlength="100" aria-describedby="name-help" /></label>
        <p id="name-help">People see it when they log in through the application.</p>
        <label>Redirect addresses, one on each line
          <textarea v-model="draft.uris" rows="3" spellcheck="false" aria-describedby="uris-help" /></label>
        <p id="uris-help">Where people return to after the login. Use https, or http on localhost or 127.0.0.1.
          Addresses can’t be changed later.</p>
        <div role="group" aria-labelledby="scopes">
          <p id="scopes">The application may</p>
          <label v-for="s in scopes" :key="s.name" class="choice"><input v-model="draft.scopes" type="checkbox" :value="s.name" />
            <span>{{ s.label }} <code>{{ s.name }}</code></span></label>
        </div>
        <button>Make key</button>{{ " " }}
        <button type="button" @click="reload">Cancel</button>
      </form>
      <form v-else-if="draft?.kind === 'rsa'" @submit.prevent="addRsa(draft)">
        <p>For “<bdi>{{ visible(draft.name) }}</bdi>”.</p>
        <label>RSA public key in PEM form
          <textarea v-model="draft.pem" required rows="8" spellcheck="false" aria-describedby="pem-help" /></label>
        <p id="pem-help">Starts with <code>-----BEGIN PUBLIC KEY-----</code>. Keep the private key to yourself.</p>
        <button>Add public key</button>{{ " " }}
        <button type="button" @click="reload">Cancel</button>
      </form>
      <template v-else-if="draft?.kind === 'secret'">
        <p>For “<bdi>{{ visible(draft.name) }}</bdi>”. <strong>Store it now: it isn’t shown again.</strong></p>
        <p><code id="secret">{{ draft.secret }}</code></p>
        <button @click="resetSettings(); focus('keys')">I have stored it</button>
      </template>
      <template v-else-if="rows">
        <p>An integration key lets an application use this account through the API. A key made here works only for members of
          this account. Every person still has to log in or agree first.</p>
        <button @click="open({ kind: 'key', name: '', uris: '', scopes: ['signature'] })">New key</button>
        <p v-if="!rows.length">There are no keys yet.</p>
        <section v-for="k in rows" :key="k.id" :aria-labelledby="'key-' + k.id">
          <h3 :id="'key-' + k.id"><bdi>{{ visible(k.name) }}</bdi></h3>
          <dl>
            <dt>Integration key</dt><dd><code>{{ k.id }}</code></dd>
            <dt>Made</dt><dd>{{ day(k.created) }}<template v-if="k.operator">, by the server operator</template>
              <template v-if="k.disabled">. <strong>Disabled by the server operator</strong></template></dd>
            <dt>May use</dt><dd>{{ k.scopes.join(", ") }}</dd>
            <template v-if="k.redirectUris.length">
              <dt>Redirect addresses</dt><dd><div v-for="u in k.redirectUris" :key="u"><code>{{ u }}</code></div></dd>
            </template>
            <template v-for="group in [{ rows: k.secrets, path: 'secrets', name: 'Client secret' }, { rows: k.rsa, path: 'rsa', name: 'Public key' }]"
              :key="group.path">
              <template v-for="(c, n) in group.rows" :key="c.id">
                <dt>{{ group.name }} {{ group.rows.length > 1 ? n + 1 : "" }}</dt>
                <dd>added {{ day(c.created) }}<template v-if="group.path === 'rsa'">, key ID <code>{{ c.id }}</code></template>{{ " " }}
                  <button v-if="!k.operator" :aria-label="`Remove ${group.name.toLowerCase()} ${n + 1} of ${label(k)}`"
                    @click="remove(`/${k.id}/${group.path}/${c.id}`, `Remove this ${group.name.toLowerCase()}? Applications that use it can’t log in with it any more.`, group.name + ' removed.')">Remove</button></dd>
              </template>
            </template>
          </dl>
          <template v-if="!k.operator">
            <button :aria-label="'Add client secret to ' + label(k)" @click="addSecret(k)">Add client secret</button>{{ " " }}
            <button :aria-label="'Add public key to ' + label(k)"
              @click="open({ kind: 'rsa', id: k.id, name: k.name, pem: '' })">Add public key</button>{{ " " }}
            <button :aria-label="'Delete ' + label(k)"
              @click="remove('/' + k.id, `Delete “${label(k)}”? Applications that use it stop working at once.`, 'Key deleted.')">Delete</button>
          </template>
        </section>
        <p>An application on a web server needs a client secret. One that works while people are away needs a public key. An app
          on people’s own computers needs neither, and the desktop app can’t use a key that has a secret.</p>
        <button @click="emit('close')">Back to envelopes</button>
      </template>
    </fieldset>
  </section>
</template>

<style scoped>
fieldset { min-width: 0; }
code { overflow-wrap: anywhere; }
dd code, #secret { user-select: all; }
label, textarea { display: block; max-width: 100%; }
label { margin-block: .4rem; }
.choice { display: flex; align-items: center; gap: .5rem; }
.choice input { flex: none; margin: 0; }
textarea { box-sizing: border-box; width: 40rem; font-family: monospace; }
dd { margin: 0; }
</style>
