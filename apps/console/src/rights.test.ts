import { expect, it } from "vitest";
import { allowed } from "./rights";

const controls = "files people messages notices place properties duplicate delete owner send correct resend void move restore history download discard".split(" ");
it.each(controls)("rights hide %s independently", operation => {
  expect(allowed(controls, operation)).toBe(true);
  expect(allowed(controls.filter(r => r !== operation), operation)).toBe(false);
});

import { createApp, h, nextTick } from "vue";
import { vi } from "vitest";
import * as api from "./api";
import { keep, track, work } from "./queue";
import Draft from "./Draft.vue";
import Progress from "./Progress.vue";

function snapshot(rights: string[]) {
  const none = { defaults: true, remind: false, expire: false };
  return { id: "a", version: "1", revision: "1", subject: "Lease", message: "", rights, locks: [],
    status: "sent", owner: "Pat", completion: "none", turns: [], documents: [], fields: [], files: [],
    people: [], dependencies: [], missing: [], held: [], notice: none, defaults: none,
    workflow: { waits: [], pauses: [], visits: [], branches: [], due: [] } } as unknown as api.Snapshot;
}

it.each(["files", "messages", "notices", "people", "send"])("rights hide draft control %s", async missing => {
  keep("one", 60000);
  track(snapshot(["save", ...controls]));
  const app = createApp({ render: () => h(Draft, { work: work("a")! }) });
  const root = document.createElement("div");
  const control = () => ({
    files: root.querySelector("[name=addition]"), messages: root.querySelector("[name=subject]"),
    notices: root.querySelector("[name=defaults]"), people: root.textContent?.includes("Add a person"),
    send: root.textContent?.includes("Review before sending"),
  })[missing];
  try {
    app.mount(root);
    expect(control()).toBeTruthy();
    const base = work("a")!.base!;
    base.rights = base.rights.filter(r => r !== missing);
    await nextTick();
    expect(control()).toBeFalsy();
  } finally { app.unmount(); keep(); }
});

it.each(Object.entries({ correct: "Correct", resend: "Resend", void: "Void", move: "Move to the recycle bin", restore: "Restore" }))(
  "rights hide action %s", async (missing, text) => {
    vi.useFakeTimers();
    const data = snapshot(controls.filter(r => r !== missing));
    vi.spyOn(api, "snapshot").mockResolvedValue(data);
    vi.spyOn(api, "history").mockResolvedValue({ version: "1", events: [] });
    const root = document.createElement("div");
    const app = createApp(Progress, { id: "a" });
    try {
      app.mount(root);
      await vi.advanceTimersByTimeAsync(0);
      expect(root.textContent).toContain("Lease");
      expect([...root.querySelectorAll("button")].map(b => b.textContent)).not.toContain(text);
    } finally { app.unmount(); vi.restoreAllMocks(); vi.useRealTimers(); }
  });
