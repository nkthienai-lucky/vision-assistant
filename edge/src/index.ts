import type { Env, JobMessage, JobRow } from "./types";
import { getJob, insertJob } from "./jobs";
import { canUpload, createJob, type PrivacyMode } from "./policy";
import { createUploadKey, presignPut } from "./storage";
import { demoAnalyze, demoConfigured, demoDocumentJob, demoDocumentStart, demoModels, demoStatus, internalAnalyze } from "./demo";

const JSON_HEADERS = { "content-type": "application/json; charset=utf-8" };
const ID_PATTERN = /^[A-Za-z0-9][A-Za-z0-9_-]{0,127}$/;
const MIME_ALLOWLIST = new Set(["image/png", "image/jpeg", "image/webp", "application/pdf"]);
const MAX_UPLOAD_BYTES = 25 * 1024 * 1024;

function json(data: unknown, status = 200, extra: Headers = new Headers()): Response {
  const headers = new Headers(extra);
  if (!headers.has("content-type")) {
    headers.set("content-type", JSON_HEADERS["content-type"]);
  }
  return new Response(JSON.stringify(data), { status, headers });
}

function cors(request: Request, env: Env): Headers {
  const headers = new Headers();
  const origin = request.headers.get("origin");
  if (origin && origin === env.ALLOWED_ORIGIN) {
    headers.set("access-control-allow-origin", origin);
    headers.set("vary", "Origin");
    headers.set("access-control-allow-methods", "GET, POST, OPTIONS");
    headers.set("access-control-allow-headers", "authorization, content-type, idempotency-key");
    headers.set("access-control-max-age", "600");
  }
  return headers;
}

function authorized(request: Request, env: Env): boolean {
  const expected = env.EDGE_API_TOKEN;
  if (!expected) return false;
  const authorization = request.headers.get("authorization") ?? "";
  const prefix = "Bearer ";
  if (!authorization.startsWith(prefix)) return false;
  const supplied = authorization.slice(prefix.length);
  if (supplied.length !== expected.length) return false;
  // The XOR loop below is constant-time; keep it that way (no early exit or
  // data-dependent branches) when changing token comparison.
  let difference = 0;
  for (let index = 0; index < expected.length; index += 1) {
    difference |= expected.charCodeAt(index) ^ supplied.charCodeAt(index);
  }
  return difference === 0;
}

async function readJson(request: Request): Promise<Record<string, unknown> | null> {
  try {
    const value: unknown = await request.json();
    return value !== null && typeof value === "object" && !Array.isArray(value)
      ? (value as Record<string, unknown>)
      : null;
  } catch {
    return null;
  }
}

function privacyMode(value: unknown): PrivacyMode | null {
  return value === "local_strict" || value === "metadata_only_cloud" || value === "cloud_assisted" || value === "explicit_consent"
    ? value
    : null;
}

function validContentType(value: unknown): value is string {
  return typeof value === "string" && MIME_ALLOWLIST.has(value.toLowerCase());
}

async function createUpload(request: Request, env: Env): Promise<Response> {
  if (!env.UPLOADS) return json({ error: "private_jobs_unavailable" }, 503);
  const input = await readJson(request);
  if (!input) return json({ error: "invalid_request" }, 400);
  const mode = privacyMode(input.privacy_mode);
  if (!mode) return json({ error: "invalid_privacy_mode" }, 400);
  if (!canUpload(mode)) return json({ error: "upload_forbidden_by_privacy_policy" }, 403);
  if (!validContentType(input.content_type)) return json({ error: "unsupported_content_type" }, 415);
  if (typeof input.size_bytes !== "number" || !Number.isSafeInteger(input.size_bytes) || input.size_bytes < 1 || input.size_bytes > MAX_UPLOAD_BYTES) {
    return json({ error: "invalid_size" }, 400);
  }

  const uploadId = crypto.randomUUID();
  const objectKey = createUploadKey(uploadId);
  const uploadUrl = await presignPut(env, objectKey, input.content_type, 300);
  return json({
    upload_id: uploadId,
    upload_url: uploadUrl,
    artifact_uri: `r2://${env.R2_BUCKET_NAME}/${objectKey}`,
    expires_in: 300,
    headers: { "content-type": input.content_type },
  }, 201);
}

