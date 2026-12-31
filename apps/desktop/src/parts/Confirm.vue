<!-- A question with two answers. Another question needs another `key`, or this one would
     still count as answered. -->
<script setup lang="ts">
import Modal from "./Modal.vue";

defineProps<{
  title: string;
  text: string;
  // The labels of the buttons.
  yes: string;
  no: string;
  // Why it is asked now. It comes before the text.
  reason?: string;
}>();
const emit = defineEmits<{ yes: []; no: [] }>();

let isAnswered = false;
function answer(isYes: boolean) {
  if (isAnswered) return;
  isAnswered = true;
  if (isYes) emit("yes");
  else emit("no");
}
</script>

<template>
  <Modal :title="title" urgent @close="answer(false)">
    <p v-if="reason">{{ reason }}</p>
    <p>{{ text }}</p>
    <template #buttons>
      <div class="buttons">
        <!-- First and with the focus, so that Enter gives nothing up. -->
        <button type="button" autofocus @click="answer(false)">{{ no }}</button>
        <button type="button" @click="answer(true)">{{ yes }}</button>
      </div>
    </template>
  </Modal>
</template>
