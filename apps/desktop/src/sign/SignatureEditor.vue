<!-- The dialog in which the person makes the image of the signature, or that of the
     initials. Adapted from apps/signing-ui/src/adopt/Adopt.vue. -->
<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, shallowRef, useTemplateRef, watch } from "vue";
import Modal from "../parts/Modal.vue";
import { strings } from "../strings";
import Draw from "./Draw.vue";
import { drawPicture, type Images, type Which } from "./images";
import TypeName from "./Type.vue";

type Method = "typed" | "drawn";
// `picture` is made from `png`, so the preview shows exactly what is sent.
interface Ready {
  png: Uint8Array;
  picture: ImageBitmap;
}

const METHODS: Method[] = ["typed", "drawn"];

const props = defineProps<{ which: Which; images: Images }>();
const emit = defineEmits<{ close: [] }>();

// The first one works with a keyboard too.
const method = ref<Method>("typed");
const ready = shallowRef<Ready>();
// The image of `ready` belongs to `images` from the first try on, which may still draw it.
let isGiven = false;
// The app hasn't answered yet.
const waiting = ref(false);
const error = ref("");

const current = computed(() => props.images.picture[props.which]);
const status = computed(() => {
  if (!waiting.value) return "";
  return props.images.locked ? strings.updating : strings.dialog.wait;
});

function drop() {
  if (!isGiven) ready.value?.picture.close();
  isGiven = false;
  ready.value = undefined;
}

// Edits can be finished out of order, and only the last one counts.
let requests = 0;
async function show(pending?: Promise<Blob>) {
  requests += 1;
  const request = requests;
  drop();
  error.value = "";
  if (!pending) return;
  try {
    const blob = await pending;
    const png = new Uint8Array(await blob.arrayBuffer());
    const picture = await createImageBitmap(blob);
    if (request === requests) ready.value = { png, picture };
    else picture.close();
  } catch {
    if (request === requests) error.value = strings.signature.failed;
  }
}
onBeforeUnmount(() => {
  requests += 1;
  drop();
});

function choose(other: Method) {
  if (other === method.value) return;
  void show();
  method.value = other;
}

async function use() {
  if (!ready.value || waiting.value) return;
  const { png, picture } = ready.value;
  isGiven = true;
  waiting.value = true;
  error.value = "";
  const answer = await props.images.set(props.which, png, picture);
  waiting.value = false;
  if (answer === "accepted") {
    emit("close");
  } else if (answer === "refused") {
    // The app would refuse it again.
    drop();
    error.value = strings.signature.refused[props.which];
  } else {
    error.value = strings.signature.unheard;
  }
}

function close() {
  if (!waiting.value) emit("close");
}

const currentCanvas = useTemplateRef<HTMLCanvasElement>("currentCanvas");
const previewCanvas = useTemplateRef<HTMLCanvasElement>("previewCanvas");
function draw() {
  drawPicture(currentCanvas.value, current.value);
  drawPicture(previewCanvas.value, ready.value?.picture);
}
onMounted(draw);
watch([current, ready], draw, { flush: "post" });
</script>

<template>
  <Modal :title="strings.signature.title[which]" @close="close">
    <div class="signature-editor">
      <!-- The canvases are always there, so that they can be drawn on at once. -->
      <div :hidden="!current">
        <p>{{ strings.signature.current[which] }}</p>
        <canvas
          ref="currentCanvas"
          class="current"
          role="img"
          :aria-label="strings.signature.current[which]"
        ></canvas>
      </div>
      <p v-if="images.isFromBefore(which)">{{ strings.signature.fromBefore[which] }}</p>
      <fieldset :disabled="waiting">
        <div class="buttons" role="group" :aria-label="strings.signature.methods">
          <button
            v-for="other in METHODS"
            :key="other"
            type="button"
            :aria-pressed="other === method"
            @click="choose(other)"
          >
            {{ strings.signature[other] }}
          </button>
        </div>
        <TypeName
          v-if="method === 'typed'"
          :label="strings.signature.name[which]"
          @preview="show"
        />
        <Draw v-else :locked="waiting" @preview="show" />
      </fieldset>
      <div class="preview" :class="{ still: method === 'drawn' }">
        <canvas
          ref="previewCanvas"
          role="img"
          :hidden="!ready"
          :aria-label="strings.signature.preview"
        ></canvas>
      </div>
      <!-- Always there, because a screen reader only announces a change in them. -->
      <p role="alert">{{ error }}</p>
      <p role="status">{{ status }}</p>
    </div>
    <template #buttons>
      <div class="buttons">
        <!-- Not `disabled`, so that they keep the focus. -->
        <button type="button" class="primary" :aria-disabled="!ready || waiting" @click="use">
          {{ strings.signature.use }}
        </button>
        <button type="button" :aria-disabled="waiting" @click="close">
          {{ strings.dialog.close }}
        </button>
      </div>
    </template>
  </Modal>
</template>

<style>
.signature-editor fieldset {
  min-width: 0;
  margin: 0;
  padding: 0;
  border: none;
}
/* White in both colour schemes, as the page of a document on which the ink will be. */
.signature-editor canvas {
  max-width: 100%;
  background: #ffffff;
}
.signature-editor .current {
  max-height: 6rem;
}
.signature-editor .preview {
  margin-top: 0.75rem;
}
/* The area to draw in must not move when the preview goes at the beginning of a stroke. */
.signature-editor .preview.still {
  height: 6rem;
}
.signature-editor .preview canvas {
  max-height: 6rem;
}
.signature-editor button[aria-pressed="true"] {
  box-shadow: inset 0 0 0 2px var(--accent);
  font-weight: bold;
  text-decoration: underline;
}
</style>
