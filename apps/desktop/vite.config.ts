import { mkdirSync, writeFileSync } from "node:fs";
import { join, relative, sep } from "node:path";

import vue from "@vitejs/plugin-vue";
import type { Plugin } from "vite";
import { defineConfig } from "vitest/config";

// Writes the names of all modules in the page, because `release/notices.mjs` needs
// the licences of their packages. The file isn't in `dist`, because everything in
// there becomes part of the app.
function listModules(): Plugin {
  let root = "";
  return {
    name: "list-modules",
    apply: "build",
    configResolved(config) {
      root = config.root;
    },
    generateBundle() {
      const names = [...this.getModuleIds()].map((id) =>
        // A virtual module has no file, so its name stays as it is.
        id.startsWith("\0") ? id : relative(root, id.replace(/\?.*$/s, "")).split(sep).join("/"),
      );
      const folder = join(root, "src-tauri", "gen");
      mkdirSync(folder, { recursive: true });
      const text = JSON.stringify([...new Set(names)].sort(), null, 2);
      writeFileSync(join(folder, "page-modules.json"), `${text}\n`);
    },
  };
}

export default defineConfig({
  plugins: [vue(), listModules()],
  // Keep the Rust compiler's messages on the screen in `tauri dev`.
  clearScreen: false,
  server: {
    // tauri.conf.json names this port, so another one would show an empty window.
    port: 1420,
    strictPort: true,
    // Cargo's output is large and not part of the page.
    watch: { ignored: ["**/src-tauri/**"] },
  },
  build: {
    outDir: "dist",
    // The web view of macOS 12, the oldest one the app supports.
    target: "safari15",
    // The page is one file, so nothing is loaded ahead. Vite would still put code of
    // its own for that into the page.
    modulePreload: { polyfill: false },
  },
  test: {
    environment: "happy-dom",
    // release/*.test.mjs are run by `node --test`.
    include: ["src/**/*.test.ts"],
  },
});
