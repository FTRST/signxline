<script setup lang="ts">
import { computed } from "vue";
import type { Notice } from "./api";
import { notice, setNotice, valid, type Work } from "./queue";
import { effect, labels } from "./strings";

const props = defineProps<{ work: Work }>();
const emit = defineEmits<{ store: [] }>();
const words = {
  defaults: "Use the settings of this server", remind: "Send reminders", delay: "Days until the first reminder",
  repeat: "Days between further reminders (0 for only one reminder)", expire: "Set a deadline for this envelope",
  days: "Days until it expires", warn: "Days between the warning and the deadline (0 for no warning)",
  invalid: "Enter whole numbers from 0 to 3650. The warning has to come after the start and before the deadline.",
};
const now = computed(() => notice(props.work)!);
const ok = computed(() => valid({ op: "notices", value: now.value }));

function change(part: Partial<Notice>) {
  const next = { ...now.value, ...part };
  // What is switched on starts with something that works.
  if (part.expire && !next.days) next.days = props.work.base!.defaults.days || 30;
  if (part.remind && !next.delay) next.delay = 1;
  setNotice(props.work, next);
}
const flag = (name: "defaults" | "remind" | "expire", event: Event) => {
  change({ [name]: (event.target as HTMLInputElement).checked });
  emit("store");
};
const number = (name: "delay" | "repeat" | "days" | "warn", event: Event) =>
  change({ [name]: (event.target as HTMLInputElement).valueAsNumber });
const shown = (n: number) => Number.isNaN(n) ? "" : n;
</script>

<template>
  <fieldset>
    <legend>{{ labels.notices }}</legend>
    <label><input name="defaults" type="checkbox" :checked="now.defaults" @change="flag('defaults', $event)" /> {{ words.defaults }}</label>
    <template v-if="!now.defaults">
      <label><input name="remind" type="checkbox" :checked="now.remind" @change="flag('remind', $event)" /> {{ words.remind }}</label>
      <template v-if="now.remind">
        <label v-for="name in (['delay', 'repeat'] as const)" :key="name">{{ words[name] }}
          <input :name="name" type="number" min="0" max="3650" :value="shown(now[name])"
            :aria-invalid="!ok" :aria-describedby="ok ? undefined : 'notice-error'" @input="number(name, $event)" @blur="emit('store')" /></label>
      </template>
      <label><input name="expire" type="checkbox" :checked="now.expire" @change="flag('expire', $event)" /> {{ words.expire }}</label>
      <template v-if="now.expire">
        <label v-for="name in (['days', 'warn'] as const)" :key="name">{{ words[name] }}
          <input :name="name" type="number" min="0" max="3650" :value="shown(now[name])"
            :aria-invalid="!ok" :aria-describedby="ok ? undefined : 'notice-error'" @input="number(name, $event)" @blur="emit('store')" /></label>
      </template>
    </template>
    <p v-if="!ok" id="notice-error" role="alert">{{ words.invalid }}</p>
    <p v-else>{{ effect(now, work.base!.defaults).join(" ") }}</p>
  </fieldset>
</template>
