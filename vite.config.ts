import { svelte, vitePreprocess } from "@sveltejs/vite-plugin-svelte";
import tailwindcss from "@tailwindcss/vite";
import { defineConfig } from "vite";
import path from "path";
import { shortCommitHash } from "./scripts/commit-hash.mjs";

export default defineConfig({
  define: {
    __SCOUT_COMMIT__: JSON.stringify(shortCommitHash()),
  },
  plugins: [
    tailwindcss(),
    svelte({
      preprocess: vitePreprocess(),
      compilerOptions: {
        css: "injected",
      },
    }),
  ],
  root: "src",
  resolve: {
    alias: {
      $lib: path.resolve(__dirname, "src/lib"),
    },
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
  },
  server: {
    port: 5173,
    strictPort: true,
  },
});
