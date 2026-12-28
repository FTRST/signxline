/// <reference types="vite/client" />
import "./style.css";
import { createApp } from "vue";
import App from "./App.vue";

createApp(App).mount("#app");

// A phone keyboard can shrink the visible area without changing the layout.
function revealControl() {
  const control = document.activeElement;
  if (!control?.matches("input, textarea, select, button, a")) return;
  const viewport = window.visualViewport;
  const top = viewport?.offsetTop ?? 0;
  const bottom = top + (viewport?.height ?? innerHeight);
  const banner = document.querySelector("main .identity") ?? document.querySelector("header.visit");
  const bar = banner?.getBoundingClientRect();
  const edge = bar && bar.top <= top ? Math.max(top, bar.bottom) : top;
  const box = control.getBoundingClientRect();
  if (box.top < edge) window.scrollBy(0, box.top - edge - 8);
  else if (box.bottom > bottom) window.scrollBy(0, box.bottom - bottom + 8);
}
document.addEventListener("focusin", () => requestAnimationFrame(revealControl));
window.visualViewport?.addEventListener("resize", revealControl);
