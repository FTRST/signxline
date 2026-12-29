import { journey, test } from "./fixture";

for (const mode of ["touch", "keyboard", "mouse"] as const) {
  test(`journey: send, sign and collect evidence by ${mode}`, async ({ page }) => {
    await journey(page, mode);
  });
}
