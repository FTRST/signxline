import { createApp } from "vue";
import { expect, it, vi } from "vitest";
import App from "./App.vue";

it("progress groups turns, refreshes evidence and clears revoked access", async () => {
  vi.useFakeTimers();
  const snap = { version:"1",id:"a", subject:"Lease", owner:"Pat", status:"sent", message:"Hello", rights:[],
    turns:[1,1,2].map((order,i)=>({ order, name:"Person "+i, state:i===2?"waiting":"active" })),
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
  fetch.mockResolvedValue({ok:false,status:403,json:()=>({errorCode:"USER_LACKS_PERMISSIONS"})});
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
    await click("certificate.pdf");
    expect(fetch.mock.calls.at(-1)![0]).toBe("/console/api/envelopes/a/files/certificate");
    expect(root.textContent).not.toContain("Lease");
  } finally {
    app.unmount(); vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});
