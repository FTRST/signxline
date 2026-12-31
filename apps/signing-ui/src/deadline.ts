import { inject, onUnmounted, provide, ref, watch, type InjectionKey, type Ref } from "vue";
import type { Challenge } from "./api.ts";

type Ready = "locked.ready" | "phone.ready" | undefined;
const key: InjectionKey<{ waiting: Ref<boolean>; ready: Ref<Ready> }> = Symbol("waiting");
export const useWait = () => inject(key)!.waiting;
export const useReady = () => inject(key)!.ready;

export function provideWait<T extends Challenge>(
  page: Ref<T>, busy: Ref<boolean>, read: () => Promise<T>, show: (answer: T) => void,
) {
  const waiting = ref(false);
  const ready = ref<Ready>();
  provide(key, { waiting, ready });
  let timer: ReturnType<typeof setTimeout>;
  watch(page, (answer, previous) => {
    const ended = waiting.value && !answer.lockSeconds && !answer.retrySeconds;
    ready.value = ended && previous?.step === "locked" ? "locked.ready"
      : ended && previous?.retrySeconds && ["phone", "phone_code"].includes(answer.step) ? "phone.ready" : undefined;
    clearTimeout(timer);
    const end = performance.now() + 1000 * (answer.lockSeconds ?? answer.retrySeconds ?? 0);
    function update() {
      const remaining = end - performance.now();
      waiting.value = remaining > 0;
      if (waiting.value) timer = setTimeout(update, Math.ceil(remaining));
    }
    update();
  }, { immediate: true });

  let checking = false;
  let closed = false;
  async function refresh() {
    if (document.hidden || checking || busy.value || !waiting.value) return;
    checking = true;
    const before = page.value;
    try {
      const answer = await read();
      if (!closed && !busy.value && page.value === before) show(answer);
    } catch {
      // Keep the original timer if the server can't be reached.
    } finally {
      checking = false;
    }
  }
  document.addEventListener("visibilitychange", refresh);
  window.addEventListener("pageshow", refresh);
  onUnmounted(() => {
    closed = true;
    clearTimeout(timer);
    document.removeEventListener("visibilitychange", refresh);
    window.removeEventListener("pageshow", refresh);
  });
  return waiting;
}
