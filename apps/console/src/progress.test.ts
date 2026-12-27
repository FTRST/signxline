import { createApp } from "vue";
import { expect, it, vi } from "vitest";
import App from "./App.vue";

it("progress groups turns, refreshes evidence and clears revoked access", async () => {
  vi.useFakeTimers();
  const snap = { id:"a", subject:"Lease", owner:"Pat", status:"sent", message:"Hello", rights:[],
    turns:[1,1,2].map((order,i)=>({ order, name:"Person "+i, state:"sent" })),
    completion:"retrying", files:[{id:"1",name:"doc.pdf",kind:"document",signed:false}] };
  const history = { events:[{at:"2027-01-15T08:00:00Z",kind:"create",actor:"Pat"}] };
  const fetch = vi.fn();
  for (const value of [
    { account:"42", scope:"one", rights:["list"], expiresAt:new Date(Date.now()+60000).toISOString() },
    {total:1, rows:[{...snap,nextPeople:[],changedAt:history.events[0].at}]},
    snap,history,{...snap, completion:"completed", files:[{id:"certificate",name:"certificate.pdf",kind:"certificate",signed:true}]},history,
  ]) fetch.mockResolvedValueOnce({ok:true,json:()=>value});
  fetch.mockResolvedValue({ok:false,status:403});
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
    expect(root.textContent).toContain("Working copy");
    expect(root.textContent).toContain("Retrying");
    expect(root.textContent).toContain("create");
    expect(root.textContent?.match(/Order /g)).toHaveLength(2);
    await click("Refresh");
    expect(root.textContent).not.toContain("Working copy");
    await click("certificate.pdf");
    expect(fetch.mock.calls.at(-1)![0]).toBe("/console/api/envelopes/a/files/certificate");
    expect(root.textContent).not.toContain("Lease");
  } finally {
    app.unmount();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});
