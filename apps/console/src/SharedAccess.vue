<script setup lang="ts">
import { dates, label } from "./display";
import { visible } from "./switch";
import type { Grant, Save } from "./members";

const props = defineProps<{ rows: Grant[]; save: Save }>();
const permissions = { manage: "manage envelopes", edit: "edit envelopes", send: "send envelopes" };
function end(g: Grant) {
  if (confirm("End this shared access?")) props.save("grants/" + g.id, "DELETE", "Shared access ended.", g.revision);
}
</script>

<template>
  <ul>
    <li v-for="g in rows" :key="g.id">
      <bdi>{{ visible(g.agent.name ?? g.agent.id) }}</bdi> <bdi>{{ visible(g.agent.email ?? "") }}</bdi>
      may {{ label(permissions, g.permission) }} for
      <bdi>{{ visible(g.principal.name ?? g.principal.id) }}</bdi> <bdi>{{ visible(g.principal.email ?? "") }}</bdi>.
      {{ g.start ? "From " + dates.format(new Date(g.start)) : "No start date" }} ·
      {{ g.end ? "Until " + dates.format(new Date(g.end)) : "No end date" }}
      <button @click="end(g)">End</button>
    </li>
  </ul>
</template>
