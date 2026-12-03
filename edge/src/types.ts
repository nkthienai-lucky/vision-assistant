export interface D1Migration {
  name: string;
  queries: string[];
}

export type PrivacyMode =
  | "local_strict"
  | "metadata_only_cloud"
  | "cloud_assisted"
  | "explicit_consent";

export interface JobRow {
  job_id: string;
  status: string;
  version: number;
  idempotency_key: string;
  privacy_mode: string;
  demo: number;
  artifact_uri: string | null;
  model: string | null;
  provider: string | null;
  result_uri: string | null;
  created_at: string;
  updated_at: string;
}

export interface JobMessage {
  job_id: string;
  attempt_id: string;
  artifact_uri: string;
  policy_version: string;
}

export interface Env {
  DB: D1Database;
  /** Absent in the public demo deployment, which has no private job path. */
  JOB_QUEUE?: Queue<JobMessage>;
  UPLOADS?: R2Bucket;
  R2_ACCOUNT_ID: string;
  R2_ACCESS_KEY_ID: string;
  R2_SECRET_ACCESS_KEY: string;
  R2_BUCKET_NAME: string;
  EDGE_API_TOKEN: string;
  ALLOWED_ORIGIN?: string;
  TEST_MIGRATIONS?: D1Migration[];
  /** Static UI and demo samples (Workers assets). */
  ASSETS?: Fetcher;
  /** Modal gateway base URL and its bearer token (secret); demo is off without both. */
  DEMO_GATEWAY_URL?: string;
  DEMO_GATEWAY_TOKEN?: string;
  /** GPU runs per UTC day (default 300); scanned pages of whole-document jobs count too. */
  DEMO_DAILY_LIMIT?: string;
  /** Hosted-API preset ("api" in the model picker); off unless all three are set. */
  DEMO_API_BASE_URL?: string;
  DEMO_API_KEY?: string;
  DEMO_API_MODEL?: string;
  DEMO_API_LABEL?: string;
  DEMO_API_JSON_MODE?: string;
  DEMO_API_MAX_TOKENS_FIELD?: string;
  DEMO_API_DAILY_LIMIT?: string;
  /** Scanned pages one whole-document job may OCR (default 30). */
  DEMO_MAX_OCR_PAGES?: string;
  DEMO_RATE_LIMITER?: RateLimit;
  /** Per-IP limiter for polling/cancelling document jobs; absent in tests. */
  DEMO_POLL_LIMITER?: RateLimit;
  /** Secret shared with knowledge-assistant service binding for /v1/internal/analyze. */
  INTERNAL_SERVICE_TOKEN?: string;
  /** Daily budget for /v1/internal/analyze calls (default 50). */
  INTERNAL_DAILY_LIMIT?: string;
}
