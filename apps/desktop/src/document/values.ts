// What the person filled in and placed, and the calls that bring it to the app.
import { onScopeDispose, reactive, ref, shallowRef } from "vue";
import {
  knownError,
  setValues,
  type DocumentError,
  type DocumentView,
  type FieldValue,
  type Placed,
  type Values,
} from "../api";
import { updateEnded } from "./update";

// The ID is for this page only. An index would be of another item after a deletion.
export type Item = Placed & { id: number };

export type ItemName = "text" | "date" | "check" | "signature" | "initials";

// The app knows a date only as a text with one line.
export function nameOf(kind: Placed["kind"]): ItemName {
  if (typeof kind === "string") return kind;
  return kind.text.multiline ? "text" : "date";
}

export function isEmpty({ value }: FieldValue): boolean {
  return value === "" || value === null || value === false;
}

function copyFields(fields: Record<string, FieldValue>): Record<string, FieldValue> {
  return Object.fromEntries(Object.entries(fields).map(([group, value]) => [group, { ...value }]));
}

// Without the ID, which the app would refuse.
function copyPlaced({ page, rect, kind }: Placed): Placed {
  return {
    page,
    rect: { ...rect },
    kind: typeof kind === "string" ? kind : { text: { ...kind.text } },
  };
}

// `mayLack`: the app may have refused values that this page doesn't know of, because it
// was loaded again. They have to be sent once before a copy.
export function useValues(view: DocumentView, mayLack = false) {
  let lastId = 0;
  const withId = (placed: Placed): Item => ({ ...copyPlaced(placed), id: ++lastId });

  const fields: Record<string, FieldValue> = reactive(copyFields(view.values.fields));
  const items = shallowRef<readonly Item[]>(view.values.placed.map(withId));
  const unsaved = ref(view.unsaved);
  // The app refused the last values.
  const refused = ref(false);
  // An update is being installed, and the app didn't take the last values.
  const locked = ref(false);
  // What can't be drawn: groups, and IDs of items.
  const unusable = reactive({ groups: new Set<string>(), items: new Set<number>() });
  for (const { group, unusable: isUnusable } of view.fields) {
    const value = fields[group];
    // Whoever has cleared it before the page was loaded again is done with it.
    if (isUnusable && value && !isEmpty(value)) unusable.groups.add(group);
  }

  let changes = 0;
  // There are values that no call has taken along yet.
  let dirty = false;
  let running = false;
  // Nothing is sent before the update has ended.
  let updating = false;
  // Whether the app has the values of the last call.
  let accepted = !mayLack;
  // The last call failed in a way that isn't the app's. So it may not know that there is
  // work, and would close the document.
  let unheard = false;
  // The numbers of the last call that was sent, and of the last one that was accepted.
  let lastSent = 0;
  let lastAccepted = 0;
  let stopped = false;
  const waiting: ((hasAll: boolean) => void)[] = [];

  function snapshot(): Values {
    return { fields: copyFields(fields), placed: items.value.map(copyPlaced) };
  }

  // Sends all values, and again until the app has the last ones. One call at a time, so
  // that an old one never arrives after a newer one.
  async function send() {
    dirty = true;
    if (running) return;
    running = true;
    while (dirty && !stopped) {
      if (updating) {
        locked.value = true;
        await updateEnded();
        if (stopped) break;
        updating = false;
      }
      // Together with the snapshot: what is changed after it is sent by the next call.
      dirty = false;
      lastSent += 1;
      try {
        await setValues(view.id, snapshot());
        // One call at a time, so this is still the number of this one.
        lastAccepted = lastSent;
        accepted = true;
        unheard = false;
        refused.value = false;
        locked.value = false;
      } catch (error) {
        accepted = false;
        const kind = knownError<DocumentError>(error, "set_values")?.kind;
        unheard = kind === undefined;
        if (kind === "updating") {
          updating = dirty = true;
        } else {
          refused.value = true;
          // Else nobody could correct it.
          locked.value = false;
        }
      }
    }
    // In the same step as the last look at `dirty`: a change can't come in between, and
    // the next one starts a new loop.
    running = false;
    for (const tell of waiting.splice(0)) tell(hasAll());
  }

  function hasAll() {
    return accepted && !dirty;
  }

  function noteChange() {
    changes += 1;
    unsaved.value = true;
    void send();
  }

  // Once nothing is on its way: whether the app has the last values.
  function settled(): Promise<boolean> {
    if (!running) return Promise.resolve(hasAll());
    return new Promise((resolve) => waiting.push(resolve));
  }

  // The same before a copy. What the app may lack is sent again first.
  function readyToCopy(): Promise<boolean> {
    if (!running && !accepted) void send();
    return settled();
  }

  // The document isn't shown any more, so nobody needs the end of an update.
  onScopeDispose(() => {
    stopped = true;
  }, true);

  return {
    fields,
    items,
    unsaved,
    refused,
    locked,
    unusable,
    settled,
    readyToCopy,
    isUnheard: () => unheard,
    // The calls of `set_values` have numbers from 1, and 0 is none. So the page can tell
    // whether the app has accepted values that were sent after some moment.
    lastSent: () => lastSent,
    lastAccepted: () => lastAccepted,

    setField(group: string, value: FieldValue) {
      fields[group] = value;
      unusable.groups.delete(group);
      noteChange();
    },
    addItem(placed: Placed): number {
      const item = withId(placed);
      items.value = [...items.value, item];
      noteChange();
      return item.id;
    },
    changeItem(id: number, change: Partial<Pick<Placed, "rect" | "kind">>) {
      items.value = items.value.map((item) => (item.id === id ? { ...item, ...change } : item));
      unusable.items.delete(id);
      noteChange();
    },
    removeItem(id: number) {
      items.value = items.value.filter((item) => item.id !== id);
      unusable.items.delete(id);
      noteChange();
    },

    // Something else that a copy draws has changed: an image. The app knows it already.
    noteOtherChange() {
      changes += 1;
      unsaved.value = true;
    },
    // Sends all values once more, also if the app has them, and answers as `settled`.
    // They are no work for the app then, but it forgets that the user wanted to end it.
    sendAgain(): Promise<boolean> {
      void send();
      return settled();
    },

    // How often something was changed.
    changeCount: () => changes,
    // A copy was written, and the app said then whether there is other work.
    // `count` is how many changes there were when it was asked.
    noteSaved(isUnsaved: boolean, count: number) {
      unsaved.value = isUnsaved || changes !== count;
    },
    // `save_copy` said that an update is being installed. Sends all values once that
    // has failed.
    resend() {
      updating = locked.value = true;
      accepted = false;
      void send();
    },
  };
}
