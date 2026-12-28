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
  <div class="identity" role="group" tabindex="0" :aria-label="words.title">
    <span class="term">{{ words.server }}</span><span>{{ server }}</span>
    <span class="term">{{ words.issuer }}</span><span><bdi>{{ visible(visit.issuer) }}</bdi></span>
    <span class="term">{{ words.account }}</span><span><bdi>{{ visible(visit.accountName) }}</bdi> {{ visit.accountId }}</span>
    <span class="term">{{ words.application }}</span><span><bdi>{{ visible(visit.application) }}</bdi></span>
    <span class="term">{{ words.scope }}</span><span>{{ label(words.scopes, visit.kind) }}</span>
  </div>
</template>

<style scoped>
.identity { box-sizing: border-box; display: block; border: 2px solid #005198; padding: .5rem; background: white; font-size: .875rem; }
.term { font-weight: bold; }
.term::after { content: ": "; }
span:not(.term)::after { content: " "; padding-right: .5rem; }
/* Always in sight. In a low window it scrolls by itself. */
.identity { position: sticky; top: 0; z-index: 3; max-height: 25vh; overflow: auto; }
</style>
