<script setup lang="ts">
import { onMounted, onUnmounted, ref } from "vue";
import { account, desktop, LostSession, type Desktop } from "./api";
import { visible } from "./switch";

const emit = defineEmits<{ lost: []; close: [] }>();
const info = ref<Desktop>();
const failed = ref(false);
const heading = ref<HTMLElement>();
// The console and the login answer on the same host, and the app asks for that one.
const address = location.origin;
let active = true;

async function load() {
  failed.value = false;
  // The button that was pressed is gone.
  heading.value?.focus();
  try {
    const answer = await desktop();
    if (active) info.value = answer;
  } catch (error) {
    if (!active) return;
    if (error instanceof LostSession) emit("lost");
    else failed.value = true;
  }
}
const command = ({ callbacks, scope }: Desktop) =>
  [`signxline integration-key create --account ${account()} --name "Desktop app" --scope ${scope}`,
    ...callbacks.map(c => "  --redirect-uri " + c)].join(" \\\n");
onMounted(load);
onUnmounted(() => { active = false; });
</script>

<template>
  <section>
    <h2 ref="heading" tabindex="-1">Connect the desktop app</h2>
    <p v-if="failed" role="alert">This couldn’t be loaded. <button @click="load">Try again</button></p>
    <p v-else-if="!info" role="status">Loading…</p>
    <template v-else-if="info.keys.length">
      <p>Enter these in the desktop app’s server settings. Then log in there with your own account.</p>
      <dl>
        <dt>Server address</dt>
        <dd><code>{{ address }}</code></dd>
        <template v-for="key in info.keys" :key="key.id">
          <dt>Integration key<template v-if="info.keys.length > 1"> “<bdi>{{ visible(key.name) }}</bdi>”</template></dt>
          <dd><code>{{ key.id }}</code></dd>
        </template>
      </dl>
      <p v-if="info.keys.length > 1">Any of these keys works.</p>
      <p>The key isn’t a secret. It only says which app is asking.</p>
    </template>
    <template v-else-if="info.admin">
      <p>This account has no integration key for the desktop app yet. Ask the server operator to run this command.
        Then everybody in the account finds the key here.</p>
      <pre tabindex="0" aria-label="Command for the server operator"><code>{{ command(info) }}</code></pre>
      <p>Don’t give this key a client secret. The desktop app couldn’t log in with it.</p>
    </template>
    <p v-else>This account isn’t set up for the desktop app yet. Ask an administrator of the account.</p>
    <button @click="emit('close')">Back to envelopes</button>
  </section>
</template>

<style scoped>
code { user-select: all; overflow-wrap: anywhere; }
pre { overflow-x: auto; }
pre code { overflow-wrap: normal; }
dt { font-weight: 600; }
dd { margin: 0 0 0.75rem; }
</style>
