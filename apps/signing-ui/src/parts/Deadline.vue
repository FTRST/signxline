<script setup lang="ts">
import { computed } from "vue";
import { t } from "../strings.ts";

const props = defineProps<{ retry?: string; lock?: string }>();
const until = computed(() => props.lock || props.retry);

function local(value: string) {
  const time = new Date(value);
  return time.toLocaleString([], {
    dateStyle: time.toDateString() === new Date().toDateString() ? undefined : "short",
    timeStyle: "medium",
  });
}
</script>

<template>
  <div role="status">
    <p v-if="until">
      {{ t(lock ? "locked.text" : "phone.wait") }}
      <strong><time :datetime="until">{{ local(until) }}</time></strong>
    </p>
  </div>
</template>
