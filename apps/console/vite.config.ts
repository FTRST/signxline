import { createHash } from "node:crypto";
import { readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { relative, sep } from "node:path";
import { gzipSync } from "node:zlib";
import vue from "@vitejs/plugin-vue";
import { defineConfig } from "vitest/config";

export default defineConfig({
  base: "/console/",
  build: { modulePreload: { polyfill: false } },
  plugins: [vue(), {
    name: "console-assets",
    apply: "build",
    generateBundle() {
      const modules = [...this.getModuleIds()].map(id =>
        id.startsWith("\0") ? id : relative(process.cwd(), id.split("?")[0]).split(sep).join("/"),
      );
      writeFileSync("page-modules.json", JSON.stringify([...new Set(modules)].sort()));
    },
    writeBundle() {
      const files = ["index.html", "package.json", "package-lock.json", "tsconfig.json",
        "vite.config.ts", "../page-layout/index.ts", "dist/index.html"];
      for (const path of readdirSync("src", { recursive: true })) {
        const file = "src/" + path.toString().split(sep).join("/");
        if (statSync(file).isFile()) files.push(file);
      }
      for (const name of readdirSync("dist/assets")) {
        const file = "dist/assets/" + name;
        writeFileSync(file + ".gz", gzipSync(readFileSync(file)));
        files.push(file, file + ".gz");
      }
      const hash = createHash("sha256");
      for (const file of files.sort()) {
        hash.update(file + "\0").update(createHash("sha256").update(readFileSync(file)).digest());
      }
      writeFileSync("dist/fingerprint", hash.digest());
    },
  }],
  test: { environment: "happy-dom", include: ["src/**/*.test.ts"] },
});
