import { createApp, nextTick } from "vue";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { act } from "./actions";
import { first, openVisit, shown } from "./visit";
import { accept, finish, LostSession, snapshot, step, type Session, type VisitInfo } from "./api";
import App from "./App.vue";
import { dirty, enqueue, keep, type Work } from "./queue";
import { base, leave, waiting } from "./visit";

const home = location.href;
const session = { account: "42", scope: "visit:7", name: "Pat", csrf: "secret", rights: ["send"], step: "Prepare",
  accounts: [], maxBytes: 1, maxFiles: 1, expiresAt: new Date(Date.now() + 3600000).toISOString() } as Session;
const back = "https://app.example/finish?event=sessionEnd";
const reply = (data: unknown) => ({ ok: true, json: () => data });
const over = { ok: false, status: 401, json: () => ({}) };
const fetch = vi.fn();
const replace = vi.fn();

beforeEach(() => {
  history.replaceState(null, "", "/console/visit/7/");
  vi.stubGlobal("fetch", fetch);
  vi.spyOn(location, "replace").mockImplementation(replace);
  accept(session);
});
afterEach(() => {
  history.replaceState(null, "", home);
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  fetch.mockReset();
  replace.mockReset();
  shown.value = first.value = waiting.value = undefined;
  vi.useRealTimers();
  keep();
});

const asked = () => fetch.mock.calls.map(([url]) => url);

it("exit: a visit uses the API below its own path", async () => {
  fetch.mockResolvedValue(reply({}));
  await snapshot({ id: "a" });
  await step("activity");
  await finish("cancel");
  expect(asked()).toEqual(["/console/visit/7/api/envelopes/a", "/console/visit/7/api/step", "/console/visit/7/api/finish"]);
  expect(fetch.mock.calls.slice(1).map(([, sent]) => sent.body)).toEqual(['{"direction":"activity"}', '{"outcome":"cancel"}']);
  history.replaceState(null, "", "/console/");
  expect(base()).toBe("/console/api/");
});

it("exit: the action that ends the visit says where to go", async () => {
  const request = { id: "a", revision: "1", action: "send" as const, confirmation: { proposal: { action: "send" as const }, token: "t", acknowledged: [] } };
  const work = { id: "a" } as Work;
  fetch.mockResolvedValueOnce(reply({ exit: { redirect: back } }));
  await expect(act(work, request)).rejects.toBeInstanceOf(LostSession);
  expect(await leave()).toBe("left");
  expect(replace.mock.calls).toEqual([[back]]);
  expect(fetch).toHaveBeenCalledTimes(1);

  // The answer is lost, and the visit is gone when the page asks again.
  fetch.mockRejectedValueOnce(new TypeError()).mockResolvedValueOnce(over);
  await expect(act({ id: "a" } as Work, request)).rejects.toBeInstanceOf(LostSession);
  fetch.mockResolvedValueOnce(reply({ redirect: back }));
  expect(await leave()).toBe("left");
  expect(asked().at(-1)).toBe("/console/visit/7/api/exit");
});

it.each([[{ redirect: back }, 1], [{}, 0]])("exit: a visit that is over leaves with %o", async (exit, times) => {
  fetch.mockResolvedValueOnce(over).mockResolvedValueOnce(reply(exit));
  const root = document.createElement("div");
  const app = createApp(App);
  app.mount(root);
  await vi.waitFor(() => expect(fetch).toHaveBeenCalledTimes(2));
  await vi.waitFor(() => expect(replace).toHaveBeenCalledTimes(times));
  await nextTick();
  await nextTick();
  expect(root.querySelector("a[href='/console/login']")).toBeNull();
  if (!times) expect(root.textContent).toContain("Go back to the application");
  app.unmount();
});

const info = { kind: "sender", issuer: "Pat", application: "Orders", accountId: "42", accountName: "Lease Ltd", targetId: "a", start: "Prepare",
  canReturn: true, exits: ["save", "cancel"], steps: ["forward"], continues: false, idleAt: "", endsAt: "" } as VisitInfo;
const page = { id: "a", revision: "1", version: "1", subject: "Lease", message: "", owner: "Pat", status: "created", completion: "none",
  documents: [], dependencies: [], people: [], held: [], missing: [], fields: [], fieldTypes: [], locks: [], turns: [], files: [], rights: [],
  notice: { defaults: true }, defaults: { days: 120 }, workflow: { phase: "", waits: [], visits: [], pauses: [], branches: [], due: [] } };
