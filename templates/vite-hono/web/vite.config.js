import { fileURLToPath } from 'node:url';
import { defineConfig } from 'vite';

export default defineConfig({
  // @oxarium/sdk, bundled into the template until it is on npm (then: delete this alias and vendor/).
  resolve: {
    alias: {
      '@oxarium/sdk/client': fileURLToPath(new URL('./vendor/oxarium-sdk-client.js', import.meta.url)),
    },
  },
  // In development the API runs beside the front end (cd api && npm run dev). Forwarding /api
  // keeps the browser on one origin, as the deployed app is.
  server: { proxy: { '/api': 'http://localhost:8080' } },
});
