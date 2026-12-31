import { afterEach, expect, test } from "vitest";
import { createApp, h } from "vue";
import Confirm from "./Confirm.vue";

let unmount = () => {};

afterEach(() => {
  unmount();
  unmount = () => {};
  document.body.replaceChildren();
});

function mount(reason?: string) {
  const answers: string[] = [];
  const root = document.createElement("div");
  document.body.append(root);
  const app = createApp({
    render: () =>
      h(Confirm, {
        title: "The title",
        text: "The text",
        yes: "Give it up",
        no: "Keep it",
        reason,
        onYes: () => answers.push("yes"),
        onNo: () => answers.push("no"),
      }),
  });
  app.mount(root);
  unmount = () => app.unmount();
  const [no, yes] = root.querySelectorAll("button");
  return { root, dialog: root.querySelector("dialog")!, answers, no, yes };
}

test("Enter gives nothing up: `no` is first and has the focus", () => {
  const { dialog, no, yes } = mount();
  expect([no, yes].map((button) => button.textContent?.trim())).toEqual(["Keep it", "Give it up"]);
  expect(document.activeElement).toBe(no);
  expect(dialog.getAttribute("role")).toBe("alertdialog");
});

test("only the first answer counts", () => {
  const first = mount();
  first.yes.click();
  first.yes.click();
  first.no.click();
  expect(first.answers).toEqual(["yes"]);
  unmount();

  const second = mount();
  second.no.click();
  second.yes.click();
  expect(second.answers).toEqual(["no"]);
});

test("Escape is `no`", () => {
  const { dialog, answers, yes } = mount();
  dialog.dispatchEvent(new Event("cancel", { cancelable: true }));
  yes.click();
  expect(answers).toEqual(["no"]);
});

test("the reason comes before the text, and only if there is one", () => {
  const paragraphs = (dialog: Element) =>
    [...dialog.querySelectorAll("p:not([role])")].map((text) => text.textContent);
  expect(paragraphs(mount().dialog)).toEqual(["The text"]);
  unmount();
  const { dialog } = mount("The reason");
  expect(paragraphs(dialog)).toEqual(["The reason", "The text"]);
  // Both are read out.
  const text = document.getElementById(dialog.getAttribute("aria-describedby")!);
  expect(text?.textContent).toContain("The reason");
});
