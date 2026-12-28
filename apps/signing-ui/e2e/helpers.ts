import assert from "node:assert/strict";
import type { Frame, FrameLocator, Locator, Page } from "playwright-core";
import axe from "axe-core";

export const button = (app: Page | FrameLocator, name: string) => app.getByRole("button", { name, exact: true });
export const sign = (app: Page | FrameLocator) => app.getByRole("button", { name: /^Sign / });

export async function review(app: Page | FrameLocator, activate = (target: Locator) => target.click()) {
  await activate(button(app, "I agree"));
  await activate(button(app, "Continue"));
}

export async function done(page: Page) {
  await page.getByRole("heading", { level: 1, name: "There’s nothing left to do", exact: true }).waitFor();
}

export async function audit(page: Page | Frame) {
  // Evaluate in the browser without adding an inline script or weakening CSP.
  if (!await page.evaluate(() => "axe" in window)) await page.evaluate(axe.source);
  const result = await page.evaluate(async () => {
    const engine = (window as Window & typeof globalThis & { axe: typeof axe }).axe;
    const { passes, violations } = await engine.run(document, {
      runOnly: { type: "tag", values: ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"] },
    });
    return { passed: passes.length, violations: violations.map(({ id, nodes }) => ({
      id, nodes: nodes.map(node => ({ target: node.target, failure: node.failureSummary })),
    })) };
  });
  assert(result.passed > 0);
  assert.deepEqual(result.violations, []);
}
