import { createApp } from "vue";

import "../../src/style.css";
import Sample from "./Sample.vue";

// `?text` is the agreement read as text (Plan 2.4); its part loads lazily, as in the app.
if (location.search === "?text") {
  void import("./TextSample.vue").then(({ default: text }) => createApp(text).mount("#app"));
} else {
  createApp(Sample).mount("#app");
}
