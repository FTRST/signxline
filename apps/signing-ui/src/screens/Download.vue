<script setup lang="ts">
import { nextTick, ref } from "vue";
import { t } from "../strings.ts";

type Page = {
  step: "open" | "access_code" | "locked" | "ready" | "ended";
  canCombine?: boolean;
  subject?: string;
  documents?: { id: number; name: string }[];
};

const page = ref<Page>({ step: "open" });
const heading = ref<HTMLElement>();
const busy = ref(false);
const error = ref("");
const code = ref("");
const api = "/signing/api/download";

async function proceed() {
  if (busy.value) return;
  busy.value = true;
  error.value = "";
  const step = page.value.step;
  const route = step === "open" ? "/open" : step === "locked" ? "" : "/code";
  try {
    const response = await fetch(api + route, route ? {
      method: "POST",
      headers: { "content-type": "application/json", "x-signxline-signing": "1" },
      body: JSON.stringify(step === "open" ? { token: location.pathname.split("/").pop() } : { code: code.value }),
    } : {});
    code.value = "";
    if (response.status === 401 || response.status === 404) {
      page.value = { step: "ended" };
    } else if (response.status === 403) {
      error.value = t("code.wrong");
    } else if (!response.ok) {
      error.value = t("download.failed");
    } else {
      page.value = await response.json();
      if (step === "locked" && page.value.step === "locked") error.value = t("locked.still");
    }
    await nextTick();
    if (step !== page.value.step) heading.value?.focus();
  } catch {
    error.value = t("download.failed");
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <main>
    <h1 ref="heading" tabindex="-1">{{ page.step === "ready" ? page.subject :
      page.step === "ended" ? t("download.ended") :
      page.step === "locked" ? t("locked.title") :
      page.step === "access_code" ? t("code.title") : t("download.title") }}</h1>
    <template v-if="page.step === 'ready'">
      <a v-if="page.canCombine" :href="api + '/files/combined'" download>{{ t("download.all") }}</a>
      <ul>
        <li v-for="doc in page.documents" :key="doc.id">
          <a :href="api + '/files/' + doc.id" download>{{ doc.name }}</a>
        </li>
      </ul>
    </template>
    <form v-else-if="page.step !== 'ended'" @submit.prevent="proceed">
      <template v-if="page.step === 'access_code'">
        <label for="code">{{ t("code.label") }}</label>
        <input id="code" v-model="code" type="password" required autocomplete="one-time-code" />
      </template>
      <p v-if="page.step === 'locked'">{{ t("locked.help") }}</p>
      <p v-if="error" role="alert">{{ error }}</p>
      <button type="submit" class="main" :aria-disabled="busy">{{ page.step === "open" ?
        t("download.open") : page.step === "locked" ? t("retry") : t("continue") }}</button>
    </form>
  </main>
</template>

<style scoped>
main { max-width: 38rem; margin: 8vh auto; padding: 1.25rem; overflow-wrap: anywhere; }
input { display: block; margin: .5rem 0 1rem; max-width: 100%; }
a { display: inline-block; padding: .75rem 0; color: var(--accent); }
</style>