async function createAnalysisJob(request: Request, env: Env): Promise<Response> {
  if (!env.UPLOADS || !env.JOB_QUEUE) return json({ error: "private_jobs_unavailable" }, 503);
  const input = await readJson(request);
  if (!input) return json({ error: "invalid_request" }, 400);
  const mode = privacyMode(input.privacy_mode);
  if (!mode) return json({ error: "invalid_privacy_mode" }, 400);
  const demo = input.demo === true;
  // Legacy private-job demo flag. The public demo uses /v1/demo/*, which accepts samples and uploads.
  if (demo && (mode !== "explicit_consent" || input.sample_only !== true)) {
    return json({ error: "demo_requires_sample_only_and_explicit_consent" }, 400);
  }
  const upload = typeof input.artifact_uri === "string" ? { contentType: "application/octet-stream" } : null;
  const policy = createJob({ privacyMode: mode, upload, demo });
  if (typeof input.artifact_uri !== "string" && policy.allowedCloudContent && !demo) {
    return json({ error: "upload_required" }, 400);
  }
  if (upload && !policy.allowedCloudContent) return json({ error: "cloud_content_forbidden_by_privacy_policy" }, 403);
  if (typeof input.artifact_uri === "string") {
    const prefix = `r2://${env.R2_BUCKET_NAME}/`;
    if (!input.artifact_uri.startsWith(prefix)) return json({ error: "invalid_artifact_uri" }, 400);
    if (!/^r2:\/\/[^/]+\/tenant\/owner\/[A-Za-z0-9_-]+\/upload$/.test(input.artifact_uri)) {
      return json({ error: "invalid_artifact_uri" }, 400);
    }
    const key = input.artifact_uri.slice(prefix.length);
    const object = await env.UPLOADS.head(key);
    if (!object || object.size < 1 || object.size > MAX_UPLOAD_BYTES) return json({ error: "upload_not_found_or_invalid_size" }, 400);
    if (object.httpMetadata?.contentType && !MIME_ALLOWLIST.has(object.httpMetadata.contentType.toLowerCase())) {
      return json({ error: "uploaded_content_type_mismatch" }, 400);
    }
  }

  const idempotencyKey = request.headers.get("idempotency-key") ?? (typeof input.idempotency_key === "string" ? input.idempotency_key : "");
  if (!ID_PATTERN.test(idempotencyKey)) return json({ error: "idempotency_key_required" }, 400);
  const existing = await env.DB.prepare("SELECT job_id, status, version FROM jobs WHERE idempotency_key = ?")
    .bind(idempotencyKey)
    .first<{ job_id: string; status: string; version: number }>();
  if (existing) return json(existing, 200);

  const jobId = crypto.randomUUID();
  const now = new Date().toISOString();
  // `queued` is a claim that a consumer will act. Until a Queue consumer calls
  // the gateway, only jobs with a queue message may claim it.
  const row: JobRow = {
    job_id: jobId,
    status: input.artifact_uri ? "queued" : "created",
    version: 0,
    idempotency_key: idempotencyKey,
    privacy_mode: mode,
    demo: demo ? 1 : 0,
    artifact_uri: typeof input.artifact_uri === "string" ? input.artifact_uri : null,
    model: null,
    provider: null,
    result_uri: null,
    created_at: now,
    updated_at: now,
  };
  try {
    await insertJob(env.DB, row);
  } catch {
    const raced = await env.DB.prepare("SELECT job_id, status, version FROM jobs WHERE idempotency_key = ?")
      .bind(idempotencyKey)
      .first<{ job_id: string; status: string; version: number }>();
    if (raced) return json(raced, 200);
    return json({ error: "job_creation_failed" }, 503);
  }

  if (row.artifact_uri) {
    const message: JobMessage = {
      job_id: jobId,
      attempt_id: crypto.randomUUID(),
      artifact_uri: row.artifact_uri,
      policy_version: "v1",
    };
    try {
      await env.JOB_QUEUE.send(message);
    } catch {
      // Compensate: a row with no message would be idempotently replayed and
      // never dispatched, so the retry must be able to create it again.
      await env.DB.prepare("DELETE FROM jobs WHERE job_id = ?").bind(jobId).run();
      return json({ error: "queue_unavailable" }, 503);
    }
  }
  return json({ job_id: jobId, status: row.status, version: row.version, demo: row.demo === 1 }, 202);
}

const worker = {
  async fetch(request: Request, env: Env): Promise<Response> {
    const headers = cors(request, env);
    if (request.method === "OPTIONS") return new Response(null, { status: 204, headers });
    const url = new URL(request.url);
    if (url.pathname === "/v1/health" && request.method === "GET") return json({ status: "ok" }, 200, headers);
    // Public demo: samples or uploads, rate limited, secrets stay server-side.
    if (url.pathname === "/v1/demo/status" && request.method === "GET") return demoStatus(env);
    if (url.pathname === "/v1/demo/models" && request.method === "GET") return demoModels(env);
    if (url.pathname === "/v1/demo/document" && request.method === "POST") return demoDocumentStart(request, env);
    const job = /^\/v1\/demo\/document\/([^/]+)(\/result)?$/.exec(url.pathname);
    if (job && (request.method === "GET" || (request.method === "DELETE" && !job[2]))) {
      return demoDocumentJob(request, env, job[1], job[2] ? "result" : "progress");
    }
    if (url.pathname === "/v1/demo/analyze" && request.method === "POST") return demoAnalyze(request, env);
    if (url.pathname === "/v1/internal/analyze" && request.method === "POST") return internalAnalyze(request, env);
    if (!authorized(request, env)) return json({ error: "unauthorized" }, 401, headers);

    if (url.pathname === "/v1/uploads" && request.method === "POST") {
      return createUpload(request, env).then((response) => withHeaders(response, headers));
    }
    if (url.pathname === "/v1/jobs" && request.method === "POST") {
      return createAnalysisJob(request, env).then((response) => withHeaders(response, headers));
    }
    if (url.pathname === "/v1/providers" && request.method === "GET") {
      return json(
        {
          providers: ["modal", "ollama", "llama_cpp"],
          demo_provider: "modal",
          // The demo runs via /v1/demo/analyze (one page) and /v1/demo/document (whole PDF, polled); the job queue has no consumer.
          demo_ready: demoConfigured(env),
        },
        200,
        headers,
      );
    }
    const jobMatch = /^\/v1\/jobs\/([A-Za-z0-9_-]+)$/.exec(url.pathname);
    if (jobMatch && request.method === "GET") {
      const job = await getJob(env.DB, jobMatch[1]);
      return job ? json(job, 200, headers) : json({ error: "not_found" }, 404, headers);
    }
    return json({ error: "not_found" }, 404, headers);
  },
};

function withHeaders(response: Response, headers: Headers): Response {
  const combined = new Headers(response.headers);
  headers.forEach((value, key) => combined.set(key, value));
  return new Response(response.body, { status: response.status, statusText: response.statusText, headers: combined });
}

export default worker;
