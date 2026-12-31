<!-- Asks whether a copy is to be sealed, and for the passphrase. Only shown if there is a
     seal key. The parent closes it. -->
<script setup lang="ts">
import {
  computed,
  nextTick,
  onBeforeUnmount,
  onMounted,
  ref,
  useId,
  useTemplateRef,
  watch,
} from "vue";
import type { KeyError } from "../api";
import Modal from "../parts/Modal.vue";
import type { KeyState } from "../settings/SealKey.vue";
import { strings } from "../strings";

const ERRORS: Partial<Record<KeyError["kind"], string>> = strings.sealErrors;

const props = defineProps<{
  // It can become `none` while this is open, or just before.
  sealKey: KeyState;
  saving: boolean;
  // Why the last copy couldn't be sealed.
  error: KeyError["kind"] | undefined;
}>();
const emit = defineEmits<{ save: [seal: boolean, passphrase: string | null]; close: [] }>();

const wantsSeal = ref(true);
const hasKey = computed(() => props.sealKey.state !== "none");
const isSealed = computed(() => hasKey.value && wantsSeal.value);

// The passphrase is only in the input, never in a variable that stays.
const input = useTemplateRef<HTMLInputElement>("input");
const saveButton = useTemplateRef<HTMLElement>("saveButton");
const form = useTemplateRef<HTMLElement>("form");

// Before the input goes away, or it would keep what was typed.
function clearPassphrase() {
  if (input.value) input.value.value = "";
}
watch(isSealed, clearPassphrase);
onBeforeUnmount(clearPassphrase);

const id = useId();
const isMissing = ref(false);
// The last error isn't the last message any more.
const isOld = ref(false);
// The person wanted a seal, and there is no key for it any more.
const isKeyLost = ref(false);
// In the next step, because a text that is there from the start isn't announced.
async function noteLostKey() {
  await nextTick();
  isKeyLost.value = !hasKey.value && wantsSeal.value;
  if (isKeyLost.value) isMissing.value = false;
}
onMounted(noteLostKey);

// Empty while a copy is saved, so that the same error is announced again.
const alert = computed(() => {
  if (props.saving) return "";
  if (isKeyLost.value) return strings.sealErrors.noKey;
  if (isMissing.value) return strings.saveDialog.passphraseMissing;
  if (!props.error || isOld.value) return "";
  return ERRORS[props.error] ?? strings.sealErrors.other;
});

const status = computed(() => (props.saving ? strings.saveDialog.saving : ""));

// From the event until the parent has said that it saves.
let isSent = false;
async function save() {
  if (props.saving || isSent) return;
  isMissing.value = false;
  if (!isSealed.value) {
    send(false, null);
    return;
  }
  const passphrase = input.value?.value ?? "";
  if (passphrase) {
    clearPassphrase();
    send(true, passphrase);
    return;
  }
  isOld.value = true;
  input.value?.focus();
  // Without the text in between, it wouldn't be announced again.
  await nextTick();
  isMissing.value = true;
}

function send(seal: boolean, passphrase: string | null) {
  isSent = true;
  emit("save", seal, passphrase);
  void nextTick(() => {
    isSent = false;
  });
}

function close() {
  if (!props.saving && !isSent) emit("close");
}

watch(
  () => [props.saving, props.error] as const,
  ([saving, error]) => {
    isOld.value = false;
    if (!saving && error) (input.value ?? saveButton.value)?.focus();
  },
  { flush: "post" },
);

// Before the input is there again: nothing that was said before is about this key.
watch(hasKey, (isBack) => {
  if (!isBack) return;
  isKeyLost.value = false;
  isOld.value = true;
});

// The passphrase goes with the key, and the focus with it.
watch(
  hasKey,
  () => {
    void noteLostKey();
    if (!form.value?.contains(document.activeElement)) saveButton.value?.focus();
  },
  { flush: "post" },
);
</script>

<template>
  <Modal :title="strings.saveDialog.title" @close="close">
    <form ref="form" class="save-dialog" novalidate @submit.prevent="save">
      <template v-if="hasKey">
        <label>
          <input
            v-model="wantsSeal"
            type="checkbox"
            :disabled="saving"
            @change="isMissing = false"
          />
          {{ strings.saveDialog.seal }}
        </label>
        <p>{{ strings.saveDialog.sealNote }}</p>
      </template>
      <template v-if="isSealed">
        <p v-if="sealKey.state === 'known'">{{ strings.saveDialog.key(sealKey.info.subject) }}</p>
        <p v-else>{{ strings.saveDialog.keyUnusable }}</p>
        <label>
          {{ strings.saveDialog.passphrase }}
          <!-- Not `disabled`, so that it keeps the focus. -->
          <input
            ref="input"
            type="password"
            autocomplete="off"
            :aria-describedby="`${id}-clock`"
            :readonly="saving"
            @input="isMissing = false"
          />
        </label>
        <p :id="`${id}-clock`">{{ strings.saveDialog.clock }}</p>
      </template>
      <!-- Always there, because a screen reader only announces a change in them. -->
      <p role="alert">{{ alert }}</p>
      <p role="status">{{ status }}</p>
      <div class="buttons">
        <button ref="saveButton" type="submit" class="primary" :aria-disabled="saving">
          {{ strings.saveDialog.save }}
        </button>
        <button type="button" :aria-disabled="saving" @click="close">
          {{ strings.dialog.cancel }}
        </button>
      </div>
    </form>
  </Modal>
</template>
