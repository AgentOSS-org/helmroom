import { readFileSync } from "node:fs";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

const pkg = JSON.parse(readFileSync(new URL("./package.json", import.meta.url), "utf8")) as {
  readonly version?: string;
};

export default defineConfig({
  plugins: [react()],
  define: {
    // why: embed the UI bundle version so the console can verify it matches the live helmroomd /healthz version after updates
    __HELMROOM_UI_VERSION__: JSON.stringify(pkg.version ?? ""),
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
    sourcemap: false,
    rollupOptions: {
      output: {
        entryFileNames: "assets/console-[hash].js",
        chunkFileNames: "assets/[name]-[hash].js",
        assetFileNames: (info) =>
          info.names.some((n) => n.endsWith(".css"))
            ? "assets/console-[hash][extname]"
            : "assets/[name]-[hash][extname]",
      },
    },
  },
});