const late = (minutes: number) => new Date(Date.now() + minutes * 60000).toISOString();

/** Answers by path. `calls` holds what was posted. */
function serve(user: Session, answers: Record<string, (sent?: { method?: string }) => unknown> = {}) {
  const calls: string[] = [];
  fetch.mockImplementation(async (url: string, sent?: { method?: string; body?: string }) => {
    const name = url.replace("/console/visit/7/api/", "").replace(/\?.*/, "");
    if (sent?.method === "POST") calls.push(name + " " + sent.body);
    if (answers[name]) return answers[name](sent);
    if (name === "session") return reply(user);
    if (name === "envelopes") return reply({ rows: [], total: 0 });
    return reply(page);
  });
  return calls;
}
function open() {
  const root = document.body.appendChild(document.createElement("div"));
  const app = createApp(App);
  app.mount(root);
  const click = (name: string) => {
    const button = [...root.querySelectorAll("button")].find(b => b.textContent!.trim() === name);
    expect(button, name).toBeTruthy();
    button!.click();
  };
  const has = (text: string) => vi.waitFor(() => expect(root.textContent).toContain(text));
  return { root, click, has, close() { app.unmount(); root.remove(); } };
}

it("banner: says who acts where, and leads through the steps to the application", async () => {
  const user = { ...session, visit: info };
  const later = { ...user, step: "Tagger", visit: { ...info, steps: ["back"] } } as Session;
  const calls = serve(user, { step: () => reply(later), finish: () => reply({ redirect: back }) });
  const { root, click, has, close } = open();
  await has("Lease Ltd");
  for (const text of [location.host, "Pat", "42", "Orders", "Preparing and sending one envelope"]) {
    expect(root.querySelector("header")!.textContent).toContain(text);
  }
  await has("Lease");
  click("Continue");
  await vi.waitFor(() => expect(root.textContent).toContain("Back"));
  expect(root.textContent).not.toContain("Continue");
  click("Save and leave");
  await vi.waitFor(() => expect(replace.mock.calls).toEqual([[back]]));
  expect(calls).toEqual(['step {"direction":"forward"}', 'finish {"outcome":"save"}']);
  await vi.waitFor(() => expect(root.textContent).not.toContain("Lease"));
  close();
});

it("banner: without a way back nothing offers one, and the page says that it is done", async () => {
  serve({ ...session, visit: { ...info, canReturn: false } });
  const { root, has, close } = open();
  await has("Lease");
  for (const name of ["Save and leave", "Cancel", "Return to application"]) expect(root.textContent).not.toContain(name);
  close();
  accept(session);
  fetch.mockResolvedValueOnce(reply({ exit: {} }));
  await expect(act({ id: "a" } as Work, { id: "a", revision: "1", action: "send",
    confirmation: { proposal: { action: "send" }, token: "t", acknowledged: [] } })).rejects.toBeInstanceOf(LostSession);
  expect(await leave()).toBe("done");
  expect(replace).not.toHaveBeenCalled();
});

it.each([["list", undefined], ["draft", "finish"], ["documents", undefined]])("start: an account's visit begins with the %s", async (start, posted) => {
  const user = { ...session, step: undefined, rights: ["list"], visit: { ...info, kind: "console", start, steps: [], targetId: start === "list" ? undefined : "a" } } as Session;
  const calls = serve(user, { finish: () => reply({ redirect: back }) });
  const { click, has, close } = open();
  await has("Return to application");
  if (start !== "list") {
    await has("Routing");
    click("Back to envelopes");
  }
  if (posted) await vi.waitFor(() => expect(replace.mock.calls).toEqual([[back]]));
  else await has("No envelopes on this page.");
  expect(calls).toEqual(posted ? ['finish {"outcome":"save"}'] : []);
  close();
});

it("start: counts once", () => {
  openVisit({ ...session, visit: info });
  expect(first.value).toBe("a");
  first.value = undefined;
  openVisit({ ...session, visit: info });
  expect(first.value).toBeUndefined();
});

it("ending: warns before the visit ends, and staying takes it further", async () => {
  const calls = serve({ ...session, expiresAt: late(4), visit: info },
    { step: () => reply({ ...session, visit: info }) });
  const { root, click, has, close } = open();
  await has("Without a change this visit ends at");
  click("Stay");
  await vi.waitFor(() => expect(root.textContent).not.toContain("this visit ends"));
  expect(calls).toEqual(['step {"direction":"activity"}']);
  close();
});

