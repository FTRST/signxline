<script setup lang="ts">
import { onMounted, ref } from "vue";
import { appInfo, getSettings, logError, setAutoCheck, type AppInfo } from "./api";
import Licences from "./Licences.vue";
import { strings } from "./strings";
import UpdateNotice from "./UpdateNotice.vue";

const version = ref("");
const updates = ref<AppInfo["updates"]>();
const error = ref("");
const loaded = ref(false);
// What the switch shows, and what the app has saved.
const autoCheck = ref(false);
let saved = false;
let saving = false;

onMounted(async () => {
  try {
    const [info, settings] = await Promise.all([appInfo(), getSettings()]);
    version.value = info.version;
    updates.value = info.updates;
    autoCheck.value = saved = settings.autoCheck;
    loaded.value = true;
  } catch (reason) {
    // These two can't fail in a working app, so the log must have it.
    void logError(reason);
    error.value = strings.loadFailed;
  }
});

// Saves until the switch and the app agree. One call at a time, so that two
// quick changes can't arrive in the wrong order.
async function saveAutoCheck() {
  if (saving) return;
  saving = true;
  error.value = "";
  try {
    while (autoCheck.value !== saved) {
      const wanted = autoCheck.value;
      await setAutoCheck(wanted);
      saved = wanted;
    }
  } catch {
    autoCheck.value = saved;
    error.value = strings.saveFailed;
  } finally {
    saving = false;
  }
}
</script>

<template>
  <main>
    <h1>{{ strings.productName }}</h1>
    <p v-if="version">{{ strings.version(version) }}</p>
    <p>{{ strings.privacy }}</p>
    <UpdateNotice :updates="updates" />
    <!-- A build without updates has nothing to switch, and the notice says so. -->
    <p v-if="updates !== 'off'">
      <label>
        <input v-model="autoCheck" type="checkbox" :disabled="!loaded" @change="saveAutoCheck" />
        {{ strings.autoCheck }}
      </label>
    </p>
    <Licences />
    <!-- Always there, because a screen reader only announces a change in it. -->
    <p role="alert">{{ error }}</p>
  </main>
</template>
