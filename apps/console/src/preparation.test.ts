import { createApp } from "vue";
import { expect, it } from "vitest";
import * as api from "./api";
import Draft from "./Draft.vue";

it("preparation shows failures and requires every file ready", () => {
  const documents = [{id:"1", name:"lease.html", revision:"1", state:"failed" as const,
    pages:0, error:"Conversion failed", remedy:"Replace the file"}];
  const root = document.createElement("div");
  const app = createApp(Draft, {work:{id:"a",revision:"1",pending:[],state:"saved",
    base:{documents,message:"",subject:""} as api.Snapshot}});
  app.mount(root);
  try {
    expect(root.textContent).toContain("lease.html");
    expect(root.textContent).toContain("Replace the file");
    expect(api.canReview(documents)).toBe(false);
    expect(api.canReview([{...documents[0],state:"waiting"}])).toBe(false);
    expect(api.canReview([{...documents[0],state:"ready",pages:1}])).toBe(true);
  } finally { app.unmount(); }
});
