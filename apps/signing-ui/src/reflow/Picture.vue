<!-- A picture of the text view (#116). A frame without cookies fetches it with its secret, as it does the pages. -->
<script setup lang="ts">
import { ref, watchPostEffect } from "vue";
import { imageLoaded, reflowImage } from "../api.ts";
import { loadImage } from "../session.ts";

const props = defineProps<{ document: number; n: number }>();
const image = ref<HTMLImageElement>();
let renew = () => {};
watchPostEffect(cleanup => {
  if (!image.value) return;
  renew = imageLoaded();
  cleanup(loadImage(image.value, reflowImage(props.document, props.n)));
});
</script>

<template>
  <img ref="image" class="picture" @load="renew()" />
</template>
