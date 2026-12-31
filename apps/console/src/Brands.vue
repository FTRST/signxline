<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { brandRequest, LostSession, Refused, type Brand } from "./api";
import { editingSettings, settings } from "./queue";
import { en } from "./strings";
import { visible } from "./switch";

const emit = defineEmits<{ lost: []; close: [] }>();
const rows = ref<Brand[]>([]);
const draft = computed({
  get: () => settings.value.draft as Brand | undefined,
  set: draft => { settings.value = { draft, original: form(draft) }; },
});
// Logos save by themselves.
const form = (b?: Brand) => b && JSON.stringify([b.name, b.signing, b.sending,
  colors.map(c => b.colors[c.key] || "")]);
const busy = ref(false);
const error = ref("");
const field = ref("");
const status = ref("");
const images = ref<Record<string, string>>({});
const slots = ["primary", "secondary", "email"];
const pairs = [{ key: "header", label: "Header" }, { key: "buttonPrimary", label: "Button" }];
const colors = pairs.flatMap(p => ["Background", "Text"].map(s => ({
  key: p.key + s, label: p.label + " " + s.toLowerCase(), fallback: s === "Text" ? "#ffffff" : "#1a4f8b",
})));
const valid = (v: string) => /^#([a-f0-9]{3}){1,2}$/i.test(v);
function hex(key: string) {
  const v = draft.value?.colors[key];
  if (!v || !valid(v)) return colors.find(c => c.key === key)!.fallback;
  return v.length === 4 ? v.replace(/[^#]/g, "$&$&") : v;
}
function light(rgb: string) {
  return [1, 3, 5].reduce((sum, i, n) => {
    const c = parseInt(rgb.slice(i, i + 2), 16) / 255;
    return sum + [0.2126, 0.7152, 0.0722][n] * (c <= .04045 ? c / 12.92 : ((c + .055) / 1.055) ** 2.4);
  }, .05);
}
const samples = computed(() => pairs.map(({ key, label }) => {
  const background = hex(key + "Background"), text = hex(key + "Text");
  const bg = light(background), fg = light(text);
  const replacement = Math.max(bg, fg) / Math.min(bg, fg) < 4.5 ? (bg / .05 >= 1.05 / bg ? "black" : "white") : "";
  return { label, replacement, style: { backgroundColor: background, color: replacement || text } };
}));

async function focus(id: string) {
  await nextTick();
  document.getElementById(id)?.focus();
}
function release() {
  for (const url of Object.values(images.value)) URL.revokeObjectURL(url);
  images.value = {};
}
let active = true;
watch(() => !!draft.value && form(draft.value) !== settings.value.original, now => { editingSettings.value = now; }, { flush: "sync" });
onUnmounted(() => { active = false; release(); });
async function write(...request: Parameters<typeof brandRequest>) {
  settings.value.unsure = true;
  const response = await brandRequest(...request);
  settings.value.unsure = false;
  return response;
}
async function run(task: () => Promise<void>, target: string, problem: string) {
  if (busy.value) return;
  busy.value = true;
  status.value = error.value = field.value = "";
  try { await task(); }
  catch (e) {
    if (!active) return;
    if (e instanceof LostSession) return emit("lost");
    if (e instanceof Refused) settings.value.unsure = false;
    const code = e instanceof Refused ? e.status : 0;
    if ([400, 413].includes(code)) {
      field.value = target;
      const reason = e instanceof Refused ? e.logo : undefined;
      error.value = code === 413 || reason === "size" ? "The logo exceeds 300 KB."
        : reason === "format" ? "The logo could not be read. Choose a PNG, JPEG or GIF."
        : reason === "dimensions" ? "The logo must be 1 to 4,000 pixels on each side." : problem;
    } else {
      target = "brand-error";
      error.value = [404, 412].includes(code) ? "This brand changed or was deleted. Reload the list before editing again."
        : "Could not complete the request. Check the account limits and reload the list.";
    }
  } finally {
    busy.value = false;
    if (active) await focus(!draft.value && !error.value ? "brands" : target);
  }
}
async function load() { rows.value = await (await brandRequest()).json(); }
async function list() {
  await load();
  release();
  draft.value = undefined;
}
function reload() { return run(list, "brands", "Could not load brands."); }
function back() { if (!editingSettings.value || confirm(en.abandon)) return reload(); }
onMounted(async () => {
  const unsure = settings.value.unsure;
  await (draft.value ? run(async () => {
    await load();
    for (const slot of draft.value!.logos) await image(draft.value!, slot);
  }, "brand-name", "Could not load the logos.") : reload());
  if (unsure && active) error.value ||= en.settingsUnsure;
});
function path(b: Brand, slot: string) { return "/" + b.id + "/logos/" + slot; }
async function image(b: Brand, slot: string) {
  const blob = await (await brandRequest(path(b, slot))).blob();
  if (active) images.value[slot] = URL.createObjectURL(blob);
}
function edit(b?: Brand) {
  return run(async () => {
    release();
    draft.value = b ? { ...b, colors: { ...b.colors } } :
      { id: "", name: "", signing: false, sending: false, colors: {}, logos: [], revision: "" };
    if (b) for (const slot of b.logos) await image(b, slot);
  }, "brand-name", "Could not load the logos.");
}
function save(b: Brand) {
  const bad = colors.find(c => b.colors[c.key] && !valid(b.colors[c.key]));
  if (bad) {
    error.value = "Enter #RGB or #RRGGBB using digits and letters A to F.";
    field.value = bad.key;
    return focus(bad.key);
  }
  return run(async () => {
    await write(b.id ? "/" + b.id : "", b.id ? "PUT" : "POST", b.revision, JSON.stringify({
      brandName: b.name, isSigningDefault: b.signing, isSendingDefault: b.sending,
      colors: Object.entries(b.colors).filter(([, v]) => v).map(([name, value]) => ({ name, value })),
    }));
    await list();
    status.value = "Brand saved.";
  }, "brand-name", "Use a unique name of 1 to 100 characters. An account can have up to 100 brands.");
}
function remove(b: Brand) {
  if (!confirm("Delete “" + visible(b.name) + "”? Its envelopes will go back to signxline’s own look.")) return;
  return run(async () => {
    await write("/" + b.id, "DELETE", b.revision);
    await list();
    status.value = "Brand deleted.";
  }, "brands", "Could not delete this brand.");
}
function logo(b: Brand, slot: string, event?: Event) {
  const input = event?.target as HTMLInputElement | undefined;
  const file = input?.files?.[0];
  if (input && !file) return;
  if (input) input.value = "";
  return run(async () => {
    const saved: Brand = await (await write(path(b, slot), file ? "PUT" : "DELETE", b.revision, file)).json();
    b.revision = saved.revision;
    b.logos = saved.logos;
    if (images.value[slot]) URL.revokeObjectURL(images.value[slot]);
    delete images.value[slot];
    if (file) await image(b, slot);
    status.value = file ? "Logo saved." : "Logo removed.";
  }, slot, "Choose a PNG, JPEG or GIF up to 300 KB and 4,000 pixels on each side.");
}
</script>

<template>
  <h2 id="brands" tabindex="-1">Brands</h2>
  <p role="status">{{ busy ? "Working…" : status }}</p>
  <p v-if="error" id="brand-error" tabindex="-1" role="alert">{{ error }}</p>
  <button v-if="error" :disabled="busy" @click="back">Reload brand list</button>
  <fieldset :disabled="busy">
    <legend>{{ draft ? (draft.id ? "Edit brand" : "New brand") : "Account brands" }}</legend>
    <template v-if="!draft">
      <button @click="edit()">New brand</button>
      <ul>
        <li v-for="b in rows" :key="b.id">
          <button @click="edit(b)">Edit <bdi>{{ visible(b.name) }}</bdi></button>
          <span v-if="b.signing"> Signing default</span>
          <span v-if="b.sending"> Sending default</span>
          <button @click="remove(b)">Delete <bdi>{{ visible(b.name) }}</bdi></button>
        </li>
      </ul>
      <button @click="emit('close')">Back to envelopes</button>
    </template>
    <template v-else>
      <form @submit.prevent="save(draft)">
        <label>Brand name <input id="brand-name" v-model="draft.name" required
          :aria-describedby="field === 'brand-name' ? 'brand-error' : undefined" /></label>
        <label><input v-model="draft.signing" type="checkbox" /> Signing default</label>
        <label><input v-model="draft.sending" type="checkbox" /> Sending default</label>
        <h3>Colours</h3>
        <p>Enter #RGB or #RRGGBB. Leave blank for the standard colour.</p>
        <div v-for="c in colors" :key="c.key">
          <label>{{ c.label }} <input :id="c.key" v-model="draft.colors[c.key]" :placeholder="c.fallback"
            :aria-invalid="field === c.key" :aria-describedby="field === c.key ? 'brand-error' : undefined" /></label>
          <label>Pick {{ c.label.toLowerCase() }} <input type="color" :value="hex(c.key)"
            @input="draft.colors[c.key] = ($event.target as HTMLInputElement).value" /></label>
        </div>
        <h3>Preview</h3>
        <div v-for="sample in samples" :key="sample.label">
          <span :style="sample.style" :class="{ button: sample.label === 'Button' }">{{ sample.label }}</span>
          <p v-if="sample.replacement" role="status">{{ sample.label }} contrast is below 4.5. Text will appear in {{ sample.replacement }}.</p>
        </div>
        <button>Save brand</button>
      </form>
      <h3>Logos</h3>
      <p v-if="!draft.id">Save the brand first, then edit it to add logos.</p>
      <template v-else>
        <p>Logo changes save immediately. Use PNG, JPEG or GIF up to 300 KB and 4,000 pixels on each side.</p>
        <div v-for="slot in slots" :key="slot">
          <img v-if="images[slot]" :src="images[slot]" :alt="slot + ' logo'" />
          <label>{{ draft.logos.includes(slot) ? "Replace" : "Add" }} {{ slot }} logo
            <input :id="slot" type="file" accept="image/png,image/jpeg,image/gif" @change="logo(draft, slot, $event)"
              :aria-describedby="field === slot ? 'brand-error' : undefined" />
          </label>
          <button v-if="draft.logos.includes(slot)" @click="logo(draft, slot)">Remove {{ slot }} logo</button>
        </div>
      </template>
      <button @click="back">Back to brands</button>
    </template>
  </fieldset>
</template>

<style scoped>
fieldset { min-width: 0; }
img { display: block; max-width: 100%; max-height: 8rem; }
label { display: inline-block; max-width: 100%; margin-block: .4rem; }
form span { display: block; padding: .75rem; margin-block: .5rem; }
.button { width: fit-content; border-radius: .4rem; }
</style>