it("unknown: a browser that kept no cookie is told so, once", async () => {
  fetch.mockResolvedValueOnce(over).mockResolvedValue(reply({}));
  const { root, has, close } = open();
  await has("ask for a fresh link");
  expect(root.textContent).toContain("in a tab of its own");
  const times = fetch.mock.calls.length;
  document.dispatchEvent(new Event("visibilitychange"));
  await nextTick();
  expect(fetch).toHaveBeenCalledTimes(times);
  close();
});

it("two tabs: what the other one did to the step is shown, not taken for the end", async () => {
  let now = { ...session, visit: info } as Session;
  serve(now, { session: () => reply(now), step: () => ({ ok: false, status: 403, json: () => ({ errorCode: "USER_LACKS_PERMISSIONS" }) }) });
  const { click, has, close } = open();
  await has("Continue");
  now = { ...now, step: "Tagger", visit: { ...info, steps: ["back"] } };
  click("Continue");
  await has("Back");
  expect(replace).not.toHaveBeenCalled();
  close();
});

it("two tabs: the end in one leads the other back", async () => {
  let live = true;
  serve({ ...session, visit: info }, { session: () => live ? reply({ ...session, visit: info }) : over, exit: () => reply({ redirect: back }) });
  const { has, close } = open();
  await has("Lease Ltd");
  live = false;
  const other = new BroadcastChannel("/console/visit/7/api/");
  other.postMessage(null);
  await vi.waitFor(() => expect(replace.mock.calls).toEqual([[back]]));
  other.close();
  close();
});

it("no answer: is no end, and can be tried again", async () => {
  fetch.mockRejectedValue(new TypeError());
  const { click, has, close } = open();
  await has("The server could not be reached.");
  serve({ ...session, visit: info });
  click("Retry");
  await has("Lease Ltd");
  expect(replace).not.toHaveBeenCalled();
  close();
});

it("no way on: what the visit no longer allows ends it as an error", async () => {
  const calls = serve({ ...session, visit: info }, { finish: () => reply({ redirect: back }),
    step: () => ({ ok: false, status: 403, json: () => ({ errorCode: "USER_LACKS_PERMISSIONS" }) }) });
  const { click, has, close } = open();
  await has("Continue");
  click("Continue");
  await vi.waitFor(() => expect(replace.mock.calls).toEqual([[back]]));
  expect(calls.at(-1)).toBe('finish {"outcome":"error"}');
  close();
});

const editable = { ...page, rights: ["save"] };
it("unsaved: what another tab's end costs is said before the way back", async () => {
  let live = true;
  serve({ ...session, visit: info }, { session: () => live ? reply({ ...session, visit: info }) : over,
    exit: () => reply({ redirect: back }), "envelopes/a": () => reply(editable) });
  const { root, has, close } = open();
  await has("Lease Ltd");
  await vi.waitFor(() => { enqueue("a", [{ op: "setSubject", value: "New" }]); expect(dirty()).toBe(true); });
  live = false;
  const other = new BroadcastChannel("/console/visit/7/api/");
  other.postMessage(null);
  await has("Your last changes couldn't be saved.");
  expect(root.querySelector("[role=status] a")!.getAttribute("href")).toBe(back);
  expect(replace).not.toHaveBeenCalled();
  other.close();
  close();
});

it("leaving: nothing can be typed until it is decided", async () => {
  let answer = (_: unknown) => {};
  serve({ ...session, visit: info }, { finish: () => new Promise(done => { answer = done; }) });
  const { root, click, has, close } = open();
  await has("Lease");
  expect(root.querySelector("[inert]")).toBeNull();
  click("Save and leave");
  await vi.waitFor(() => expect(root.querySelector("[inert]")).not.toBeNull());
  await vi.waitFor(() => expect(asked().at(-1)).toContain("finish"));
  answer({ ok: false, status: 503, json: () => ({}) });
  await has("That didn't work");
  expect(root.querySelector("[inert]")).toBeNull();
  close();
});

