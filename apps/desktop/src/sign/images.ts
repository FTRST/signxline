// The images of the signature and of the initials, and the calls that bring them to the
// app. As document/values.ts for the values, but for the whole run: the app keeps the
// images until it ends, whatever document is open.
import { reactive, ref, shallowReactive } from "vue";
import { knownError, setSignature, type DocumentError } from "../api";
import { updateEnded } from "../document/update";

export type Which = "signature" | "initials";
// Whether the document draws this image somewhere.
export type Uses = (which: Which) => boolean;
export type Answer = "accepted" | "refused" | "failed";

export interface Images {
  // Reactive. The image that the places draw; undefined without one, or if only the app
  // has it.
  readonly picture: { readonly signature?: ImageBitmap; readonly initials?: ImageBitmap };
  // Reactive. The app has one, or will: one is on its way or waits to be sent again.
  has(which: Which): boolean;
  // Reactive. The app has one from before this page was loaded.
  isFromBefore(which: Which): boolean;
  // What `document()` says. Only for an image that this page has not set itself.
  noteDocument(view: { hasSignature: boolean; hasInitials: boolean }): void;
  // Sends it. Answers once the app has accepted or refused this image, or the later one
  // that took its place. During an update it waits for its end and sends again, so it can
  // take long.
  set(which: Which, png: Uint8Array, picture: ImageBitmap): Promise<Answer>;
  // Once nothing is on its way: whether the app has the last image of each kind that `uses`
  // names. After `refused`, that is none.
  settled(uses: Uses): Promise<boolean>;
  // The same before a copy: sends again first what the app may lack and `uses` names.
  readyToCopy(uses: Uses): Promise<boolean>;
  // The last call for an image that `uses` names failed in a way that isn't the app's.
  isUnheard(uses: Uses): boolean;
  // Reactive. An update is being installed, and the app didn't take the last image.
  readonly locked: boolean;
  // Reactive. How often `set` was called for it.
  changes(which: Which): number;
}

const KINDS: Which[] = ["signature", "initials"];

interface Kept {
  // The last one, to send it again.
  png?: Uint8Array;
  // This page has set one, so it knows more than `document()`.
  isOwn: boolean;
  // No call has taken it along yet.
  dirty: boolean;
  // The app has what this page knows of: the last image, or none after it was refused.
  accepted: boolean;
  unheard: boolean;
  // The app didn't take it because of an update.
  held: boolean;
  waiting: ((answer: Answer) => void)[];
}

export function useImages(): Images {
  const kept: Record<Which, Kept> = { signature: nothing(), initials: nothing() };
  const picture = shallowReactive<{ signature?: ImageBitmap; initials?: ImageBitmap }>({});
  const present = reactive({ signature: false, initials: false });
  const before = reactive({ signature: false, initials: false });
  const changes = reactive({ signature: 0, initials: 0 });
  const locked = ref(false);

  let running = false;
  // What the call in flight takes along.
  let inFlight: Which | undefined;
  // Nothing is sent before the update has ended.
  let updating = false;
  const waiting: (() => void)[] = [];

  // Sends what is dirty, and again until the app has the last ones. One call at a time, so
  // that an old one never arrives after a newer one.
  async function send() {
    if (running) return;
    running = true;
    for (;;) {
      if (updating) {
        locked.value = true;
        await updateEnded();
        updating = false;
      }
      const which = KINDS.find((kind) => kept[kind].dirty);
      if (!which) break;
      await sendOne(which, kept[which]);
    }
    // In the same step as the last look at `dirty`, as in values.ts.
    running = false;
    for (const tell of waiting.splice(0)) tell();
  }

  async function sendOne(which: Which, image: Kept) {
    // Together with the image: one that is set after this is sent by the next call.
    image.dirty = false;
    if (!image.png) return;
    let answer: Answer = "accepted";
    inFlight = which;
    try {
      await setSignature(which, image.png);
      image.accepted = true;
      image.unheard = false;
    } catch (error) {
      const kind = knownError<DocumentError>(error, "set_signature")?.kind;
      image.accepted = false;
      image.unheard = kind === undefined;
      if (kind === "updating") {
        updating = image.dirty = image.held = true;
        return;
      }
      answer = kind === undefined ? "failed" : "refused";
    } finally {
      inFlight = undefined;
    }
    image.held = false;
    locked.value = KINDS.some((kind) => kept[kind].held);
    // A newer one has come, and this answer isn't about that.
    if (image.dirty) return;
    if (answer === "refused") forget(which, image);
    for (const tell of image.waiting.splice(0)) tell(answer);
  }

  // The app has dropped the one before too.
  function forget(which: Which, image: Kept) {
    image.png = undefined;
    image.accepted = true;
    present[which] = false;
    picture[which] = undefined;
  }

  function hasAll(uses: Uses) {
    return KINDS.every((which) => !uses(which) || (kept[which].accepted && !kept[which].dirty));
  }

  function settled(uses: Uses): Promise<boolean> {
    if (!running) return Promise.resolve(hasAll(uses));
    return new Promise((resolve) => waiting.push(() => resolve(hasAll(uses))));
  }

  return {
    picture,
    has: (which) => present[which],
    isFromBefore: (which) => before[which],
    noteDocument({ hasSignature, hasInitials }) {
      const found = { signature: hasSignature, initials: hasInitials };
      for (const which of KINDS) {
        if (!kept[which].isOwn) present[which] = before[which] = found[which];
      }
    },
    set(which, png, bitmap) {
      const image = kept[which];
      image.png = png;
      image.isOwn = image.dirty = true;
      image.accepted = false;
      present[which] = true;
      before[which] = false;
      // The one before isn't closed here: a place that hasn't been updated yet could still
      // draw it, which would be an error then. It is small, and goes by itself.
      picture[which] = bitmap;
      changes[which] += 1;
      const answer = new Promise<Answer>((resolve) => image.waiting.push(resolve));
      void send();
      return answer;
    },
    settled,
    readyToCopy(uses) {
      for (const which of KINDS) {
        const image = kept[which];
        // The call in flight can still be the one that brings it.
        if (uses(which) && image.png && !image.accepted && inFlight !== which) image.dirty = true;
      }
      void send();
      return settled(uses);
    },
    isUnheard: (uses) => KINDS.some((which) => uses(which) && kept[which].unheard),
    get locked() {
      return locked.value;
    },
    changes: (which) => changes[which],
  };
}

function nothing(): Kept {
  return {
    isOwn: false,
    dirty: false,
    accepted: true,
    unheard: false,
    held: false,
    waiting: [],
  };
}

// Without a picture, the canvas is empty and has no size.
export function drawPicture(
  canvas: HTMLCanvasElement | null,
  picture: ImageBitmap | undefined,
): void {
  const context = canvas?.getContext("2d");
  if (!canvas || !context) return;
  // This empties it too.
  canvas.width = picture?.width ?? 0;
  canvas.height = picture?.height ?? 0;
  if (picture) context.drawImage(picture, 0, 0);
}
