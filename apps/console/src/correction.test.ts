import { expect, it } from "vitest";
import { differences } from "./actions";
import type { Person } from "./api";

it("correction sends only changed rows", () => {
  const row = { id: "1", name: "Jo", email: "j@example.test", order: 1 };
  const before = [row as Person];
  expect(differences(before, [row])).toEqual([]);
  const after = [{ ...row, order: 2 }];
  expect(differences(before, after)).toEqual(after);
});

import { createApp, h, nextTick, reactive } from "vue";
import { vi } from "vitest";
import * as api from "./api";
import Correct from "./Correct.vue";
import Progress from "./Progress.vue";
import type { Work } from "./queue";
import { abandon, dirty, work } from "./queue";

it("correction keeps fixed rows out and reviews both choices separately", async () => {
  vi.useFakeTimers();
  const row = { id: "1", name: "Jo", email: "j@example.test", order: 1 };
  const data = { id: "a", version: "1", revision: "1", subject: "Lease", status: "sent", rights: ["correct", "void", "resend"],
    notice: {}, defaults: {}, locks: [], documents: [], people: [row, { ...row, id: "2", name: "Pat", locked: true }], turns: [], files: [], owner: "Me", message: "",
    workflow: { waits: [], pauses: [], visits: [], branches: [], due: [] }, completion: "none" } as unknown as api.Snapshot;
  vi.spyOn(api, "snapshot").mockResolvedValue(data);
  vi.spyOn(api, "history").mockResolvedValue({ version: "1", events: [] });
  const review = vi.spyOn(api, "review").mockResolvedValue({ token: "ok", delivery: [], mail: [], errors: [], warnings: [], deadlines: [] });
  const root = document.createElement("div");
  document.body.append(root);
  const app = createApp(Progress, { id: "a" });
  const click = async (name: string) => {
    Array.from(root.querySelectorAll("button")).find(b => b.textContent === name)!.click();
    await vi.advanceTimersByTimeAsync(0);
  };
  try {
    app.mount(root);
    await vi.advanceTimersByTimeAsync(0);
    await click("Correct");
    expect(root.querySelectorAll("input")).toHaveLength(3);
    const email = root.querySelector<HTMLInputElement>("input[type=email]")!;
    email.value = "new@example.test";
    email.dispatchEvent(new Event("input"));
    await vi.advanceTimersByTimeAsync(0);
    expect(dirty()).toBe(true);
    for (const resend of [false, true]) {
      await click(resend ? "Review and resend" : "Review");
      expect(review.mock.calls.at(-1)![0].proposal).toEqual({ action: "correct", resend, changes: [{ ...row, email: email.value }] });
      await click("Back to editing");
    }
    await click("Cancel");
    expect(dirty()).toBe(false);
    await click("Void");
    const reason = root.querySelector("textarea")!;
    reason.value = "Wrong file";
    reason.dispatchEvent(new Event("input"));
    await vi.advanceTimersByTimeAsync(0);
    await click("Review");
    expect(review.mock.calls.at(-1)![0].proposal).toEqual({ action: "void", reason: reason.value });
    data.revision = "2";
    await click("Refresh");
    expect(root.textContent).toContain("Review again");
    await click("Review again");
    const confirm = vi.spyOn(api, "confirm").mockRejectedValue(new Error());
    vi.spyOn(api, "receipt").mockRejectedValue(new api.Refused(404));
    await click("Void envelope");
    expect(root.textContent).toContain("Try again");
    await click("Refresh");
    expect(work("a")?.action?.request.requestId).toBe(confirm.mock.calls[0][0].requestId);
    await click("Try again");
    expect(confirm.mock.calls[1][0]).toEqual(confirm.mock.calls[0][0]);
  } finally {
    app.unmount(); root.remove(); abandon("a"); vi.restoreAllMocks(); vi.useRealTimers();
  }
});

it("correction keeps what somebody else changed meanwhile", async () => {
  const row = (id: string, name: string) => ({ id, name, email: id + "@example.test", order: 1 }) as Person;
  const work = reactive({ id: "a", base: { people: [row("1", "Jo"), row("2", "Pat"), row("3", "Kim")] } }) as unknown as Work;
  const root = document.createElement("div");
  const app = createApp({ render: () => h(Correct, { mode: "correct", work }) });
  app.mount(root);
  const names = () => [...root.querySelectorAll("fieldset")].map(set => set.querySelector("input")!.value);
  try {
    const first = root.querySelector("input")!;
    first.value = "Joe";
    first.dispatchEvent(new Event("input"));
    await nextTick();
    work.base = { ...work.base!, people: [{ ...row("1", "Jo"), email: "new@example.test" }, row("2", "Pete"), { ...row("3", "Kim"), locked: true }] };
    await nextTick();
    await nextTick();
    expect(names()).toEqual(["Joe", "Pete"]);
    expect(root.querySelector<HTMLInputElement>("input[type=email]")!.value).toBe("new@example.test");
    const said = root.textContent!.replace(/\s+/g, " ");
    expect(said).toMatch(/Before Jo · new@example.test .* After Joe · new@example.test/);
    expect(said).not.toContain("Before Pat");
    expect(said).toContain("Somebody else has corrected");
    expect(said).not.toContain("was dropped");
    work.base = { ...work.base!, people: [{ ...row("1", "Jo"), locked: true }, row("2", "Pete")] };
    await nextTick();
    await nextTick();
    expect(root.textContent).toMatch(/was dropped: Jo/);
  } finally { app.unmount(); }
});
