import New from "./New.vue";
import { choose, creation, retention } from "./queue";
import { createApp } from "vue";
import { expect, it, vi } from "vitest";
import App from "./App.vue";

it("firstFile creates only after staging and shows Saved after commit", async () => {
  vi.useFakeTimers();
  const ok = (data: unknown) => ({ok:true,json:()=>data});
  const fetch=vi.fn().mockResolvedValueOnce(ok({csrf:"token",account:"42",scope:"one",rights:["list","create"],expiresAt:new Date(Date.now()+60000).toISOString()}))
    .mockResolvedValueOnce(ok({rows:[],total:0}))
    .mockRejectedValueOnce(new Error("lost"))
    .mockResolvedValueOnce(ok({handle:"opaque",name:"lease.pdf"}));
  let resolve!: (response: unknown) => void;
  const commit = new Promise(done => { resolve = done; });
  fetch.mockReturnValueOnce(commit).mockResolvedValueOnce({ok:false,status:404})
    .mockResolvedValueOnce(ok({ref:{id:"draft-id"}}));
  vi.stubGlobal("fetch",fetch);
  const root=document.createElement("div");
  const app=createApp(App);
  const settle=()=>vi.advanceTimersByTimeAsync(0);
  try {
    app.mount(root);
    await settle();
    const click=async (name:string)=>{
      const button=Array.from(root.querySelectorAll("button")).find(b=>b.textContent===name);
      expect(button).toBeDefined();
      button!.click();
      await settle();
    };
    await click("New");
    expect(fetch).toHaveBeenCalledTimes(2);
    const input=root.querySelector("input[type=file]")!;
    Object.defineProperty(input,"files",{value:[new File(["%PDF-"],"lease.pdf")]});
    input.dispatchEvent(new Event("change"));
    await settle();
    await click("Create draft");
    expect(fetch).toHaveBeenCalledTimes(3);
    expect(root.textContent).not.toContain("Saved");
    await click("Create draft");
    expect(fetch.mock.calls[4][0]).toBe("/console/api/envelopes");
    expect(JSON.parse(fetch.mock.calls[4][1].body)).toEqual({handle:"opaque"});
    expect(root.textContent).not.toContain("Saved");
    const [url, request] = fetch.mock.calls[2];
    expect(url).toBe("/console/api/uploads");
    expect(request.method).toBe("POST");
    expect(request.body).toBeInstanceOf(FormData);
    expect(request.body.get("file").name).toBe("lease.pdf");
    expect(request.body.get("file").size).toBe(5);
    expect(request.headers.get("X-Console-CSRF")).toBe("token");
    const key=request.headers.get("X-Request-ID");
    expect(key).toBeTruthy();
    expect(fetch.mock.calls[3][1].headers.get("X-Request-ID")).toBe(key);
    resolve({ok:false,status:500});
    await settle();
    const original=fetch.mock.calls[4][1];
    expect(fetch.mock.calls[5]?.[0]).toBe("/console/api/receipts/"+original.headers.get("X-Request-ID"));
    expect(fetch.mock.calls[6][1].body).toBe(original.body);
    expect(fetch.mock.calls[6][1].headers.get("X-Request-ID")).toBe(original.headers.get("X-Request-ID"));
    await settle();
    expect(root.textContent).toContain("Saved");
    expect(root.textContent).toContain("draft-id");
  } finally { app.unmount(); vi.unstubAllGlobals(); vi.useRealTimers(); }
});


it("firstFile protects a choice through hiding and back", async () => {
  const {dirty, keep}=await import("./queue");
  const {default: New}=await import("./New.vue");
  const back=vi.fn();
  vi.stubGlobal("confirm",()=>false);
  keep("a",60000);
  const root=document.createElement("div");
  const mount=()=>createApp(New,{onBack:back}).mount(root);
  const page=mount();
  const input=root.querySelector("input")!;
  Object.defineProperty(input,"files",{value:[new File(["x"],"a.pdf")]});
  input.dispatchEvent(new Event("change"));
  page.$.appContext.app.unmount();
  const next=mount();
  try {
    root.querySelector("button")!.click();
    expect(back).not.toHaveBeenCalled();
    expect(dirty()).toBe(true);
    expect(root.textContent).toContain("a.pdf");
  } finally { next.$.appContext.app.unmount(); keep(); vi.unstubAllGlobals(); }
  expect(dirty()).toBe(false);
});

it("allows choosing a file after the creation receipt expires", async () => {
  vi.useFakeTimers();
  choose(new File(["a"], "a.pdf"));
  creation.value!.attempt = { at: Date.now() - retention, uncertain: true, request: { handle: "h", requestId: "r" } };
  const root = document.createElement("div");
  const app = createApp(New);
  try {
    app.mount(root);
    root.querySelectorAll("button")[1].click();
    await vi.advanceTimersByTimeAsync(0);
    expect(root.textContent).toContain("Check your drafts first");
    expect(root.querySelector("input")!.disabled).toBe(false);
    expect(creation.value).toBeUndefined();
  } finally { app.unmount(); choose(); vi.useRealTimers(); }
});
