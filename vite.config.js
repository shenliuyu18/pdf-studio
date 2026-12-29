import { defineConfig } from "vite";

// Tauri serves the built assets from a relative path (tauri:// or file://),
// so base must be './'.
export default defineConfig({
  base: "./",
  build: {
    target: "chrome110",
    outDir: "dist",
    emptyOutDir: true,
    chunkSizeWarningLimit: 2000,
  },
  server: {
    port: 5173,
    strictPort: true,
  },
  // pdf.js ships its worker as a separate module; let Vite treat it as an asset.
  worker: {
    format: "es",
  },
});
