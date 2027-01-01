import { createApp, nextTick } from "vue";
import { afterEach, expect, it, vi } from "vitest";
import Operator from "./Operator.vue";
import { accept, clearSession, type HostedAccount, type Session } from "./api";
import { dirty, resetSettings } from "./queue";

const account: HostedAccount = {
  id: "a1", name: "Acme", created: "2026-12-01T00:00:00Z", suspension: null,
  limits: [{ field: "users", own: 3, default: null }, { field: "storage_mib", own: null, default: 500 }],
  usage: { envelopesThisMonth: 2, recipientsToday: 1, envelopes: 9, recipients: 20, users: 3, storedBytes: 1572864 },
};
const row = { id: "a1", name: "Acme", envelopes: 2, users: 3, suspended: null };
const list = (...accounts: object[]) => Response.json({ accounts, total: accounts.length });
let app: ReturnType<typeof createApp> | undefined;
const lost = vi.fn();

async function page(...answers: Response[]) {
  const fetch = vi.fn();
  for (const answer of answers) fetch.mockResolvedValueOnce(answer);
  vi.stubGlobal("fetch", fetch);
  // An operator without an account.
  accept({ scope: "one", rights: ["operator"], csrf: "token" } as Session);
  const root = document.body.appendChild(document.createElement("div"));
  app = createApp(Operator, { onLost: lost });
  app.mount(root);
  await settled(root);
  return { root, fetch };
}
async function settled(root: HTMLElement) {
  // The page first has to say that it works.
  await nextTick();
  await vi.waitFor(() => expect(root.textContent).not.toContain("Working"));
  await nextTick();
}
async function press(root: HTMLElement, name: string) {
  const all = [...root.querySelectorAll<HTMLElement>("button, a")];
  all.find(b => b.textContent?.trim() === name)!.click();
  await settled(root);
}
async function submit(root: HTMLElement) {
  root.querySelector("form")!.dispatchEvent(new Event("submit", { cancelable: true }));
  await settled(root);
}
function type(field: HTMLInputElement | HTMLSelectElement, value: string) {
  field.value = value;
  field.dispatchEvent(new Event(field instanceof HTMLSelectElement ? "change" : "input"));
}

afterEach(() => {
  app?.unmount();
  document.body.replaceChildren();
  resetSettings();
  clearSession();
  lost.mockReset();
  vi.unstubAllGlobals();
});

it("lists and finds accounts", async () => {
  const { root, fetch } = await page(list(row), list({ ...row, suspended: "all" }));
  expect(fetch.mock.calls[0][0]).toBe("/console/api/operator/accounts?offset=0");
  expect(new Headers(fetch.mock.calls[0][1].headers).has("X-Console-Account")).toBe(false);
  expect(root.textContent).toContain("2 envelopes this month, 3 users");
  type(root.querySelector("input[type=search]")!, "ac me");
  root.querySelector<HTMLInputElement>("input[type=checkbox]")!.click();
  await submit(root);
  expect(fetch.mock.calls[1][0]).toBe("/console/api/operator/accounts?offset=0&search=ac+me&suspended=true");
  expect(root.textContent).toContain("Everything is stopped");
});

it("sends only the limits that were changed", async () => {
  const now = { ...account, limits: [{ field: "users", own: "unlimited", default: null }, account.limits[1]] };
  const { root, fetch } = await page(list(row), Response.json(account), Response.json(now));
  await press(root, "Acme");
  expect(root.textContent).toContain("1.5 MiB");
  expect(root.textContent).toContain("500 (server’s default)");
  await press(root, "Change limits");
  expect(dirty()).toBe(false);
  type(root.querySelector("select")!, "unlimited");
  expect(dirty()).toBe(true);
  await submit(root);
  const [url, init] = fetch.mock.calls[2];
  expect([url, init.method, init.body]).toEqual(["/console/api/operator/accounts/a1/limits", "PUT", '{"users":"unlimited"}']);
  expect(root.textContent).toContain("Limits changed.");
  expect(dirty()).toBe(false);
});

