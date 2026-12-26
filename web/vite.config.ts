import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";

const backend = "http://127.0.0.1:8770";
export default defineConfig({
  plugins: [react()],
  // Keep the UI runtime independent of feature chunks. The memory map and
  // per-request details must remain on demand in both chat and team views.
  build: {
    rolldownOptions: {
      output: {
        codeSplitting: {
          groups: [{ name: "react-runtime", test: /[\\/]node_modules[\\/](react|react-dom|scheduler)[\\/]/ }],
        },
      },
    },
  },
  server: {
    port: 5173,
    strictPort: true,
    proxy: Object.fromEntries(
      ["/api", "/assets/voice", "/assets/fonts"].map((path) => [
        path,
        {
          target: backend,
          changeOrigin: true,
          // The development server is the same-origin browser facade; preserve the
          // backend's exact Origin check instead of weakening its production policy.
          configure(proxy) {
            proxy.on("proxyReq", (req) => {
              if (req.getHeader("origin")) req.setHeader("origin", backend);
            });
          },
        },
      ]),
    ),
  },
  test: {
    environment: "jsdom",
    clearMocks: true,
    include: ["src/**/*.test.{ts,tsx}"],
  },
});
