<script setup lang="ts">
import { computed, ref } from "vue";
import type { Proposal, Snapshot } from "./api";
import type { Work } from "./queue";
import Review from "./Review.vue";
import { en } from "./strings";

const props = defineProps<{ mode: "move" | "restore"; work: Work }>();
const emit = defineEmits<{ cancel: []; sent: [snapshot: Snapshot]; lost: []; unavailable: []; stale: [] }>();
const words = { void: "Moving this envelope will void it.", draft: "This envelope will return to Drafts.",
  restore: "Restoring this envelope will not restart signing." };
const folder = ref<"sentitems" | "inbox">("sentitems");
const status = computed(() => props.work.base!.status);
const proposal = computed<Proposal>(() => props.mode === "move" ? { action: "move", folder: "recyclebin" }
  : { action: "restore", folder: status.value === "created" ? "inbox" : folder.value });
</script>

<template>
  <section>
    <template v-if="mode === 'restore'">
      <p v-if="status === 'created'">{{ words.draft }}</p>
      <template v-else>
        <p>{{ words.restore }}</p>
        <label>{{ en.folder }}
          <select v-model="folder" :disabled="!!work.action">
            <option value="sentitems">{{ en.folders.sentitems }}</option>
            <option value="inbox">{{ en.folders.inbox }}</option>
          </select>
        </label>
      </template>
    </template>
    <p v-else-if="status === 'sent' || status === 'delivered'">{{ words.void }} {{ en.stop }}</p>
    <Review :key="folder" :work="work" :proposal="proposal" @close="emit('cancel')"
      @sent="emit('sent', $event)" @lost="emit('lost')" @unavailable="emit('unavailable')" @stale="emit('stale')" />
  </section>
</template>

<style scoped>
select { min-height: 2.75rem; }
</style>