it("keeps what was typed while the tab is hidden", async () => {
  const { root, fetch } = await page(list(row), Response.json(account), Response.json(account), list(row));
  await press(root, "Acme");
  await press(root, "Suspend account");
  type(root.querySelector<HTMLInputElement>("input[maxlength]")!, "Spam");
  app!.unmount();
  expect(dirty()).toBe(true);
  app = createApp(Operator, { onLost: lost });
  app.mount(root);
  await settled(root);
  expect(fetch.mock.calls[2][0]).toBe("/console/api/operator/accounts/a1");
  expect(root.querySelector<HTMLInputElement>("input[maxlength]")!.value).toBe("Spam");
  expect(root.querySelector("h2")!.textContent).toBe("Suspend account");
});

it("leaves a limit alone that is back at its old value", async () => {
  const { root, fetch } = await page(list(row), Response.json(account), Response.json(account));
  await press(root, "Acme");
  await press(root, "Change limits");
  const [users, storage] = root.querySelectorAll("select");
  type(storage, "limit");
  await nextTick();
  type(root.querySelectorAll<HTMLInputElement>("input")[1], "5");
  type(storage, "default");
  type(users, "default");
  await submit(root);
  expect(fetch.mock.calls[2][1].body).toBe('{"users":"default"}');
});

it("keeps the page and the search that the rows belong to when a request fails", async () => {
  const { root, fetch } = await page(Response.json({ accounts: [row], total: 120 }),
    new Response("", { status: 503 }), Response.json({ accounts: [row], total: 120 }));
  await press(root, "Next");
  expect(root.querySelector("[role=alert]")).not.toBeNull();
  await press(root, "Next");
  expect(fetch.mock.calls[2][0]).toBe("/console/api/operator/accounts?offset=50");
});

it("doesn't take an answer it can't read for a success", async () => {
  const { root } = await page(list(row), Response.json(account), new Response("{"));
  await press(root, "Acme");
  await press(root, "Change limits");
  type(root.querySelector("select")!, "unlimited");
  await submit(root);
  expect(root.querySelector("[role=alert]")!.textContent).toContain("Load again");
  expect(dirty()).toBe(true);
});

it("suspends an account and lifts that again", async () => {
  const suspension = { level: "sending", reason: "Spam", since: "2027-01-01T00:00:00Z" };
  const refused = Response.json({ errorCode: "INVALID_REQUEST_PARAMETER", reason: "reason" }, { status: 400 });
  const { root, fetch } = await page(list(row), Response.json(account), refused,
    Response.json({ ...account, suspension }), Response.json(account));
  await press(root, "Acme");
  await press(root, "Suspend account");
  root.querySelector<HTMLInputElement>("input[value=sending]")!.click();
  type(root.querySelector<HTMLInputElement>("input[maxlength]")!, "Spam");
  await submit(root);
  expect(root.querySelector("[role=alert]")!.textContent).toContain("Give a reason");
  expect(dirty()).toBe(true);
  await submit(root);
  expect(JSON.parse(fetch.mock.calls[3][1].body)).toEqual({ level: "sending", reason: "Spam" });
  expect(root.textContent).toContain("Sending is stopped");
  const ask = vi.fn().mockReturnValueOnce(false).mockReturnValue(true);
  vi.stubGlobal("confirm", ask);
  await press(root, "Lift suspension");
  expect(fetch).toHaveBeenCalledTimes(4);
  await press(root, "Lift suspension");
  expect(fetch.mock.calls[4][1].method).toBe("DELETE");
  expect(root.textContent).toContain("Suspension lifted.");
});

it("explains a missing second factor, and leaves when the right is gone", async () => {
  const code = "USER_LACKS_PERMISSIONS";
  const { root } = await page(Response.json({ errorCode: code, reason: "second_factor" }, { status: 403 }),
    Response.json({ errorCode: code }, { status: 403 }));
  expect(root.querySelector("[role=alert]")!.textContent).toContain("needs a second factor");
  expect(lost).not.toHaveBeenCalled();
  await press(root, "Load again");
  expect(lost).toHaveBeenCalledOnce();
});
