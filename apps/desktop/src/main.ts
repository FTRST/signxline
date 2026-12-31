// For the types of what only Vite can import, like the style sheet.
/// <reference types="vite/client" />
import { createApp } from "vue";
import { pageReady, report, reportError } from "./api";
import App from "./App.vue";
import "./style.css";

// Before the app is mounted, so that an error while mounting is reported.
window.addEventListener("error", (event) => {
  void reportError(event.error, "window error");
});
window.addEventListener("unhandledrejection", (event) => {
  void reportError(event.reason, "unhandled rejection");
});
window.addEventListener("securitypolicyviolation", (event) => {
  // Not what was blocked, which can be an address.
  void report(`csp ${event.effectiveDirective}`);
});

const app = createApp(App);
// Vue catches the errors of components, so the listeners above don't see them.
app.config.errorHandler = (error) => {
  console.error(error);
  void reportError(error, "component");
};
app.mount("#app");

pageReady().catch((reason) => reportError(reason, "page_ready"));
