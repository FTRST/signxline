import { inject, onUnmounted, provide, ref, watch, type InjectionKey, type Ref } from "vue";
import type { Challenge } from "./api.ts";

const key: InjectionKey<Ref<boolean>> = Symbol("waiting");
export const useWait = () => inject(key)!;

export function provideWait(page: Ref<Challenge>) {
  const waiting = ref(false);
  provide(key, waiting);
  let timer: ReturnType<typeof setTimeout>;
  watch(page, answer => {
    clearTimeout(timer);
    const end = performance.now() + 1000 * (answer.lockSeconds ?? answer.retrySeconds ?? 0);
    function update() {
      const remaining = end - performance.now();
      waiting.value = remaining > 0;
      if (waiting.value) timer = setTimeout(update, Math.ceil(remaining));
    }
    update();
  }, { immediate: true });
  onUnmounted(() => clearTimeout(timer));
  return waiting;
}
