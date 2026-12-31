<!-- A dialog above the page, for as long as it is in the template. The browser keeps the
     focus inside. Escape asks to close it. Adapted from
     apps/signing-ui/src/parts/Modal.vue. -->
<script lang="ts">
import { ref } from "vue";

// How many dialogs are open now.
export const openDialogs = ref(0);

// Something from outside waits until the dialog is closed, and this says so.
export const waitingNote = ref("");

// False in the web view of macOS 12, which can lack it. Then the page behind a dialog could
// still be used. This file stops every click there, and the page locks its inputs.
export function hasShowModal(): boolean {
  return (
    typeof HTMLDialogElement !== "undefined" &&
    typeof HTMLDialogElement.prototype.showModal === "function"
  );
}

// Reactive. A dialog is open, and the page behind it could still be used.
export function isBehind(): boolean {
  return openDialogs.value > 0 && !hasShowModal();
}

// The dialogs that are open without `showModal`. Only the last one can be used.
const flat: HTMLElement[] = [];

const FOCUSABLE = 'button, input, select, textarea, a[href], [tabindex="0"]';

function focusable(dialog: HTMLElement) {
  return Array.from(dialog.querySelectorAll<HTMLElement>(FOCUSABLE)).filter(
    (it) => !it.hasAttribute("disabled") && !it.closest("fieldset[disabled], [hidden]"),
  );
}

// What had the focus before the dialog that has just closed. One that opens in the same
// step takes this over, because the focus is on nothing then.
let left: { before: Element | null } | undefined;

function isFocusLost() {
  return document.activeElement === null || document.activeElement === document.body;
}

function focusAgain(element: Element | null) {
  if (element instanceof HTMLElement && element !== document.body && element.isConnected) {
    element.focus();
  }
}
</script>

<script setup lang="ts">
import { nextTick, onBeforeUnmount, onMounted, onUnmounted, useId, useTemplateRef } from "vue";

defineProps<{
  title: string;
  // It needs an answer now: its text is read out at once.
  urgent?: boolean;
}>();
const emit = defineEmits<{ close: [] }>();

const dialog = useTemplateRef<HTMLDialogElement>("dialog");
const heading = useTemplateRef<HTMLElement>("heading");
const id = useId();
const isNative = hasShowModal();
let before: Element | null = null;
let ending = false;

function show(it: HTMLDialogElement) {
  if (hasShowModal()) it.showModal();
  else it.setAttribute("open", "");
}

// A browser closes a dialog at the second Escape, whatever the page says.
async function closed() {
  if (ending) return;
  emit("close");
  await nextTick();
  if (!ending && dialog.value && !dialog.value.open) show(dialog.value);
}

// Without `showModal`, the browser doesn't do it.
function onEscape(event: KeyboardEvent) {
  if (!isNative && !event.isComposing) emit("close");
}

// The three functions below do what `showModal` does elsewhere: nothing behind the dialog
// can be pressed, and the focus stays in it.
function isOnTop() {
  return dialog.value !== null && flat[flat.length - 1] === dialog.value;
}

// A key that presses a button is a click too.
function onClick(event: MouseEvent) {
  if (!isOnTop()) return;
  if (event.target instanceof Node && dialog.value?.contains(event.target)) return;
  event.stopImmediatePropagation();
  event.preventDefault();
}

function onTab(event: KeyboardEvent) {
  if (event.key !== "Tab" || event.ctrlKey || event.altKey || event.metaKey) return;
  if (!isOnTop() || !dialog.value) return;
  const all = focusable(dialog.value);
  const last = all[all.length - 1] ?? heading.value;
  const first = all[0] ?? heading.value;
  const active = document.activeElement;
  let target: HTMLElement | null = null;
  if (!dialog.value.contains(active)) target = first;
  else if (!event.shiftKey) target = active === last ? first : null;
  else if (active === first || active === heading.value) target = last;
  // Between them, the browser does it.
  if (!target) return;
  event.preventDefault();
  target.focus();
}

onMounted(() => {
  before = left ? left.before : document.activeElement;
  left = undefined;
  if (dialog.value) {
    if (!isNative) {
      flat.push(dialog.value);
      // Before anything else gets it.
      document.addEventListener("click", onClick, true);
      document.addEventListener("keydown", onTab, true);
    }
    show(dialog.value);
    const first = dialog.value.querySelector<HTMLElement>("[autofocus]");
    (first ?? heading.value)?.focus();
  }
  // After the focus has moved: what is behind can be disabled from now on.
  openDialogs.value += 1;
});
onBeforeUnmount(() => {
  ending = true;
  document.removeEventListener("click", onClick, true);
  document.removeEventListener("keydown", onTab, true);
  const index = dialog.value ? flat.indexOf(dialog.value) : -1;
  if (index >= 0) flat.splice(index, 1);
  openDialogs.value -= 1;
  left = { before };
  dialog.value?.close?.();
});
onUnmounted(async () => {
  const mine = left;
  // Another dialog has opened in its place.
  if (!mine) return;
  focusAgain(mine.before);
  // Without `showModal`, that can still be disabled in this step.
  await nextTick();
  if (left !== mine) return;
  left = undefined;
  if (openDialogs.value === 0 && isFocusLost()) focusAgain(mine.before);
});
</script>

<template>
  <dialog
    ref="dialog"
    class="modal"
    :class="{ flat: !isNative }"
    :role="urgent ? 'alertdialog' : 'dialog'"
    :aria-labelledby="`${id}-title`"
    :aria-describedby="urgent ? `${id}-text` : undefined"
    aria-modal="true"
    @cancel.prevent="emit('close')"
    @close="closed"
    @keydown.esc="onEscape"
  >
    <h2 :id="`${id}-title`" ref="heading" tabindex="-1">{{ title }}</h2>
    <div :id="`${id}-text`"><slot></slot></div>
    <slot name="buttons"></slot>
    <!-- Always there, because a screen reader only announces a change in it. The messages
         of the page are behind the dialog. -->
    <p class="waiting" role="status">{{ waitingNote }}</p>
  </dialog>
</template>

<style>
/* Everything that a browser which doesn't know the element would leave out. */
.modal {
  display: block;
  position: fixed;
  inset: 0;
  z-index: 4;
  width: min(32rem, calc(100% - 2rem));
  height: fit-content;
  max-height: calc(100% - 2rem);
  margin: auto;
  padding: 1rem;
  overflow: auto;
  border: 1px solid var(--border);
  border-radius: 0.5rem;
  background: var(--background);
  color: var(--text);
}
.modal h2 {
  margin-top: 0;
}
.modal::backdrop {
  background: #000000aa;
}
/* In the place of the backdrop. */
.modal.flat {
  box-shadow: 0 0 0 100vmax #000000aa;
}
.modal label {
  display: block;
  margin: 0.75rem 0;
}
.modal :is(input:not([type="checkbox"]), select) {
  display: block;
  width: 100%;
  min-height: 2rem;
  padding: 0.25rem 0.5rem;
  border: 1px solid var(--border);
  border-radius: 0.25rem;
  background: var(--background);
  color: var(--text);
  font: inherit;
}
.modal input:read-only:not([type="checkbox"]) {
  border-style: dashed;
}
/* Not `:focus-visible`, which the web view of macOS 12 can lack. */
.modal :is(input, select):focus {
  outline: 3px solid var(--accent);
  outline-offset: 2px;
}
.modal .waiting {
  margin-bottom: 0;
}
</style>
