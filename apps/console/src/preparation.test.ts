import { createApp, h } from "vue";
import { expect, it, vi } from "vitest";
import * as api from "./api";
import Draft from "./Draft.vue";
import { keep, track, work } from "./queue";

const none = { defaults: true, remind: false, delay: 0, repeat: 0, expire: false, days: 0, warn: 0 };

it("preparation shows failures and requires every file ready", () => {
  const documents = [{id:"1", name:"lease.html", revision:"1", state:"failed" as const,
    pages:0, error:"ACCOUNT_LACKS_PERMISSIONS", remedy:"replace" as const}];
  const root = document.createElement("div");
  const app = createApp(Draft, {work:{id:"a",revision:"1",pending:[],state:"saved",
    base:{rights:["files","delete"],documents,missing:[], fields:[], fieldTypes:[],message:"",subject:"",notice:none,defaults:none} as unknown as api.Snapshot}});
  app.mount(root);
  try {
    expect(root.textContent).toContain("lease.html");
    expect(root.textContent).toContain("field type disabled");
    expect(root.textContent).toContain("replace it with a valid one");
    expect(api.canReview(documents)).toBe(false);
    expect(api.canReview([{...documents[0],state:"waiting"}])).toBe(false);
    expect(api.canReview([{...documents[0],state:"ready",pages:1}])).toBe(true);
  } finally { app.unmount(); }
});

it("starts a preparation again that failed for good", async () => {
  const documents = [{id:"1", name:"lease.html", revision:"1", state:"failed" as const, pages:0, remedy:"retry" as const}];
  const base = {id:"a", revision:"1", rights:["save","files","delete"], documents, missing:[], fields:[], fieldTypes:[], message:"", subject:"", notice:none, defaults:none} as unknown as api.Snapshot;
  const fetch = vi.fn().mockResolvedValue({ok:true, json:async () => ({...base, documents:[{...documents[0], state:"waiting", remedy:undefined}]})});
  vi.stubGlobal("fetch", fetch);
  api.accept({account:"42", scope:"one", csrf:"token", rights:["list"]} as api.Session);
  keep("one", 60000);
  track(base);
  const root = document.createElement("div");
  const app = createApp({render: () => h(Draft, {work: work("a")!})});
  app.mount(root);
  try {
    [...root.querySelectorAll("button")].find(b => b.textContent === "Prepare again")!.click();
    await vi.waitFor(() => expect(root.textContent).toContain("Waiting"));
    const [url, request] = fetch.mock.calls[0];
    expect([url, request.method, request.headers.get("X-Console-CSRF")])
      .toEqual(["/console/api/envelopes/a/preparation", "POST", "token"]);
    expect(root.textContent).not.toContain("Prepare again");
  } finally { app.unmount(); keep(); api.clearSession(); vi.unstubAllGlobals(); }
});
