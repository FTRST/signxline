<script setup lang="ts">
import { nextTick, ref, onMounted } from "vue";

import { ApiError, type Challenge, type PhoneRequest } from "../api.ts";
import { useBrand, type Brand } from "../brand.ts";
import { provideWait } from "../deadline.ts";
import Deadline from "../parts/Deadline.vue";
import { t } from "../strings.ts";
import Phone from "./Phone.vue";

type Page = Challenge & {
  brand?: Brand;
  lockedUntil?: string;
  redirect?: string;
  step: "phone" | "phone_code" | "open" | "access_code" | "locked" | "ready" | "ended" | "unavailable";
  canCombine?: boolean;
  subject?: string;
  documents?: { id: number; name: string }[];
};

const page = ref<Page>({ step: "open" });

const busy = ref(false);
const error = ref("");
const code = ref("");
const api = "/signing/api/download";

const logo = useBrand(() => page.value.brand, () => api + "/logo");
const marker = "x-download-session";
const waiting = provideWait(page, busy, async (): Promise<Page> => {
  const response = await fetch(api);
  if (!response.ok) throw new ApiError("fault");
  return response.json();
}, show);

function show(answer: Page) {
  page.value = answer;
  if (answer.redirect) location.replace(answer.redirect);
}
onMounted(() => {
  if (history.state?.download) void proceed(undefined, history.state.download);
});

async function proceed(phone?: PhoneRequest, resume?: string) {
  if (busy.value || (page.value.step === "locked" && waiting.value)) return;
  busy.value = true;
  error.value = "";
  const step = page.value.step;
  const route = phone ? ("code" in phone ? "/phone-code" : "/phone")
    : resume || step === "locked" ? "" : step === "open" ? "/open" : "/code";
  try {
    let response = await fetch(api + route, route ? {
      method: "POST",
      headers: { "content-type": "application/json", "x-signxline-signing": "1" },
      body: JSON.stringify(phone ?? (step === "open" ? { token: location.pathname.split("/").pop() } : { code: code.value })),
    } : { headers: resume ? { [marker]: resume } : {} });
    if (phone && response.status === 409) response = await fetch(api);
    code.value = "";
    if (response.status === 401 || response.status === 404) {
      history.replaceState(null, "");
      if (!resume) page.value = { step: "ended" };
    } else if (response.status === 403 && (await response.json().catch(() => null))?.error === "unavailable") {
      page.value = { step: "unavailable", brand: page.value.brand };
    } else if (response.status === 403) {
      if (phone) throw new ApiError("wrong_code");
      error.value = t("code.wrong");
    } else if (!response.ok) {
      throw new ApiError("fault");
    } else {
      if (response.headers.get(marker)) history.replaceState({ download: response.headers.get(marker) }, "");
      show(await response.json());
      if (step === "locked" && page.value.step === "locked") error.value = t("locked.still");
    }
    await nextTick();
    if (step !== page.value.step) document.querySelector<HTMLElement>("main h1")?.focus();
  } catch (e) {
    if (phone) throw e;
    error.value = t("download.failed");
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <header v-if="page.brand" class="top">
    <span><img v-if="logo" :src="logo" :alt="''" @error="logo = ''">{{ page.brand.name }}</span>
  </header>
  <main>
    <Phone v-if="page.step === 'phone' || page.step === 'phone_code'" :page="page" :busy="busy" :request="proceed" />
    <template v-else>
      <h1 tabindex="-1">{{ page.step === "ready" ? page.subject :
        page.step === "unavailable" ? t("problem.unavailable.title") :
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
      <p v-else-if="page.step === 'unavailable'">{{ t("problem.unavailable.text") }}</p>
      <form v-else-if="page.step !== 'ended'" @submit.prevent="proceed()">
        <template v-if="page.step === 'access_code'">
          <label for="code">{{ t("code.label") }}</label>
          <input id="code" v-model="code" type="password" required autocomplete="one-time-code" />
        </template>
        <p v-if="page.step === 'locked'">{{ t("locked.help") }}</p>
        <p v-if="error" role="alert">{{ error }}</p>
        <button type="submit" class="main" :aria-disabled="busy || waiting">{{ page.step === "open" ?
          t("download.open") : page.step === "locked" ? t("retry") : t("continue") }}</button>
      </form>
    </template>
    <Deadline :seconds="page.lockSeconds ?? page.retrySeconds" :locked="page.step === 'locked'" :retry="page.retryAt" :lock="page.lockedUntil" />
  </main>
</template>

<style scoped>
main { max-width: 38rem; margin: 8vh auto; padding: 1.25rem; overflow-wrap: anywhere; }
input { display: block; margin: .5rem 0 1rem; max-width: 100%; }
a { display: inline-block; padding: .75rem 0; color: var(--accent); }
</style>
