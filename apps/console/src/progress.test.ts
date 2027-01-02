import { createApp } from "vue";
import { expect, it, vi } from "vitest";
import { accept, clearSession, type Session } from "./api";
import App from "./App.vue";
import Progress from "./Progress.vue";
import { enqueue, flush, keep, work } from "./queue";

it.each(["session", "download", "snapshot", "history"])("progress clears revoked access on %s", async via => {
  const status = via === "session" ? 403 : 400;
  vi.useFakeTimers();
  const snap = { version:"1",id:"a", subject:"Lease", owner:"Pat", status:"sent", message:"Hello", rights:["history","download"],
    turns:[1,1,2].map((order,i)=>({ order, name:"Person "+i, state:i===2?"waiting":"active" })),
    locks:[], people:[], documents:[], notice: { defaults: true, remind: false, delay: 0, repeat: 0, expire: false, days: 0, warn: 0 },
  defaults: { defaults: true, remind: false, delay: 0, repeat: 0, expire: false, days: 0, warn: 0 }, workflow: { phase: "draft", waits: [], visits: [], pauses: [], branches: [], due: [] },
    completion:"retrying", files:[{id:"1",name:"a/b.pdf",kind:"document",signed:false}] };
  const history = { version:"1", events:[{at:"2027-01-15T08:00:00Z",kind:"create",actor:"Pat"}] };
  const fetch = vi.fn();
  for (const value of [
    { account:"42", scope:"one", rights:["list"], expiresAt:new Date(Date.now()+60000).toISOString() },
    {total:1, rows:[{...snap,nextPeople:[],changedAt:history.events[0].at}]},
    ...Array.from({length:3},()=>[snap,{...history,version:"2"}]).flat(),snap,history,
  ]) fetch.mockResolvedValueOnce({ok:true,json:()=>value});
  const bytes = new Blob(["example"]);
  const clickLink=vi.spyOn(HTMLAnchorElement.prototype,"click").mockImplementation(()=>{});
  const createObjectURL=vi.fn(()=>"blob:test");
  const revokeObjectURL=vi.fn();
  vi.stubGlobal("URL",{createObjectURL,revokeObjectURL});
  fetch.mockResolvedValueOnce({ok:false,status:500}).mockResolvedValueOnce({ok:true,blob:()=>bytes});
  for (const value of [{...snap, completion:"completed", files:[{id:"certificate",name:"certificate.pdf",kind:"certificate",signed:true}]},history,
  ]) fetch.mockResolvedValueOnce({ok:true,json:()=>value});
  const denial = {ok:false,status,json:()=>({errorCode:status===400?"ENVELOPE_DOES_NOT_EXIST":"USER_LACKS_PERMISSIONS"})};
  if (via === "history") fetch.mockResolvedValueOnce({ok:false,status:500});
  fetch.mockResolvedValue(denial);
  vi.stubGlobal("fetch",fetch);
  const root=document.createElement("div");
  const app=createApp(App);
  try {
    app.mount(root);
    const click = async (text:string) => {
      Array.from(root.querySelectorAll("button")).find(b=>b.textContent?.includes(text))!.click();
      await vi.advanceTimersByTimeAsync(0);
    };
    await vi.advanceTimersByTimeAsync(0);
    await click("Lease");
    expect(root.querySelector('[role="alert"]')?.textContent).toContain("Retry");
    await click("Retry");
    expect(root.textContent).toContain("Waiting");
    await click("a/b.pdf");
    expect(root.querySelector('[role="alert"]')?.textContent).toContain("Retry");
    await click("Retry");
    expect(createObjectURL).toHaveBeenCalledWith(bytes);
    expect((clickLink.mock.instances[0] as HTMLAnchorElement).download).toBe("a_b.pdf");
    await vi.advanceTimersByTimeAsync(1);
    expect(revokeObjectURL).toHaveBeenCalledWith("blob:test");
    expect(root.textContent).toContain("Working copy");
    expect(root.textContent).toContain("Retrying");
    expect(root.textContent).toContain("create");
    expect(root.textContent?.match(/Order /g)).toHaveLength(2);
    await click("Refresh");
    expect(root.textContent).not.toContain("Working copy");
    if (via === "history" || via === "snapshot") await click("Refresh");
    else {
      await click("certificate.pdf");
      expect(fetch.mock.calls.at(-1)![0]).toBe("/console/api/envelopes/a/files/certificate");
    }
    expect(root.textContent).not.toContain("Lease");
    if (status === 400) {
      expect(root.textContent).toContain("no longer available");
      expect(root.textContent).not.toMatch(/Hello|Person|Pat|create|Retry/);
      fetch.mockResolvedValueOnce({ok:true,json:()=>({total:0,rows:[]})});
      await click("Back to envelopes");
      expect(root.textContent).not.toContain("no longer available");
    }
  } finally {
    app.unmount(); vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});

it("progress shows a prepared file by itself, never over unsaved changes", async () => {
  vi.useFakeTimers();
  const none = { defaults: true, remind: false, delay: 0, repeat: 0, expire: false, days: 0, warn: 0 };
  let state = "waiting";
  const fetch = vi.fn(async (url: string) => ({ ok: true, status: 200, json: async () => url.endsWith("/history")
    ? { version: "1", events: [] } : url.includes("/pages") ? { pages: [] }
    : { id: "a", version: "1", revision: "1", subject: "Lease", message: "", owner: "Pat", status: "created", rights: ["save", "files", "people", "messages", "notices", "place", "send", "history"], turns: [],
      locks: [], people: [], dependencies: [], held: [], missing: [], fields: [], fieldTypes: [], files: [], completion: "none", notice: none, defaults: none,
      workflow: { phase: "draft", waits: [], visits: [], pauses: [], branches: [], due: [] },
      documents: [{ id: "1", name: "Lease.pdf", revision: state, state, pages: state === "ready" ? 1 : 0 }] } }));
  vi.stubGlobal("fetch", fetch);
  accept({ account: "42", scope: "one", csrf: "t", rights: ["list"] } as unknown as Session);
  keep("one", 600000);
  const reads = () => fetch.mock.calls.filter(([url]) => url.endsWith("/envelopes/a")).length;
  const app = createApp(Progress, { id: "a" });
  const root = document.createElement("div");
  try {
    app.mount(root);
    await vi.advanceTimersByTimeAsync(0);
    expect(root.textContent).toContain("Lease.pdf · Waiting");
    await vi.advanceTimersByTimeAsync(2000);
    expect(reads()).toBe(2);
    enqueue("a", [{ op: "setSubject", value: "Typed" }]);
    state = "ready";
    await vi.advanceTimersByTimeAsync(6000);
    expect(reads()).toBe(2);
    expect(work("a")!.pending).toHaveLength(1);
    enqueue("a", [{ op: "setSubject", value: "Lease" }]);
    await vi.advanceTimersByTimeAsync(2000);
    expect(root.textContent).toContain("Lease.pdf · Ready");
    await vi.advanceTimersByTimeAsync(20000);
    expect(reads()).toBe(3);
  } finally {
    app.unmount();
    keep();
    clearSession();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});

it("progress keeps looking for a prepared file after a failed look", async () => {
  vi.useFakeTimers();
  const none = { defaults: true, remind: false, delay: 0, repeat: 0, expire: false, days: 0, warn: 0 };
  let state = "waiting";
  let down = false;
  const fetch = vi.fn(async (url: string) => ({ ok: !(down && url.endsWith("/history")), status: down ? 500 : 200, json: async () => url.endsWith("/history")
    ? { version: "1", events: [] } : url.includes("/pages") ? { pages: [] }
    : { id: "a", version: "1", revision: "1", subject: "Lease", message: "", owner: "Pat", status: "created", rights: ["save", "files", "people", "messages", "notices", "place", "send", "history"], turns: [],
      locks: [], people: [], dependencies: [], held: [], missing: [], fields: [], fieldTypes: [], files: [], completion: "none", notice: none, defaults: none,
      workflow: { phase: "draft", waits: [], visits: [], pauses: [], branches: [], due: [] },
      documents: [{ id: "1", name: "Lease.pdf", revision: state, state, pages: state === "ready" ? 1 : 0 }] } }));
  vi.stubGlobal("fetch", fetch);
  accept({ account: "42", scope: "one", csrf: "t", rights: ["list"] } as unknown as Session);
  keep("one", 600000);
  const app = createApp(Progress, { id: "a" });
  const root = document.createElement("div");
  try {
    document.body.append(root);
    app.mount(root);
    await vi.advanceTimersByTimeAsync(0);
    expect(root.textContent).toContain("Lease.pdf · Waiting");
    down = true;
    await vi.advanceTimersByTimeAsync(2000);
    const alert = root.querySelector('[role="alert"]')!;
    expect(alert.textContent).toContain("Retry");
    expect(root.textContent).toContain("Lease.pdf · Waiting");
    // Still the same one, so a screen reader says it once.
    await vi.advanceTimersByTimeAsync(4000);
    expect(root.querySelector('[role="alert"]')).toBe(alert);
    alert.querySelector("button")!.focus();
    down = false;
    state = "ready";
    await vi.advanceTimersByTimeAsync(2000);
    expect(root.textContent).toContain("Lease.pdf · Ready");
    expect(root.querySelector('[role="alert"]')).toBeNull();
    expect(document.activeElement).toBe(root.querySelector("h2"));
  } finally {
    app.unmount();
    root.remove();
    keep();
    clearSession();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});

it("progress tells a scheduled, paused and invited envelope apart", async () => {
  const none = { defaults: true, remind: false, delay: 0, repeat: 0, expire: false, days: 0, warn: 0 };
  let workflow = { phase: "armed", waits: ["schedule", "pause", "trial"], visits: [], pauses: [], branches: [], due: [] };
  vi.stubGlobal("fetch", vi.fn(async (url: string) => Response.json(url.endsWith("/history") ? { version: "1", events: [] }
    : { id: "a", version: "1", revision: "1", subject: "Lease", message: "", owner: "Pat", status: "sent", rights: [], turns: [], locks: [], people: [],
      dependencies: [], held: [], missing: [], fields: [], fieldTypes: [], files: [], documents: [], completion: "none", notice: none, defaults: none, workflow })));
  accept({ account: "42", scope: "one", csrf: "t", rights: ["list"] } as unknown as Session);
  const root = document.createElement("div");
  const app = createApp(Progress, { id: "a" });
  app.mount(root);
  const shows = (text: string) => vi.waitFor(() => expect(root.textContent).toContain(text));
  try {
    await shows("Delivery is scheduled.");
    expect(root.textContent).toContain("Paused.");
    expect(root.textContent).toContain("still being checked");
    workflow = { ...workflow, phase: "routing", waits: [] };
    [...root.querySelectorAll("button")].find(b => b.textContent === "Refresh")!.click();
    await shows("have been invited");
    expect(root.textContent).not.toContain("scheduled");
  } finally { app.unmount(); clearSession(); vi.unstubAllGlobals(); }
});

it.each(["save", "review", "pages"])("handles a response during preparation from %s", async via => {
  vi.useFakeTimers();
  const notice = { defaults: true, remind: false, delay: 0, repeat: 0, expire: false, days: 0, warn: 0 };
  const initial = { completion: "none", id: "a", subject: "Lease", owner: "Pat", message: "", version: "1", revision: "1", status: "created",
    rights: ["save", "files", "people", "messages", "notices", "place", "send", "history"], turns: [], files: [], people: [], fields: [], missing: [], locks: [], held: [], dependencies: [], fieldTypes: [],
    workflow: { phase: "draft", pauses: [], visits: [], branches: [], waits: [], due: [] }, notice, defaults: notice,
    documents: [{ id: "1", name: "Lease.pdf", state: via === "save" ? "waiting" : "ready", revision: "1", pages: 1 }] };
  let current = initial;
  let finish!: (value: Response) => void;
  const delayed = new Promise<Response>(resolve => { finish = resolve; });
  let reads = 0;
  vi.stubGlobal("fetch", vi.fn(async (url: string, options: RequestInit) => {
    if (url.includes("/history")) return Response.json({ version: current.version, events: [{ kind: "create", actor: "Ann", at: "2027-01-01T00:00:00Z" }] });
    if (url.includes("/review") || (url.includes("/pages") && via === "pages")) return delayed;
    if (url.includes("/pages")) return Response.json({ pages: [] });
    if (options.method === "PATCH") {
      current = { ...initial, revision: "2", version: "2", subject: "New" };
      return Response.json({ ref: { id: "a", revision: "2" }, snapshot: current });
    }
    return ++reads === 2 ? delayed : Response.json(current);
  }));
  accept({ account: "42", scope: "one", csrf: "t", rights: ["list"] } as unknown as Session);
  keep("one", 600000);
  const root = document.body.appendChild(document.createElement("div"));
  const app = createApp(Progress, { id: "a" });
  try {
    app.mount(root);
    await vi.advanceTimersByTimeAsync(0);
    expect(root.textContent).toContain("Ann");
    if (via === "save") {
      await vi.advanceTimersByTimeAsync(2000);
      expect(reads).toBe(2);
      enqueue("a", [{ op: "setSubject", value: "New" }]);
      await flush("a");
      finish(Response.json(initial));
      await vi.advanceTimersByTimeAsync(0);
      expect(reads).toBe(3);
      expect(work("a")!.base?.subject).toBe("New");
    } else {
      if (via === "review") [...root.querySelectorAll("button")].find(b => b.textContent === "Review before sending")!.click();
      await vi.advanceTimersByTimeAsync(0);
      finish(Response.json({ errorCode: "ENVELOPE_DOES_NOT_EXIST" }, { status: 400 }));
      await vi.advanceTimersByTimeAsync(0);
      expect(root.textContent).toContain("no longer available");
      expect(root.textContent).not.toMatch(/Lease|Ann|Pat/);
      expect(work("a")).toBeUndefined();
    }
  } finally {
    app.unmount(); root.remove(); keep(); clearSession(); vi.unstubAllGlobals(); vi.useRealTimers();
  }
});
