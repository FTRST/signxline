<script setup lang="ts">
import { computed, ref } from "vue";
import { licences } from "./api";
import { strings } from "./strings";

const open = ref(false);
// Undefined until the app has answered, and null in a build without the texts.
const text = ref<string | null>();
const failed = ref(false);
let asking = false;

// Empty while it is closed, so that the next opening is a change again, which a
// screen reader announces.
const message = computed(() => {
  if (!open.value) return "";
  if (failed.value) return strings.licences.failed;
  return text.value === null ? strings.licences.none : "";
});

async function toggle() {
  open.value = !open.value;
  // The texts can't change while the app runs, so one answer is enough.
  if (!open.value || asking || text.value !== undefined) return;
  asking = true;
  failed.value = false;
  try {
    text.value = await licences();
  } catch {
    // The app has logged it.
    failed.value = true;
  } finally {
    asking = false;
  }
}
</script>

<template>
  <section>
    <button
      id="licences-button"
      type="button"
      :aria-expanded="open"
      aria-controls="licences"
      @click="toggle"
    >
      {{ strings.licences.button }}
    </button>
    <!-- Always there, so that `aria-controls` names something. -->
    <div id="licences">
      <!-- Always there too, because a screen reader only announces a change in
           it. The texts are outside, or all of them would be read out. -->
      <p role="status">{{ message }}</p>
      <!-- In the tab order, so that the keyboard can scroll it. -->
      <div
        v-if="open && text"
        class="notes"
        role="region"
        aria-labelledby="licences-button"
        tabindex="0"
      >
        {{ text }}
      </div>
    </div>
  </section>
</template>
