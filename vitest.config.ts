import { defineConfig } from "vitest/config";

// Dedicated config: the app vite.config.ts pulls in Tailwind/React plugins that
// unit tests don't need, and `environment: node` keeps pure-logic tests fast.
export default defineConfig({
  // The UI kit keeps its own `react` copy (react is a peerDependency there, but
  // it is also a devDependency so the kit can build itself), and the versions
  // differ from the app's. Rendering a component from `src/` then pulls one
  // React while the kit's built JS pulls the other, and the test dies with
  // "Cannot read properties of null (reading 'useId')" — a duplicate-React
  // dispatcher error, not a component bug. `dedupe` forces a single copy
  // resolved from the project root. Test-only: the shipped bundle is unaffected.
  resolve: { dedupe: ["react", "react-dom"] },
  test: {
    environment: "node",
    include: ["src/**/*.test.{ts,tsx}"],
  },
});
