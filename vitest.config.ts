import { defineConfig } from "vitest/config";

// Dedicated config: the app vite.config.ts pulls in Tailwind/React plugins that
// unit tests don't need, and `environment: node` keeps pure-logic tests fast.
export default defineConfig({
  test: {
    environment: "node",
    include: ["src/**/*.test.{ts,tsx}"],
  },
});
