import { ref, shallowRef } from "vue";
import { sendEntries, setSendEntries, discardSendEntries, type DocumentView } from "../api";
import type { SendEntries } from "./types";
import { problem } from "./messages";

export function useEntries(view: DocumentView) {
  const data = shallowRef<SendEntries>({
    signers: [{ name: "", email: "", fields: [] }],
    inOrder: false,
    subject: Array.from(view.name.replace(/\.pdf$/i, ""))
      .slice(0, 100)
      .join(""),
    message: "",
  });
  const unsaved = ref(false);
  const error = ref("");
  const loaded = ref(false);
  let revision = 0;
  let unheard = false;
  let tail = sendEntries(view.id)
    .then((result) => {
      revision = result.revision;
      if (result.entries) data.value = result.entries;
      unsaved.value = result.unsaved;
      loaded.value = true;
    })
    .catch((reason) => {
      error.value = problem(reason);
    });

  // Queue immutable snapshots. A later complete snapshot also covers a missed change.
  function change(next: SendEntries) {
    data.value = next;
    unsaved.value = true;
    const mine = ++revision;
    tail = tail.then(async () => {
      try {
        await setSendEntries(view.id, mine, next);
        unheard = false;
        error.value = "";
      } catch (reason) {
        unheard = true;
        error.value = problem(reason);
      }
    });
  }
  async function settled() {
    for (;;) {
      const last = tail;
      await last;
      if (last === tail) return !unheard;
    }
  }
  async function ready() {
    if (!(await settled())) change(data.value);
    return loaded.value && (await settled());
  }
  async function refresh() {
    if (!(await settled()) || !loaded.value) return;
    try {
      const result = await sendEntries(view.id);
      if (result.revision === revision) unsaved.value = result.unsaved;
    } catch (reason) {
      error.value = problem(reason);
    }
  }
  async function discard() {
    await settled();
    await discardSendEntries(view.id);
    unheard = false;
    unsaved.value = false;
  }
  return {
    data,
    unsaved,
    error,
    loaded,
    change,
    settled,
    ready,
    refresh,
    discard,
    revision: () => revision,
  };
}
export type Entries = ReturnType<typeof useEntries>;
