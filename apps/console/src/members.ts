import { computed, watch } from "vue";
import { editingSettings, settings } from "./queue";
import { en } from "./strings";

export interface Profile { id: number; name: string; admin: boolean }
export interface Group {
  id: number; name: string; kind: string; profile: number | null; members: number; revision: string;
  /** The brands that its members may choose. */
  brands?: string[];
}
interface Person { id: string; name: string; email: string }
export interface Member extends Person {
  status: string; profile: number; groups: number[]; self: boolean; admin: boolean; invited: boolean; revision: string;
}
export interface Grant {
  id: string; principal: Person; agent: Person; permission: string;
  start?: string; end?: string; revision: string;
}
export type Save = (path: string, method: string, message: string, revision?: string, body?: object, leave?: boolean) => void;

export function discard() { return !editingSettings.value || confirm(en.abandon); }

export function editor<T extends Member | Group>() {
  const draft = computed(() => settings.value.draft as T | undefined);
  watch(draft, value => {
    editingSettings.value = !!value && JSON.stringify(value) !== settings.value.original;
  }, { deep: true, flush: "sync" });
  function open(row?: T) {
    if (!discard()) return;
    const original = JSON.stringify(row);
    settings.value = { part: settings.value.part, draft: row && JSON.parse(original), original };
    document.getElementById("part")?.focus();
  }
  return { draft, open };
}
