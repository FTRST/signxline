// For the types of what only Vite can import, like the style sheet.
/// <reference types="vite/client" />
import { createApp } from "vue";
import { logError, pageReady } from "./api";
import App from "./App.vue";
import "./style.css";

// Before the app is mounted, so that an error while mounting is reported.
window.addEventListener("error", (event) => {
  void logError(event.error ?? event.message);
});
window.addEventListener("unhandledrejection", (event) => {
  void logError(event.reason);
});
window.addEventListener("securitypolicyviolation", (event) => {
  // What was blocked is a word like "inline", or an address, which isn't sent.
  const blocked = /^[a-z-]+$/.test(event.blockedURI) ? event.blockedURI : "an address";
  void logError(`content policy: ${event.effectiveDirective} blocked ${blocked}`);
});

const app = createApp(App);
// Vue catches the errors of components, so the listeners above don't see them.
app.config.errorHandler = (error) => {
  console.error(error);
  void logError(error);
};
app.mount("#app");

pageReady().catch(logError);
