import { createApp, nextTick } from "vue";
import { afterEach, expect, it, vi } from "vitest";
import App from "./App.vue";
import Members from "./Members.vue";
import { accept, clearSession, type Session } from "./api";
import { dirty, keep } from "./queue";

const person = { id: "a", name: "Jo", email: "jo@example.test", status: "ActivationSent", profile: 1, groups: [], revision: "r" };
const directory = {
  profiles: [{ id: 1, name: "Reader" }, { id: 2, name: "Admin", admin: true }],
  groups: [{ id: 3, kind: "custom", name: "North", profile: null, revision: "g" },
    { id: 4, kind: "everyone", name: "Everyone" }, { id: 5, kind: "administrators", name: "Administrators" }],
};
const fetch = vi.fn();
const refresh = vi.fn();
const root = document.createElement("div");
let app: ReturnType<typeof createApp>;
function click(name: string) {
  Array.from(root.querySelectorAll<HTMLElement>("button,a")).find(el => el.textContent?.trim() === name)!.click();
  return nextTick();
}
async function mount(mail = false) {
  fetch.mockImplementation(async (path: string) => Response.json(path.endsWith("groups") ? directory :
    path.includes("grants") ? { total: 1, grants: [{ id: "x", revision: "v", agent: person,
      principal: { ...person, name: "Lee" }, permission: "edit" }] } : { members: [person], total: 1 }));
  vi.stubGlobal("fetch", fetch);
  accept({ account: "42", scope: "one", rights: ["members"], csrf: "token" } as Session);
  document.body.appendChild(root);
  app = createApp(Members, { mail, onRefresh: refresh });
  app.mount(root);
  await vi.waitFor(() => expect(root.textContent).toContain("Edit Jo"));
}
afterEach(() => {
  app.unmount();
  root.remove();
  clearSession();
  keep();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

it("keeps edits on conflict and asks before dropping them", async () => {
  await mount();
  await click("Edit Jo");
  root.querySelector<HTMLInputElement>("input[type=checkbox]")!.click();
  await nextTick();
  expect(dirty()).toBe(true);
  fetch.mockResolvedValueOnce(Response.json({}, { status: 412 }));
  await click("Save member");
  await vi.waitFor(() => expect(document.activeElement?.id).toBe("member-error"));
  const [path, init] = fetch.mock.calls[2];
  expect(path).toBe("/console/api/members/a");
  expect(init.referrerPolicy).toBe("same-origin");
  expect(init.headers.get("If-Match")).toBe('"r"');
  expect(init.headers.get("X-Console-CSRF")).toBe("token");
  expect(JSON.parse(init.body)).toEqual({ profile: 1, groups: [3] });
  vi.stubGlobal("confirm", () => false);
  await click("Load again");
  expect(root.querySelector<HTMLInputElement>("input")?.checked).toBe(true);
});

it("distinguishes suspension from losing the right", async () => {
  await mount();
  await click("Edit Jo");
  fetch.mockResolvedValueOnce(Response.json({ reason: "suspended" }, { status: 403 }));
  await click("Send again");
  await vi.waitFor(() => expect(root.textContent).toContain("suspended"));
  expect(refresh).not.toHaveBeenCalled();
  fetch.mockResolvedValueOnce(new Response(null, { status: 403 }));
  await click("Send again");
  await vi.waitFor(() => expect(refresh).toHaveBeenCalledOnce());
});

it("limits built-in group edits and omits administrator profiles", async () => {
  await mount();
  await click("Groups");
  await vi.waitFor(() => expect(root.textContent).toContain("Edit Everyone"));
  expect(root.textContent).not.toContain("Edit Administrators");
  await click("Edit Everyone");
  expect(root.querySelector("input")).toBeNull();
  expect(root.textContent).not.toMatch(/Delete group|Admin/);
  expect(root.textContent).toContain("Reader");
});

it("confirms ending access and accepts an empty success response", async () => {
  await mount();
  await click("Shared access");
  await vi.waitFor(() => expect(root.textContent).toContain("edit envelopes for Lee"));
  vi.stubGlobal("confirm", vi.fn().mockReturnValueOnce(false).mockReturnValueOnce(true));
  await click("End");
  expect(fetch).toHaveBeenCalledTimes(3);
  fetch.mockResolvedValueOnce(new Response(null, { status: 204 }));
  await click("End");
  await vi.waitFor(() => expect(root.textContent).toContain("Shared access ended."));
  expect(fetch.mock.calls[3][0]).toBe("/console/api/grants/x");
  expect(fetch.mock.calls[3][1].headers.get("If-Match")).toBe('"v"');
});

it.each([true, false])("reports how an invitation is delivered with mail=%s", async mail => {
  await mount(mail);
  await click("Edit Jo");
  fetch.mockResolvedValueOnce(new Response(null, { status: 204 }));
  await click("Send again");
  await vi.waitFor(() => expect(root.textContent).toContain(mail ? "mail queued" : "signxline user activate"));
  expect(fetch.mock.calls[2][0]).toBe("/console/api/members/a/resend");
});

it("returns to envelopes with fresh rights when access is withdrawn", async () => {
  let sessions = 0;
  fetch.mockImplementation(async (path: string) => {
    if (path.endsWith("/session")) return Response.json({
      account: "42", scope: "tab", name: "Jo", csrf: "secret", accounts: [],
      rights: ++sessions === 1 ? ["list", "members"] : ["list"],
      expiresAt: new Date(Date.now() + 3600000).toISOString(),
    });
    if (path.endsWith("/groups")) return new Response(null, { status: 403 });
    return Response.json({ total: 0, rows: [] });
  });
  vi.stubGlobal("fetch", fetch);
  document.body.appendChild(root);
  app = createApp(App);
  app.mount(root);
  await vi.waitFor(() => expect(root.textContent).toContain("Manage people"));
  await click("Manage people");
  await vi.waitFor(() => expect(sessions).toBe(2));
  expect(root.textContent).not.toContain("Manage people");
  expect(fetch.mock.calls.at(-1)?.[0]).toContain("/envelopes?");
});

it("keeps a half-filled invitation while the tab is hidden, and drops it on another account", async () => {
  fetch.mockImplementation(async (path: string) => {
    if (path.endsWith("/session")) return Response.json({
      account: "42", scope: "tab", name: "Jo", csrf: "secret", accounts: [], rights: ["list", "members"],
      expiresAt: new Date(Date.now() + 3600000).toISOString(),
    });
    return Response.json(path.endsWith("/groups") ? directory : { total: 0, rows: [], members: [] });
  });
  vi.stubGlobal("fetch", fetch);
  document.body.appendChild(root);
  app = createApp(App);
  app.mount(root);
  await vi.waitFor(() => expect(root.textContent).toContain("Manage people"));
  await click("Manage people");
  await vi.waitFor(() => expect(root.textContent).toContain("Invite"));
  await click("Invite");
  const name = () => root.querySelector<HTMLInputElement>("form input:not([type])");
  name()!.value = "Sam";
  name()!.dispatchEvent(new Event("input"));
  const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
  document.dispatchEvent(new Event("visibilitychange"));
  await vi.waitFor(() => expect(name()).toBeNull());
  expect(dirty()).toBe(true);
  hidden.mockRestore();
  document.dispatchEvent(new Event("visibilitychange"));
  await vi.waitFor(() => expect(name()?.value).toBe("Sam"));
  keep("other");
  expect(dirty()).toBe(false);
});
