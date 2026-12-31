// Where the signer is on their way. The server decides it; the page shows it.

import { computed, ref } from "vue";

import { ApiError, answered, fetchImage, forgetSecret, getState, handOver, later, open, resume, type Problem, type State, type Step, type Value } from "./api.ts";

const state = ref<State>({ step: "opening" });
const busy = ref(false);
/** The steps that show something of the envelope, or let one enter something. */
const LIVE: Step[] = ["host_presence", "guest_identity", "access_code", "phone", "phone_code", "disclosure", "overview", "fields", "read_only"];
const live = computed(() => LIVE.includes(state.value.step));

/** The kind of address this page was opened at, if it had a token. */
let door: "link" | "view" | undefined;

// Survives the idle screen and a new access-code challenge, only in this page.
let link: string | undefined;
export type Draft = Map<string, { value: Value | null; incomplete?: boolean; seq: number; label: string; revision: string }>;
const draft: Draft = new Map();
const lost = ref<string[]>([]);
let destination: string | undefined;
let reopening = false;
// One replacement per batch of offline edits. A server refusing the new
// session too must not cause a loop of opens, content reads and saves.
let replaced = false;

function savedDraft() {
  replaced = false;
}

let generation = 0;

function closeLost() {
  lost.value = [];
  draft.clear();
  show({ step: "over", redirect: destination });
}

/** One session per page, so everyone gets the same. */
export function useSession() {
  return { state, busy, show, live, run, background, start, handDevice, leave, expire, draft, lost, closeLost, savedDraft };
}

function show(next: State) {
  if (next.step !== state.value.step || next.redirect) generation++;
  if (next.step === "declined") draft.clear();
  if (next.step === "over" && draft.size) {
    if (link && !replaced) {
      replaced = reopening = true;
      state.value = { step: "checking" };
      // Unmount the old fields before asking for the new session's content.
      if (!busy.value) void Promise.resolve().then(reopen);
      return;
    }
  }
  const retryable = next.step === "problem" && ["offline", "too_many", "fault"].includes(next.problem ?? "");
  const terminal = !LIVE.includes(next.step) && !["checking", "held", "waiting", "locked"].includes(next.step)
    && !retryable;
  if (draft.size && (terminal || next.redirect)) {
    destination = next.redirect;
    lost.value = [...draft.values()].map(change => change.label);
    if (next.redirect) next = { step: "over" };
  }
  if (terminal || next.redirect || lost.value.length) {
    forgetSecret();
    reopening = false;
    draft.clear();
    link = undefined;
  }
  if (!next.redirect) {
    state.value = next;
  } else if (/^https?:\/\//i.test(next.redirect)) {
    state.value = { step: "leaving" };
    // This window, which may be a frame: a browser can refuse a frame that moves the
    // window around it. Replaced, so that Back doesn't lead to a page that has ended.
    window.location.replace(next.redirect);
  } else {
    state.value = { step: "over" };
  }
}

function reopen() {
  if (reopening && link) return enter(() => exchange("link", link!));
}

const fail = (problem: Problem) => show({ step: "problem", problem });

/** The state that an error is, if no screen can explain it. */
function ending(error: unknown): State | undefined {
  const { code, redirect } = error instanceof ApiError ? error : new ApiError("fault");
  if (code === "session_over") {
    const expired = state.value.step === "checking" || overdue(state.value);
    return { step: "over", redirect, timeoutPage: expired ? state.value.timeoutPage : undefined, brand: state.value.brand };
  }
  if (code === "no_cookie") {
    // It was set a moment ago, or this is a reload, perhaps in another browser.
    return { step: "problem", problem: door ? "cookies" : "no_session" };
  }
  if (code === "unavailable") {
    return { step: "problem", problem: "unavailable", brand: state.value.brand };
  }
  if (code === "unknown_link") {
    return { step: "problem", problem: door ?? "link" };
  }
}

async function ask(call: () => Promise<State | void>): Promise<State | void> {
  try {
    return await call();
  } catch (error) {
    const end = ending(error);
    if (end) {
      return end;
    }
    throw error;
  }
}

/** The device slept, or the network did, until the session's time was over. */
function overdue({ step, idleSeconds = 0 }: State) {
  return LIVE.includes(step) && Date.now() - answered.value.sent >= idleSeconds * 1000;
}

/**
 * Makes a call and shows the state it answers. One at a time: while `busy`, it does
 * nothing, so a second tap is harmless. It rejects with the errors that the screen
 * explains, such as `wrong_code` or `offline`.
 */
