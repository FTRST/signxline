import { createApp, nextTick } from "vue";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { act } from "./actions";
import { accept, finish, LostSession, snapshot, step, type Session } from "./api";
import App from "./App.vue";
import type { Work } from "./queue";
import { base, leave } from "./visit";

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
  expect(await leave()).toBe(true);
  expect(replace.mock.calls).toEqual([[back]]);
  expect(fetch).toHaveBeenCalledTimes(1);

  // The answer is lost, and the visit is gone when the page asks again.
  fetch.mockRejectedValueOnce(new TypeError()).mockResolvedValueOnce(over);
  await expect(act({ id: "a" } as Work, request)).rejects.toBeInstanceOf(LostSession);
  fetch.mockResolvedValueOnce(reply({ redirect: back }));
  expect(await leave()).toBe(true);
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
