<!-- What all screens have around them. The screens come into the slot. -->
<script setup lang="ts">
import { computed } from "vue";

import { t } from "../strings.ts";
import { useBrand, type Brand } from "../brand.ts";

const props = defineProps<{ busy?: boolean; brand?: Brand }>();
const logo = useBrand(() => props.brand);
const about = computed(() => props.brand?.links?.aboutDocusign);
</script>

<template>
  <header class="top">
    <span><img v-if="logo" :src="logo" :alt="''" @error="logo = ''">{{ brand?.name ?? t("app.name") }}</span>
    <!-- Always there: a screen reader reads what changes in it. -->
    <span class="wait" role="status">{{ busy ? t("wait") : "" }}</span>
  </header>
  <main>
    <slot />
  </main>
  <footer v-if="about"><a :href="about.address" rel="noreferrer">{{ about.text }}</a></footer>
</template>
