import { createApp } from "vue";
import { expect, it, vi } from "vitest";
import * as api from "./api";
import { allowed } from "./rights";
import List from "./List.vue";
import { abandon } from "./queue";

const at = "2027-01-27T13:00:00Z";
const move = "Move to the recycle bin";

it.each(["sent", "created", "purged"])("moves %s through review and restore", async status => {
  vi.useFakeTimers();
  const draft = status !== "sent";
  const start = { id: "a", version: "1", revision: "1", subject: "Lease", status: draft ? "created" : status,
    folder: draft ? "draft" : "sentitems", rights: draft ? ["move", "save"] : ["move"],
    notice: {}, defaults: {}, locks: [], documents: [], people: [], turns: [], files: [], owner: "Me", message: "",
    fields: [], fieldTypes: [], missing: [], held: [], dependencies: [],
    workflow: { waits: [], pauses: [], visits: [], branches: [], due: [] }, completion: "none" } as unknown as api.Snapshot;
  const bin = { ...start, status: draft ? "created" : "voided", folder: "recyclebin", rights: ["restore"], purgeAt: draft ? at : undefined };
  let current = start;
  vi.spyOn(api, "snapshot").mockImplementation(async () => current);
  vi.spyOn(api, "history").mockResolvedValue({ version: "1", events: [] });
  const review = vi.spyOn(api, "review").mockImplementation(async () => ({
    token: "ok", errors: [], warnings: [], delivery: [],
    mail: current === start && !draft ? [{ kind: "voided", when: "now" as const, email: "jo@example.test" }] : [],
    deadlines: current === start && draft ? [{ kind: "purge", at }] : [],
  }));
  const confirm = vi.spyOn(api, "confirm").mockImplementation(async request => {
    if (current === bin && status === "purged") throw new api.Refused(404, "ENVELOPE_DOES_NOT_EXIST");
    const target = request.confirmation.proposal;
    current = target.action === "restore" ? { ...start, status: bin.status, folder: draft ? "draft" : target.folder } : bin;
    return { snapshot: current } as api.Saved;
  });
  const root = document.createElement("div");
  const browse = vi.spyOn(api, "browse").mockImplementation(async () => ({
    total: 1, rows: [{ ...current, changedAt: at, nextPeople: [] }],
  }));
  const app = createApp(List);
  const click = async (name: string) => {
    const button = [...root.querySelectorAll("button")].find(b => b.textContent === name);
    expect(button, root.textContent!).toBeDefined();
    button!.click();
    await vi.advanceTimersByTimeAsync(0);
  };
  try {
    app.mount(root);
    await vi.advanceTimersByTimeAsync(0);
    await click("Lease");
    await click(move);
    expect(review.mock.calls[0][0].proposal).toEqual({ action: "move", folder: "recyclebin" });
    expect(root.textContent).toContain(draft ? "2027-01-27 13:00 UTC" : "Signing stops for everybody");
    if (!draft) expect(root.textContent).toContain("jo@example.test");
    expect(confirm).not.toHaveBeenCalled();
    await click(move);
    expect(allowed(current.rights, "restore")).toBe(true);
    expect(root.textContent).toContain("Recycle bin");
    if (draft) expect(root.textContent).toContain("2027-01-27 13:00 UTC");
    await click("Back to envelopes");
    expect(browse).toHaveBeenCalledTimes(2);
    if (draft) expect(root.textContent).toContain("2027-01-27 13:00 UTC");
    await click("Lease");
    await click("Restore");
    expect(review.mock.calls[1][0].proposal).toEqual({ action: "restore", folder: draft ? "inbox" : "sentitems" });
    if (!draft) {
      const select = root.querySelector("select")!;
      select.value = "inbox";
      select.dispatchEvent(new Event("change"));
      await vi.advanceTimersByTimeAsync(0);
      expect(review.mock.calls[2][0].proposal).toEqual({ action: "restore", folder: "inbox" });
    }
    await click("Restore");
    if (status === "purged") {
      expect(root.textContent).not.toContain("Lease");
      expect(root.textContent).toContain("no longer available");
    } else {
      expect(allowed(current.rights, "restore")).toBe(false);
      if (!draft) expect(root.textContent).toContain("Inbox");
      expect(root.textContent).toContain(draft ? "Drafts" : "Voided");
    }
    await click("Back to envelopes");
    expect(browse).toHaveBeenCalledTimes(3);
  } finally {
    app.unmount(); abandon("a"); vi.restoreAllMocks(); vi.useRealTimers();
  }
});
