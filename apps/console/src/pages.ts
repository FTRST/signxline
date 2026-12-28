import { shallowReactive } from "vue";
import { account, image, Refused, type ImageQuery, type PageInfo } from "./api";

/** The pixels that one opening or jump may cost the server. */
const budget = 10_000_000;
/** The sizes that one request brings. */
export const windowSize = 100;
export const windowOf = (page: number) => Math.floor((page - 1) / windowSize) * windowSize + 1;

const pixels = (page: PageInfo, width: number) => width * Math.max(1, Math.round(page.height * width / page.width));

export interface Planned { page: number; width: number }

/** The images for page `number`: its own, then those of its neighbours as far as they fit in. */
export function plan(pages: PageInfo[], number: number, wanted: number): Planned[] {
  let left = budget;
  const all: Planned[] = [];
  for (const at of [number, number + 1, number - 1]) {
    const page = pages.find(p => p.number === at);
    const enough = page?.widths.find(w => w >= wanted) ?? Infinity;
    const width = page?.widths.filter(w => w <= enough && pixels(page, w) <= left).at(-1);
    if (page && width) {
      all.push({ page: at, width });
      left -= pixels(page, width);
    } else if (at === number) return [];
  }
  return all;
}

export interface Picture { url?: string; failed?: unknown }
interface Entry extends Picture { stop: AbortController }

const key = (q: ImageQuery) => JSON.stringify([account(), q.id, q.revision, q.documentId, q.page, q.width]);

let retained = 0;
let running = 0;

export function retainedImages(): number { return retained; }

function sample() {
  window.dispatchEvent(new CustomEvent("console-images", { detail: { running, retained: retainedImages() } }));
}

/** Loads and holds what is wanted, at most three images, and nothing else. */
export class Pictures {
  private held = shallowReactive(new Map<string, Entry>());
  private wanted: ImageQuery[] = [];
  private running = 0;
  private pause?: ReturnType<typeof setTimeout>;

  constructor(private failed: (error: unknown) => void) {}

  of(query: ImageQuery): Picture | undefined { return this.held.get(key(query)); }

  /** The first is the one that is shown. */
  want(queries: ImageQuery[]) {
    this.wanted = queries.slice(0, 3);
    const keys = new Set(this.wanted.map(key));
    for (const k of [...this.held.keys()]) if (!keys.has(k)) this.drop(k);
    this.pump();
  }

  retry(query: ImageQuery) {
    this.drop(key(query));
    this.pump();
  }

  close() {
    clearTimeout(this.pause);
    this.pause = undefined;
    this.want([]);
  }

  private drop(k: string) {
    const entry = this.held.get(k);
    this.held.delete(k);
    entry?.stop.abort();
    if (entry?.url) {
      URL.revokeObjectURL(entry.url);
      retained--;
      sample();
    }
  }

  private pump() {
    for (const query of this.wanted) {
      if (this.pause || this.running >= 2) return;
      if (!this.held.has(key(query))) void this.load(query);
    }
  }

  private async load(query: ImageQuery) {
    const k = key(query);
    const entry: Entry = { stop: new AbortController() };
    const live = () => this.held.get(k) === entry;
    this.held.set(k, entry);
    this.running++;
    running++;
    sample();
    try {
      const blob = await image(query, entry.stop.signal);
      if (live()) {
        this.held.set(k, { ...entry, url: URL.createObjectURL(blob) });
        retained++;
        sample();
      }
    } catch (error) {
      if (!live()) return;
      if (error instanceof Refused && error.wait !== undefined) this.later(k, error.wait);
      else {
        this.held.set(k, { ...entry, failed: error });
        this.failed(error);
      }
    } finally {
      this.running--;
      running--;
      sample();
      this.pump();
    }
  }

  /** The server is busy: it is asked again when it said, for the shown page alone. */
  private later(k: string, seconds: number) {
    this.drop(k);
    clearTimeout(this.pause);
    this.pause = setTimeout(() => {
      this.pause = undefined;
      this.pump();
    }, seconds * 1000);
    this.want(this.wanted.slice(0, 1));
  }
}
