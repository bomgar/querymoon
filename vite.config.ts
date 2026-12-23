/// <reference types="vitest/config" />
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

// Tauri expects a fixed dev port and serves the built files from ui/dist.
export default defineConfig({
  root: "ui",
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 5173,
    strictPort: true,
    watch: { ignored: ["**/crates/**", "**/target/**"] },
  },
  envPrefix: ["VITE_", "TAURI_ENV_"],
  build: {
    outDir: "dist",
    emptyOutDir: true,
    target: "es2022",
  },
  test: {
    environment: "jsdom",
    // Exercise real class exports and selectors in component tests.
    css: { include: [/\.module\.css$/], modules: { classNameStrategy: "scoped" } },
    setupFiles: ["./src/test/setup.ts"],
    // The license notices script (packaging/licenses) is tested here too.
    include: ["src/**/*.test.{ts,tsx}", "../packaging/licenses/*.test.mjs"],
    coverage: {
      provider: "v8",
      reportsDirectory: "../coverage/ui",
      reporter: ["text-summary", "text", "lcov", "json-summary"],
      include: ["src/**/*.{ts,tsx}"],
      exclude: [
        "src/**/*.test.{ts,tsx}",
        "src/test/**",
        // Entry point: only mounts <App /> into the DOM.
        "src/main.tsx",
        // Type declarations generated from the Rust types (`just bindings`); no code.
        "src/generated/**",
      ],
      thresholds: { lines: 70 },
    },
  },
});
