<script setup lang="ts">
import { useReady, useWait } from "../deadline.ts";
import { computed } from "vue";
import { t } from "../strings.ts";

const waiting = useWait();
const ready = useReady();
const props = defineProps<{ seconds?: number; locked: boolean; retry?: string; lock?: string }>();
const until = computed(() => props.lock || props.retry);

function duration(seconds: number) {
  const minutes = seconds >= 60;
  const length = Math.ceil(seconds / (minutes ? 60 : 1));
  const unit = minutes ? "minute" : "second";
  return length + " " + unit + (length === 1 ? "" : "s");
}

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
    <p v-if="ready">{{ t(ready) }}</p>
    <p v-else-if="seconds !== undefined && !waiting">{{ t(locked ? "locked.ready" : "phone.ready") }}</p>
    <p v-else-if="seconds !== undefined">
      <time :datetime="until ?? 'PT' + seconds + 'S'">{{ t(locked ? "locked.delay" : "phone.delay", { duration: duration(seconds) }) }}</time>
    </p>
    <p v-else-if="until">
      {{ t(lock ? "locked.text" : "phone.wait") }}
      <strong><time :datetime="until">{{ local(until) }}</time></strong>
    </p>
  </div>
</template>