async function run(call: () => Promise<State | void>): Promise<void> {
  if (busy.value) {
    return;
  }
  busy.value = true;
  const started = generation;
  let next: State | void;
  try {
    next = await ask(call).catch(async (error) => {
      if (!(error instanceof ApiError) || error.code !== "wrong_step") {
        throw error;
      }
      // Another tab or device was faster.
      const now = await ask(getState);
      if (now?.step === state.value.step) {
        throw error;
      }
      return now;
    });
    // Such an answer may show documents that nobody may see any more.
    while (next && overdue(next)) {
      next = await ask(getState);
    }
  } finally {
    // Before the next screen is there, which may have a call of its own.
    busy.value = false;
    if (started !== generation) void reopen();
  }
  if (next && started === generation) {
    show(next);
  }
}

/**
 * Makes a call that loads or saves something beside the others, and gives its answer: none
 * if the page has gone on to another step instead.
 */
async function background<T>(call: () => Promise<T>): Promise<T | undefined> {
  const started = generation;
  try {
    const answer = await call();
    return generation === started ? answer : undefined;
  } catch (error) {
    if (generation !== started) {
      return;
    }
    const end = ending(error);
    if (end) {
      return show(end) as undefined;
    }
    if (error instanceof ApiError && error.code === "wrong_step") {
      await run(getState);
      if (generation !== started) {
        return;
      }
    }
    throw error;
  }
}

/** A plain image needs no fetch. The caller releases a framed image when replaced. */
export function loadImage(image: HTMLImageElement, url: string) {
  const stop = new AbortController();
  const request = fetchImage(url, stop.signal);
  if (!request) {
    image.src = url;
    return () => {};
  }
  let source: string | undefined;
  void background(() => request)
    .then(blob => {
      if (!blob || stop.signal.aborted) return;
      source = URL.createObjectURL(blob);
      image.src = source;
    })
    .catch(() => {
      if (!stop.signal.aborted) image.dispatchEvent(new Event("error"));
    });
  return () => {
    stop.abort();
    if (source) URL.revokeObjectURL(source);
  };
}

async function exchange(kind: "link" | "view", token: string): Promise<State> {
  const { id, state, redirect } = await open(kind, token);
  if (id) {
    reopening = false;
    window.history.replaceState(null, "", `/signing/s/${encodeURIComponent(id)}`);
    link = kind === "link" ? token : undefined;
  }
  return state ?? { step: "over", redirect };
}

/** Opens what the address names. The token leaves the address bar once it is used. */
async function start(): Promise<void> {
  const [, kind, name] =
    window.location.pathname.match(/^\/(s|signing\/view|signing\/s)\/([^/]+)$/) ?? [];
  if (!name) {
    return fail("link");
  }
  if (kind !== "signing/s") {
    door = kind === "s" ? "link" : "view";
  }
  await enter(async () => {
    if (kind === "signing/s") {
      return reopening && link ? exchange("link", link) : resume(name);
    }
    return exchange(door!, name);
  });
}

/** A call without which there is nothing to show: its errors are a problem of the page. */
async function enter(call: () => Promise<State>): Promise<void> {
  try {
    await run(call);
  } catch (error) {
    const code = error instanceof ApiError ? error.code : "";
    fail(code === "offline" ? "offline" : code === "too_many_requests" ? "too_many" : "fault");
  }
}

/** The guest gets a session of their own, and nothing that the page kept for the host. */
function handDevice(): Promise<void> {
  return run(async () => {
    const { id, state } = await handOver();
    window.history.replaceState(null, "", `/signing/s/${encodeURIComponent(id)}`);
    link = undefined;
    draft.clear();
    return state;
  });
}

/** "Finish later". */
function leave(): Promise<void> {
  return run(async () => {
    const next = await later();
    if (next.redirect || next.step === "returned") {
      return next;
    }
    // Only at the host's own step it says who was to come.
    const { step, inPerson } = state.value;
    return { ...next, step: step === "read_only" ? "done" : "later", inPerson };
  });
}

/**
 * The idle time is over: nothing is shown any more. The server knows where a view goes then.
 * It is asked when the time is surely over there too, since asking before that would start
 * it anew. A second more is for clocks that don't run alike.
 */
async function expire(): Promise<void> {
  const end = answered.value.received + (state.value.idleSeconds ?? 0) * 1000 + 1000;
  show({ step: "checking", timeoutPage: state.value.timeoutPage, brand: state.value.brand });
  if (end > Date.now()) {
    await new Promise((resolve) => setTimeout(resolve, end - Date.now()));
  }
  await enter(getState);
}
