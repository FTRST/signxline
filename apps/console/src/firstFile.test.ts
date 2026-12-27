import { createApp } from "vue";
import { expect, it, vi } from "vitest";
import App from "./App.vue";

it("firstFile creates only after staging and shows Saved after commit", async () => {
  vi.useFakeTimers();
  const ok = (data: unknown) => ({ok:true,json:()=>data});
  const fetch=vi.fn().mockResolvedValueOnce(ok({account:"42",scope:"one",rights:["list","create"],expiresAt:new Date(Date.now()+60000).toISOString()}))
    .mockResolvedValueOnce(ok({rows:[],total:0}))
    .mockResolvedValueOnce({ok:false,status:400})
    .mockResolvedValueOnce(ok({handle:"opaque",name:"lease.pdf"}));
  let resolve!: (response: unknown) => void;
  const commit = new Promise(done => { resolve = done; });
  fetch.mockReturnValueOnce(commit);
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
    resolve(ok({ref:{id:"draft-id"}}));
    await settle();
    expect(root.textContent).toContain("Saved");
    expect(root.textContent).toContain("draft-id");
  } finally { app.unmount(); vi.unstubAllGlobals(); vi.useRealTimers(); }
});
