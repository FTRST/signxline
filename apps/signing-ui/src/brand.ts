import { ref, watch, watchEffect } from "vue";
import { fetchImage, logoUrl } from "./api.ts";

type Pair = { background: string; text: string };
type Link = { text: string; address: string };
export interface Brand {
  name: string;
  header: Pair;
  button: Pair;
  logo: boolean;
  links?: { aboutDocusign?: Link; closeButton?: Link };
}

export function useBrand(brand: () => Brand | undefined, urlForLogo = logoUrl) {
  watchEffect(cleanup => {
    const b = brand();
    if (!b) return;
    const root = document.documentElement.style;
    const colors = {
      "--header-bg": b.header.background, "--header-text": b.header.text,
      "--button-bg": b.button.background, "--button-text": b.button.text,
    };
    for (const [key, value] of Object.entries(colors)) root.setProperty(key, value);
    cleanup(() => Object.keys(colors).forEach(key => root.removeProperty(key)));
  });

  const logo = ref("");
  watch(() => brand()?.logo ? urlForLogo() : "", async (url, _, cleanup) => {
    logo.value = "";
    if (!url) return;
    const controller = new AbortController();
    let object: string | undefined;
    cleanup(() => {
      controller.abort();
      if (object) URL.revokeObjectURL(object);
    });
    const pending = fetchImage(url, controller.signal);
    if (!pending) {
      logo.value = url;
      return;
    }
    const blob = await pending.catch(() => undefined);
    if (blob && !controller.signal.aborted) {
      object = URL.createObjectURL(blob);
      logo.value = object;
    }
  }, { immediate: true });
  return logo;
}
