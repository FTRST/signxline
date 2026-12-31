<!-- Who can answer a question about the documents. -->
<script setup lang="ts">
import { computed } from "vue";

import { useSession } from "../session.ts";
import { t } from "../strings.ts";
import Modal from "./Modal.vue";
import SenderLines from "./SenderLines.vue";

const emit = defineEmits<{ close: [] }>();
const { state } = useSession();
const sender = computed(() => state.value.sender);
// Encoded, so that nothing in it can add another recipient or a text.
const mail = computed(() => `mailto:${encodeURIComponent(sender.value?.email ?? "").replaceAll("%40", "@")}`);
</script>

<template>
  <Modal :title="t('help.title')" @close="emit('close')">
    <template v-if="sender">
      <p>{{ t("help.text") }}</p>
      <dl>
        <SenderLines :sender="sender" />
        <dt>{{ t("email") }}</dt>
        <dd><a :href="mail">{{ sender.email }}</a></dd>
      </dl>
    </template>
    <p>{{ t("help.later") }}</p>
    <p v-if="state.abuseUrl"><a :href="state.abuseUrl">{{ t("help.abuse") }}</a></p>
    <template #buttons>
      <button type="button" class="main" @click="emit('close')">{{ t("close") }}</button>
    </template>
  </Modal>
</template>
