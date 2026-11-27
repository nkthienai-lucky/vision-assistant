import { readD1Migrations, defineWorkersConfig } from "@cloudflare/vitest-pool-workers/config";

const migrations = await readD1Migrations("./migrations");

export default defineWorkersConfig({
  test: {
    poolOptions: {
      workers: {
        wrangler: { configPath: "./wrangler.jsonc" },
        miniflare: {
          bindings: {
            R2_ACCESS_KEY_ID: "test-access-key",
            R2_SECRET_ACCESS_KEY: "test-secret-key",
            EDGE_API_TOKEN: "test-edge-token",
            TEST_MIGRATIONS: migrations,
          },
        },
      },
    },
  },
});
