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

/** The whole console, with one more account to switch to. */
async function mountConsole() {
  const state = { account: "42", rights: ["list", "switch", "members", "brands"], hang: false };
  fetch.mockImplementation(async (path: string, init: RequestInit) => {
    if (path.endsWith("/account")) state.account = JSON.parse(init.body as string).accountId;
    if (path.endsWith("/account") || path.endsWith("/session")) return Response.json({
      account: state.account, scope: "scope" + state.account, name: "Jo", csrf: "secret", rights: state.rights,
      accounts: ["42", "43"].map(id => ({ id, name: id })), expiresAt: new Date(Date.now() + 3600000).toISOString(),
    });
    if (state.hang && init.method === "POST") return new Promise((_, no) =>
      init.signal!.addEventListener("abort", () => no(new DOMException("", "AbortError"))));
    return Response.json(path.endsWith("/brands") ? [] : path.endsWith("/groups") ? directory :
      { total: 0, rows: [], members: [] });
  });
  vi.stubGlobal("fetch", fetch);
  vi.stubGlobal("confirm", () => true);
  document.body.appendChild(root);
  app = createApp(App);
  app.mount(root);
  await vi.waitFor(() => expect(root.textContent).toContain("Manage people"));
  return state;
}
async function openForm(link: string, button: string) {
  await click(link);
  await vi.waitFor(() => expect(root.querySelector("fieldset:not([disabled])")?.textContent).toContain(button));
  await click(button);
  await vi.waitFor(() => expect(name()).toBeTruthy());
}
const name = () => root.querySelector<HTMLInputElement>("form input:not([type])");
async function type(text: string) {
  name()!.value = text;
  name()!.dispatchEvent(new Event("input"));
  await nextTick();
}
async function hide(meanwhile = () => {}) {
  const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
  document.dispatchEvent(new Event("visibilitychange"));
  await vi.waitFor(() => expect(name()).toBeNull());
  meanwhile();
  hidden.mockRestore();
  document.dispatchEvent(new Event("visibilitychange"));
}

it("keeps a half-filled invitation while the tab is hidden, but not in another account", async () => {
  await mountConsole();
  await openForm("Manage people", "Invite");
  await type("Sam");
  await hide(() => expect(dirty()).toBe(true));
  await vi.waitFor(() => expect(name()?.value).toBe("Sam"));
  const select = root.querySelector("select")!;
  select.value = "43";
  select.dispatchEvent(new Event("change"));
  await vi.waitFor(() => expect(root.querySelector("#manage-people")).toBeTruthy());
  expect(dirty()).toBe(false);
  await openForm("Manage people", "Invite");
  expect(name()!.value).toBe("");
});

it("drops the form of a page that is no longer allowed", async () => {
  const state = await mountConsole();
  await openForm("Manage brands", "New brand");
  await type("Ocean");
  await hide(() => { state.rights = ["list", "members"]; });
  await vi.waitFor(() => expect(root.querySelector("#manage-people")).toBeTruthy());
  expect(dirty()).toBe(false);
  await openForm("Manage people", "Invite");
  expect(name()!.value).toBe("");
});

it.each([["Manage people", "Invite", "Send invitation"], ["Manage brands", "New brand", "Save brand"]])(
  "says that a change on %s without an answer may have been made", async (link, button, send) => {
    const state = await mountConsole();
    await openForm(link, button);
    await type("Sam");
    if (button === "Invite") {
      const profile = root.querySelector<HTMLSelectElement>("form select")!;
      profile.selectedIndex = 1;
      profile.dispatchEvent(new Event("change"));
      const email = root.querySelector<HTMLInputElement>("input[type=email]")!;
      email.value = "sam@example.test";
      email.dispatchEvent(new Event("input"));
      await nextTick();
    }
    state.hang = true;
    await click(send);
    expect(fetch.mock.calls.at(-1)![1].method).toBe("POST");
    await hide();
    await vi.waitFor(() => expect(root.textContent).toContain("may already have been made"));
    expect(name()!.value).toBe("Sam");
  });

it.each([[true, "activate"], [false, "Membership opened."]])("says what opening again did, invited=%s", async (invited, text) => {
  await mount();
  fetch.mockImplementation(async (path: string) => Response.json(path.endsWith("groups") ? directory :
    { members: [{ ...person, status: "Closed", invited }], total: 1 }));
  await click("Search");
  await vi.waitFor(() => expect(root.querySelector("li")?.textContent).toContain("Closed"));
  await click("Edit Jo");
  await click("Open again");
  await vi.waitFor(() => expect(root.textContent).toContain(text));
});

it("gives a group its brands, and says nothing of them without any", async () => {
  await mount();
  const withBrands = { ...directory, brands: [{ id: "n", name: "North brand" }, { id: "o", name: "Open brand" }],
    groups: [{ ...directory.groups[0], brands: ["n"] }] };
  fetch.mockResolvedValueOnce(Response.json(withBrands));
  await click("Groups");
  await vi.waitFor(() => expect(root.textContent).toContain("Edit North"));
  await click("Edit North");
  const boxes = Array.from(root.querySelectorAll<HTMLInputElement>("input[type=checkbox]"));
  expect(boxes.map(b => b.checked)).toEqual([true, false]);
  boxes[1].click();
  await nextTick();
  fetch.mockResolvedValueOnce(new Response(null, { status: 204 }));
  await click("Save group");
  await vi.waitFor(() => expect(root.textContent).toContain("Group saved."));
  const saved = fetch.mock.calls.find(([, init]) => init.method === "PATCH")!;
  expect(JSON.parse(saved[1].body)).toEqual({ name: "North", profile: null, brands: ["n", "o"] });
  await click("Edit North");
  expect(root.textContent).not.toContain("Brands");
});
