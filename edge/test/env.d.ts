import type { Env, JobMessage } from "../src/types";

declare module "cloudflare:test" {
  // The test config binds the full private stack.
  interface ProvidedEnv extends Env {
    UPLOADS: R2Bucket;
    JOB_QUEUE: Queue<JobMessage>;
  }
}