it("no answer: at the end nothing private stays, and the way back can still be found", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
  serve({ ...session, expiresAt: late(30), visit: info });
  const { root, click, close } = open();
  await vi.waitFor(() => expect(root.textContent).toContain("Lease Ltd"));
  fetch.mockRejectedValue(new TypeError());
  await vi.advanceTimersByTimeAsync(29 * 60_000);
  expect(root.textContent).toContain("Lease Ltd");
  await vi.advanceTimersByTimeAsync(60_000);
  expect(root.textContent).not.toContain("Lease Ltd");
  expect(root.textContent).toContain("The server could not be reached.");

  // The visit is known to be over, but not where to go.
  serve(session, { session: () => over, exit: () => { throw new TypeError(); } });
  click("Retry");
  await vi.waitFor(() => expect(asked().at(-1)).toContain("exit"));
  await vi.waitFor(() => expect(root.textContent).toContain("The server could not be reached."));
  serve(session, { session: () => over, exit: () => reply({ redirect: back }) });
  click("Retry");
  await vi.waitFor(() => expect(replace.mock.calls).toEqual([[back]]));
  close();
});

it("no answer: a request that hangs keeps nothing private past the end", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
  serve({ ...session, expiresAt: late(30), visit: info });
  const { root, close } = open();
  await vi.waitFor(() => expect(root.textContent).toContain("Lease Ltd"));
  fetch.mockReturnValue(new Promise(() => {}));
  await vi.advanceTimersByTimeAsync(30 * 60_000);
  expect(root.textContent).not.toContain("Lease Ltd");
  close();
});

it("leaving: a save that hangs doesn't block the page that was opened again", async () => {
  let asked = 0;
  serve({ ...session, visit: info }, { finish: () => { asked++; return new Promise(() => {}); } });
  const { root, click, has, close } = open();
  await has("Lease");
  click("Save and leave");
  await vi.waitFor(() => expect(asked).toBe(1));
  document.dispatchEvent(new Event("visibilitychange"));
  await vi.waitFor(() => expect(root.querySelector("[inert]")).toBeNull());
  await has("Lease Ltd");
  click("Save and leave");
  await vi.waitFor(() => expect(asked).toBe(2));
  close();
});

it("leaving: a draft's save that hangs doesn't block it either", async () => {
  let saves = 0;
  const hangs = (sent?: RequestInit) => new Promise((_, no) => {
    saves++;
    sent!.signal!.addEventListener("abort", () => no(new Error("aborted")));
  });
  const missing = { ok: false, status: 404, json: () => ({}) };
  serve({ ...session, visit: info }, { finish: () => reply({ redirect: back }), receipts: () => missing,
    "envelopes/a": sent => sent?.method !== "PATCH" ? reply(editable)
      : saves ? reply({ ref: { revision: "r2" }, snapshot: { ...editable, revision: "r2", subject: "New" } }) : hangs(sent) });
  const { click, has, close } = open();
  await has("Lease");
  await vi.waitFor(() => { enqueue("a", [{ op: "setSubject", value: "New" }]); expect(dirty()).toBe(true); });
  click("Save and leave");
  await vi.waitFor(() => expect(saves).toBe(1));
  document.dispatchEvent(new Event("visibilitychange"));
  await vi.waitFor(() => expect(dirty()).toBe(false));
  await has("Lease Ltd");
  click("Save and leave");
  await vi.waitFor(() => expect(replace.mock.calls).toEqual([[back]]));
  close();
});

it("two tabs: a step that changed while this one was hidden costs what was typed, and says so", async () => {
  let now = { ...session, visit: info } as Session;
  serve(now, { session: () => reply(now), "envelopes/a": () => reply(editable) });
  const { has, close } = open();
  await has("Continue");
  await vi.waitFor(() => { enqueue("a", [{ op: "setSubject", value: "x".repeat(200) }]); expect(dirty()).toBe(true); });
  now = { ...now, step: "Tagger", visit: { ...info, steps: ["back"] } };
  document.dispatchEvent(new Event("visibilitychange"));
  await has("Your last changes couldn't be saved.");
  expect(dirty()).toBe(false);
  close();
});

it("two tabs: what another tab's step costs is said", async () => {
  let now = { ...session, visit: info } as Session;
  const denied = { ok: false, status: 403, json: () => ({ errorCode: "USER_LACKS_PERMISSIONS" }) };
  serve(now, { session: () => reply(now), "envelopes/a": sent => sent?.method === "PATCH" ? denied : reply(editable) });
  const { click, has, close } = open();
  await has("Continue");
  await vi.waitFor(() => { enqueue("a", [{ op: "setSubject", value: "x".repeat(200) }]); expect(dirty()).toBe(true); });
  now = { ...now, step: "Tagger", visit: { ...info, steps: ["back"] } };
  click("Save");
  await has("Your last changes couldn't be saved.");
  await has("Back");
  close();
});
