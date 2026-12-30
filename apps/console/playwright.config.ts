import { defineConfig } from "@playwright/test";

const browsers = ["chromium", "webkit", "firefox"] as const;
const sizes = [{ width: 390, height: 844 }, { width: 1280, height: 800 }];

export default defineConfig({
  testDir: "./e2e",
  testMatch: "**/*.spec.ts",
  fullyParallel: true,
  workers: 2,
  forbidOnly: true,
  timeout: 300_000,
  expect: { timeout: 180_000 },
  use: { ignoreHTTPSErrors: true, hasTouch: true, trace: "retain-on-failure" },
  projects: browsers.flatMap(browserName => sizes.map(viewport => ({
    name: browserName + "-" + viewport.width,
    use: { browserName, viewport },
  }))),
});
