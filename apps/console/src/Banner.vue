<script setup lang="ts">
import type { VisitInfo } from "./api";
import { label } from "./display";
import { visible } from "./switch";

defineProps<{ visit: VisitInfo }>();
const server = location.host;
const words = {
  title: "Who you are here", server: "Server", issuer: "In the name of", account: "Account", application: "Opened by", scope: "For",
  scopes: { sender: "Preparing and sending one envelope", edit: "Changing one draft",
    correct: "Correcting one sent envelope", console: "Everything in this account" },
};
</script>

<template>
  <dl role="group" :aria-label="words.title">
    <dt>{{ words.server }}</dt><dd>{{ server }}</dd>
    <dt>{{ words.issuer }}</dt><dd><bdi>{{ visible(visit.issuer) }}</bdi></dd>
    <dt>{{ words.account }}</dt><dd><bdi>{{ visible(visit.accountName) }}</bdi> {{ visit.accountId }}</dd>
    <dt>{{ words.application }}</dt><dd><bdi>{{ visible(visit.application) }}</bdi></dd>
    <dt>{{ words.scope }}</dt><dd>{{ label(words.scopes, visit.kind) }}</dd>
  </dl>
</template>

<style scoped>
dl { border: 2px solid #005198; padding: .5rem; gap: 0 .75rem; }
</style>
