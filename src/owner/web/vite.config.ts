import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { viteSingleFile } from "vite-plugin-singlefile";

// Single-file build: all JS/CSS inlined into one dist/index.html, embedded in the RW MCP binary via include_str! (see
// src/owner/page.rs). No runtime CDN; the WalletConnect relay and the wallet itself still use the network at sign time.
//
// Wallet libraries: RainbowKit, wagmi and viem (MIT).
export default defineConfig({
  plugins: [react(), viteSingleFile()],
  build: {
    target: "es2020",
    // Everything inlined; no asset URLs, no code-split chunks.
    assetsInlineLimit: 100_000_000,
    chunkSizeWarningLimit: 100_000_000,
    cssCodeSplit: false,
    reportCompressedSize: false,
  },
});
