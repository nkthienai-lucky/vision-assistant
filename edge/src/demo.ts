import type { Env } from "./types";

/**
 * Public demo. A visitor either picks one of the synthetic samples (read from
 * the Worker's own static assets) or uploads a file, and chooses which model
 * reads it: the GPU model that ships with the gateway, a hosted API preset
 * configured by the owner, or an endpoint and key the visitor brings.
 *
 * Secrets: the gateway token and the preset API key live only in Worker
 * secrets. A visitor's own key is forwarded once and never stored or logged.
 *
 * Whole PDFs: POST /v1/demo/document starts a gateway job (text layer free, scanned
 * pages OCR'd, capped by DEMO_MAX_OCR_PAGES and charged to the daily budget); the
 * client polls GET /v1/demo/document/{id}. Polling has its own per-IP limiter
 * (DEMO_POLL_LIMITER). The scanned-page charge is capped atomically after the
 * gateway accepts the job; a job that would overrun the daily cap is cancelled.
 * Known gap: if the start request times out or the connection drops after the
 * gateway began the job, the Worker never learns ocr_pages, so only the one run
 * already charged is counted (the job may still use up to DEMO_MAX_OCR_PAGES).
 */
export interface DemoSample {
  id: string;
  path: string;
  mime: "image/png" | "image/jpeg";
  schemaId: "invoice_v1" | "receipt_v1";
}

export const DEMO_SAMPLES: readonly DemoSample[] = [
  { id: "invoice-clean", path: "/samples/invoice-01.png", mime: "image/png", schemaId: "invoice_v1" },
  { id: "invoice-phone", path: "/samples/invoice-10.jpg", mime: "image/jpeg", schemaId: "invoice_v1" },
  { id: "invoice-phone-2", path: "/samples/invoice-11.jpg", mime: "image/jpeg", schemaId: "invoice_v1" },
  { id: "receipt-05", path: "/samples/receipt-05.png", mime: "image/png", schemaId: "receipt_v1" },
  { id: "receipt-06", path: "/samples/receipt-06.png", mime: "image/png", schemaId: "receipt_v1" },
  { id: "receipt-small-text", path: "/samples/receipt-01.png", mime: "image/png", schemaId: "receipt_v1" },
];

const DEFAULT_DAILY_LIMIT = 300;
const DEFAULT_API_DAILY_LIMIT = 100;
/** Largest upload, as decoded bytes (the gateway's own cap is higher). */
const MAX_UPLOAD_BYTES = 8 * 1024 * 1024;
const MAX_BODY_CHARS = Math.ceil((MAX_UPLOAD_BYTES * 4) / 3) + 4096;
const UPLOAD_MIMES = ["image/png", "image/jpeg", "image/webp", "application/pdf"] as const;
type UploadMime = (typeof UPLOAD_MIMES)[number];
const SCHEMAS = ["invoice_v1", "receipt_v1"] as const;
type SchemaId = (typeof SCHEMAS)[number];
const MAX_PDF_PAGE = 300;
/** Whole-document jobs: scanned pages one job may OCR (text-layer pages are free). */
const DEFAULT_MAX_OCR_PAGES = 30;
const JOB_ID = /^[a-f0-9]{32}$/;
const STATUS_TIMEOUT_MS = 8_000;
/** A sleeping GPU container answers /health once its models are warm (~30 s; 160 s on a first build). */
const WAKE_TIMEOUT_MS = 140_000;
/** Cold start (container + weights) plus a verify run stays well under this. */
const ANALYZE_TIMEOUT_MS = 280_000;

type Json = Record<string, unknown>;

function json(data: unknown, status = 200): Response {
  return new Response(JSON.stringify(data), {
    status,
    headers: { "content-type": "application/json; charset=utf-8", "cache-control": "no-store" },
  });
}

export function demoConfigured(env: Env): boolean {
  return Boolean(env.DEMO_GATEWAY_URL && env.DEMO_GATEWAY_TOKEN && env.ASSETS);
}

function gatewayUrl(env: Env, path: string): string {
  return `${(env.DEMO_GATEWAY_URL ?? "").replace(/\/+$/, "")}${path}`;
}

/**
 * Readiness probe. A cold Modal container starts on the first request, so the
 * UI calls this on load to warm the GPU and polls until it reports ready.
 */
export async function demoStatus(env: Env): Promise<Response> {
  if (!demoConfigured(env)) return json({ ready: false, configured: false });
  try {
    const response = await fetch(gatewayUrl(env, "/health"), {
      signal: AbortSignal.timeout(STATUS_TIMEOUT_MS),
    });
    return json({ ready: response.ok, configured: true });
  } catch {
    // Timed out while the container boots; the boot continues server-side.
    return json({ ready: false, configured: true });
  }
}

export interface DemoModelOption {
  id: string;
  kind: "local" | "api";
  label: string;
  detail: string;
}

function apiPresetConfigured(env: Env): boolean {
  return Boolean(env.DEMO_API_BASE_URL && env.DEMO_API_KEY && env.DEMO_API_MODEL);
}

/** What the model picker offers. Never includes the preset's URL or key. */
export function demoModels(env: Env): Response {
  const models: DemoModelOption[] = [
    {
      id: "local",
      kind: "local",
      label: "Gemma 4 E4B + GLM-OCR",
      detail: "Chạy trên GPU của demo (Modal). Không cần khoá API.",
    },
  ];
  if (apiPresetConfigured(env)) {
    models.push({
      id: "api",
      kind: "api",
      label: env.DEMO_API_LABEL || env.DEMO_API_MODEL || "Model API",
      detail: "Model API do chủ demo cấu hình. Số lượt mỗi ngày bị giới hạn.",
    });
  }
  return json({ models, custom_allowed: demoConfigured(env) });
}

interface RemoteModelSpec {
  base_url: string;
  model: string;
  api_key?: string;
  json_mode?: string;
  max_tokens_field?: string;
}

type ModelChoice =
  | { kind: "local" }
  | { kind: "api"; remote: RemoteModelSpec }
  | { kind: "custom"; remote: RemoteModelSpec };

function str(value: unknown, max: number): string | null {
  return typeof value === "string" && value.trim() !== "" && value.length <= max ? value.trim() : null;
}

/** Shape check only; the gateway enforces https and refuses internal hosts. */
function parseModelChoice(input: Json, env: Env): ModelChoice | "invalid" | "unavailable" {
  const raw = input.model;
  if (raw === undefined || raw === null) return { kind: "local" };
  if (typeof raw !== "object" || Array.isArray(raw)) return "invalid";
  const choice = raw as Json;
  if (choice.type === "local") return { kind: "local" };
  if (choice.type === "preset") {
    if (choice.id === "local") return { kind: "local" };
    if (choice.id !== "api") return "invalid";
    if (!apiPresetConfigured(env)) return "unavailable";
    const remote: RemoteModelSpec = {
      base_url: env.DEMO_API_BASE_URL!,
      model: env.DEMO_API_MODEL!,
      api_key: env.DEMO_API_KEY,
    };
    if (env.DEMO_API_JSON_MODE) remote.json_mode = env.DEMO_API_JSON_MODE;
    if (env.DEMO_API_MAX_TOKENS_FIELD) remote.max_tokens_field = env.DEMO_API_MAX_TOKENS_FIELD;
    return { kind: "api", remote };
  }
  if (choice.type === "custom") {
    const baseUrl = str(choice.base_url, 300);
    const model = str(choice.model, 120);
    const apiKey = choice.api_key === undefined || choice.api_key === "" ? undefined : str(choice.api_key, 400);
    if (!baseUrl || !model || apiKey === null) return "invalid";
    const remote: RemoteModelSpec = { base_url: baseUrl, model };
    if (apiKey) remote.api_key = apiKey;
    return { kind: "custom", remote };
  }
  return "invalid";
}

interface Source {
  base64?: string;
  mime: string;
  schemaId: SchemaId;
  sampleId?: string;
}

/** Decodes only the first bytes: enough to check the format without CPU cost. */
function sniffMime(base64: string): UploadMime | null {
  let head: Uint8Array;
  try {
    head = Uint8Array.from(atob(base64.slice(0, 24)), (char) => char.charCodeAt(0));
  } catch {
    return null;
  }
  const starts = (...bytes: number[]) => bytes.every((byte, index) => head[index] === byte);
  if (starts(0x89, 0x50, 0x4e, 0x47)) return "image/png";
  if (starts(0xff, 0xd8, 0xff)) return "image/jpeg";
  if (starts(0x25, 0x50, 0x44, 0x46, 0x2d)) return "application/pdf";
  if (starts(0x52, 0x49, 0x46, 0x46) && head[8] === 0x57 && head[9] === 0x45) return "image/webp";
  return null;
}

function toBase64(bytes: Uint8Array): string {
  let text = "";
  for (let index = 0; index < bytes.length; index += 0x8000) {
    text += String.fromCharCode(...bytes.subarray(index, index + 0x8000));
  }
  return btoa(text);
}

function decodedLength(base64: string): number {
  const padding = base64.endsWith("==") ? 2 : base64.endsWith("=") ? 1 : 0;
  return Math.floor((base64.length * 3) / 4) - padding;
}

async function readBody(request: Request): Promise<Json | null> {
  try {
    const value: unknown = await request.json();
    return value !== null && typeof value === "object" && !Array.isArray(value) ? (value as Json) : null;
  } catch {
    return null;
  }
}

/** Counts one accepted run against `key`; false once that day's budget is spent. */
async function withinBudget(env: Env, key: string, cap: number): Promise<boolean> {
  const row = await env.DB.prepare(
    "INSERT INTO demo_usage (day, count) VALUES (?, 1) " +
      "ON CONFLICT(day) DO UPDATE SET count = count + 1 RETURNING count",
  )
    .bind(key)
    .first<{ count: number }>();
  return (row?.count ?? cap + 1) <= cap;
}

const RUNS_PER_MINUTE = 6;
const POLLS_PER_MINUTE = 120;

/**
 * Deterministic per-IP, per-minute counter in D1. The Rate Limiting binding is
 * eventually consistent and per location: a 12-request burst measured on the
 * deployed Worker was not limited at all, so the limits that protect the GPU and
 * the API credit are enforced here as well. Rows are cleaned up opportunistically.
 */
async function withinIpLimit(env: Env, request: Request, scope: string, perMinute: number): Promise<boolean> {
  const ip = request.headers.get("cf-connecting-ip") ?? "unknown";
  const minute = new Date().toISOString().slice(0, 16);
  const key = `rl|${minute}|${scope}|${ip}`;
  const allowed = await withinBudget(env, key, perMinute);
  if (Math.random() < 0.02) {
    const cutoff = new Date(Date.now() - 10 * 60_000).toISOString().slice(0, 16);
    await env.DB.prepare("DELETE FROM demo_usage WHERE day LIKE 'rl|%' AND day < ?")
      .bind(`rl|${cutoff}`)
      .run()
      .catch(() => undefined);
  }
  return allowed;
}

function dailyCap(raw: string | undefined, fallback: number): number {
  const limit = Number.parseInt(raw ?? "", 10);
  return Number.isSafeInteger(limit) && limit > 0 ? limit : fallback;
}

export async function demoAnalyze(request: Request, env: Env): Promise<Response> {
  if (!demoConfigured(env)) return json({ error: "demo_unavailable" }, 503);
  const declared = Number.parseInt(request.headers.get("content-length") ?? "0", 10);
  if (declared > MAX_BODY_CHARS) return json({ error: "file_too_large" }, 413);
  const input = await readBody(request);
  if (!input) return json({ error: "invalid_request" }, 400);
  const verify = input.verify === true;

  const choice = parseModelChoice(input, env);
  if (choice === "invalid") return json({ error: "invalid_model" }, 400);
  if (choice === "unavailable") return json({ error: "model_unavailable" }, 400);

  // What to read: a bundled sample or an uploaded file.
  let source: Source;
  const upload = input.file;
  if (upload !== undefined && upload !== null) {
    if (typeof upload !== "object" || Array.isArray(upload)) return json({ error: "invalid_request" }, 400);
    const file = upload as Json;
    const data = typeof file.data === "string" ? file.data.trim() : "";
    const schema = SCHEMAS.find((candidate) => candidate === input.schema_id);
    if (data === "" || !schema) return json({ error: "invalid_request" }, 400);
    if (!/^[A-Za-z0-9+/]+={0,2}$/.test(data.slice(-64)) || data.length % 4 !== 0) {
      return json({ error: "invalid_request" }, 400);
    }
    if (decodedLength(data) > MAX_UPLOAD_BYTES) return json({ error: "file_too_large" }, 413);
    const mime = sniffMime(data);
    if (!mime) return json({ error: "unsupported_file" }, 415);
    source = { base64: data, mime, schemaId: schema };
  } else {
    const sample = DEMO_SAMPLES.find((candidate) => candidate.id === input.sample_id);
    if (!sample) return json({ error: "unknown_sample" }, 400);
    source = { mime: sample.mime, schemaId: sample.schemaId, sampleId: sample.id };
  }

  let pdfPage: number | undefined;
  if (input.pdf_page !== undefined) {
    const page = input.pdf_page;
    if (typeof page !== "number" || !Number.isInteger(page) || page < 1 || page > MAX_PDF_PAGE) {
      return json({ error: "invalid_request" }, 400);
    }
    pdfPage = page;
  }

  if (env.DEMO_RATE_LIMITER) {
    const key = request.headers.get("cf-connecting-ip") ?? "unknown";
    const { success } = await env.DEMO_RATE_LIMITER.limit({ key });
    if (!success) return json({ error: "rate_limited", retry_after: 60 }, 429);
  }
  if (!(await withinIpLimit(env, request, "run", RUNS_PER_MINUTE))) {
    return json({ error: "rate_limited", retry_after: 60 }, 429);
  }
  const day = new Date().toISOString().slice(0, 10);
  if (!(await withinBudget(env, day, dailyCap(env.DEMO_DAILY_LIMIT, DEFAULT_DAILY_LIMIT)))) {
    return json({ error: "daily_limit_reached" }, 429);
  }
  // The preset spends the owner's API credit, so it has its own, smaller cap.
  if (
    choice.kind === "api" &&
    !(await withinBudget(env, `${day}:api`, dailyCap(env.DEMO_API_DAILY_LIMIT, DEFAULT_API_DAILY_LIMIT)))
  ) {
    return json({ error: "api_daily_limit_reached" }, 429);
  }

  if (source.sampleId) {
    const sample = DEMO_SAMPLES.find((candidate) => candidate.id === source.sampleId)!;
    const asset = await env.ASSETS!.fetch(new Request(new URL(sample.path, request.url)));
    if (!asset.ok) return json({ error: "sample_missing" }, 500);
    source.base64 = toBase64(new Uint8Array(await asset.arrayBuffer()));
  }

  const options: Json = {};
  if (choice.kind !== "local") options.remote = choice.remote;
  if (pdfPage !== undefined) options.pdf_page = pdfPage;

  // Wake the container first. Posting the analysis straight into a booting
  // container made Modal's proxy give up at ~150 s while the work kept running,
  // so the next requests saw a busy GPU.
  await fetch(gatewayUrl(env, "/health"), { signal: AbortSignal.timeout(WAKE_TIMEOUT_MS) }).catch(() => undefined);

  let upstream: Response;
  try {
    upstream = await fetch(gatewayUrl(env, "/v1/analyze"), {
      method: "POST",
      headers: {
        "content-type": "application/json",
        authorization: `Bearer ${env.DEMO_GATEWAY_TOKEN}`,
      },
      body: JSON.stringify({
        request_id: `demo-${crypto.randomUUID()}`,
        task: "document_extraction",
        // The GPU (and a hosted model, when chosen) is remote, so every run is
        // labelled as consented remote processing; the UI asks for that consent.
        privacy_mode: "explicit_consent",
        image: { bytes: source.base64, mime: source.mime },
        prompt:
          source.schemaId === "receipt_v1"
            ? "Extract the receipt fields as JSON."
            : "Extract the invoice fields as JSON.",
        schema_id: source.schemaId,
        verify,
        options,
      }),
      signal: AbortSignal.timeout(ANALYZE_TIMEOUT_MS),
    });
  } catch (cause) {
    const timedOut = cause instanceof Error && cause.name === "TimeoutError";
    return json({ error: timedOut ? "gateway_timeout" : "gateway_unreachable" }, timedOut ? 504 : 502);
  }

  const payload: unknown = await upstream.json().catch(() => null);
  if (!upstream.ok && (payload === null || typeof payload !== "object")) {
    // Modal's proxy replaces some upstream error bodies with its own page.
    console.warn("demo gateway error without JSON body", { status: upstream.status });
    return json({ error: "gateway_error" }, 502);
  }
  if (payload === null || typeof payload !== "object" || Array.isArray(payload)) {
    // Status only: never log the body, which may echo document fields.
    console.warn("demo gateway returned non-JSON", { status: upstream.status });
    return json({ error: "invalid_gateway_response" }, 502);
  }
  const body = payload as Json;
  if (!upstream.ok) {
    // Pass the gateway's stable error code through; never its raw text.
    const code = typeof body.error === "string" ? body.error : "gateway_error";
    const out: Json = { error: code };
    if (typeof body.retry_after === "number") out.retry_after = body.retry_after;
    return json(out, upstream.status === 401 ? 502 : upstream.status);
  }
  return json({
    sample_id: source.sampleId ?? null,
    model: body.model,
    provider: typeof body.provider === "string" ? body.provider : null,
    source_pages: typeof body.source_pages === "number" ? body.source_pages : null,
    latency_ms: body.latency_ms,
    needs_review: body.needs_review,
    warnings: body.warnings ?? [],
    structured: body.structured ?? null,
    verification: body.verification,
    vlm_passes: body.vlm_passes ?? 1,
  });
}

/** Adds `count` runs to a day's tally and returns the new total (atomic). */
async function addUsage(env: Env, key: string, count: number): Promise<number> {
  const row = await env.DB.prepare(
    "INSERT INTO demo_usage (day, count) VALUES (?, ?) ON CONFLICT(day) DO UPDATE SET count = count + ? RETURNING count",
  )
    .bind(key, count, count)
    .first<{ count: number }>();
  return row?.count ?? Number.MAX_SAFE_INTEGER;
}

/** Gives back `count` runs (a job that was cancelled before it used the GPU). */
async function refundUsage(env: Env, key: string, count: number): Promise<void> {
  if (count <= 0) return;
  await env.DB.prepare("UPDATE demo_usage SET count = MAX(count - ?, 0) WHERE day = ?").bind(count, key).run();
}

/**
 * Per-IP limiter for polling and cancelling document jobs. The UI polls every
 * 1.5 s and fetches the pages when they change: at most 2 requests per tick, so
 * 40 ticks/min = 80 requests/min worst case (the 3 s retry path is lighter).
 * 120/min leaves headroom without letting a script hammer the GPU gateway.
 */
async function pollLimited(request: Request, env: Env): Promise<Response | null> {
  if (env.DEMO_POLL_LIMITER) {
    const key = request.headers.get("cf-connecting-ip") ?? "unknown";
    const { success } = await env.DEMO_POLL_LIMITER.limit({ key });
    if (!success) return json({ error: "rate_limited", retry_after: 30 }, 429);
  }
  return (await withinIpLimit(env, request, "poll", POLLS_PER_MINUTE))
    ? null
    : json({ error: "rate_limited", retry_after: 30 }, 429);
}

function page(value: unknown): number | undefined | "invalid" {
  if (value === undefined || value === null) return undefined;
  return typeof value === "number" && Number.isInteger(value) && value >= 1 && value <= MAX_PDF_PAGE
    ? value
    : "invalid";
}

/**
 * Starts reading a whole PDF: text-layer pages are taken as they are and only
 * scanned pages are OCR'd. Returns the gateway's job description.
 */
export async function demoDocumentStart(request: Request, env: Env): Promise<Response> {
  if (!demoConfigured(env)) return json({ error: "demo_unavailable" }, 503);
  const declared = Number.parseInt(request.headers.get("content-length") ?? "0", 10);
  if (declared > MAX_BODY_CHARS) return json({ error: "file_too_large" }, 413);
  const input = await readBody(request);
  if (!input || typeof input.file !== "object" || input.file === null || Array.isArray(input.file)) {
    return json({ error: "invalid_request" }, 400);
  }
  const data = typeof (input.file as Json).data === "string" ? ((input.file as Json).data as string).trim() : "";
  if (data === "" || data.length % 4 !== 0 || !/^[A-Za-z0-9+/]+={0,2}$/.test(data.slice(-64))) {
    return json({ error: "invalid_request" }, 400);
  }
  if (decodedLength(data) > MAX_UPLOAD_BYTES) return json({ error: "file_too_large" }, 413);
  if (sniffMime(data) !== "application/pdf") return json({ error: "unsupported_file" }, 415);
  const from = page(input.page_from);
  const to = page(input.page_to);
  if (from === "invalid" || to === "invalid") return json({ error: "invalid_request" }, 400);

  if (env.DEMO_RATE_LIMITER) {
    const key = request.headers.get("cf-connecting-ip") ?? "unknown";
    const { success } = await env.DEMO_RATE_LIMITER.limit({ key });
    if (!success) return json({ error: "rate_limited", retry_after: 60 }, 429);
  }
  if (!(await withinIpLimit(env, request, "run", RUNS_PER_MINUTE))) {
    return json({ error: "rate_limited", retry_after: 60 }, 429);
  }
  const day = new Date().toISOString().slice(0, 10);
  if (!(await withinBudget(env, day, dailyCap(env.DEMO_DAILY_LIMIT, DEFAULT_DAILY_LIMIT)))) {
    return json({ error: "daily_limit_reached" }, 429);
  }

  await fetch(gatewayUrl(env, "/health"), { signal: AbortSignal.timeout(WAKE_TIMEOUT_MS) }).catch(() => undefined);
  let upstream: Response;
  try {
    upstream = await fetch(gatewayUrl(env, "/v1/documents"), {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${env.DEMO_GATEWAY_TOKEN}` },
      body: JSON.stringify({
        privacy_mode: "explicit_consent",
        file: { bytes: data, mime: "application/pdf" },
        page_from: from,
        page_to: to,
        max_ocr_pages: dailyCap(env.DEMO_MAX_OCR_PAGES, DEFAULT_MAX_OCR_PAGES),
      }),
      signal: AbortSignal.timeout(60_000),
    });
  } catch {
    return json({ error: "gateway_unreachable" }, 502);
  }
  const payload: unknown = await upstream.json().catch(() => null);
  if (payload === null || typeof payload !== "object" || Array.isArray(payload)) {
    return json({ error: "gateway_error" }, 502);
  }
  const body = payload as Json;
  if (!upstream.ok) {
    const out: Json = { error: typeof body.error === "string" ? body.error : "gateway_error" };
    for (const key of ["retry_after", "ocr_pages", "max_ocr_pages"]) {
      if (typeof body[key] === "number") out[key] = body[key];
    }
    return json(out, upstream.status === 401 ? 502 : upstream.status);
  }
  // Each scanned page costs a GPU run; charge them once the job is accepted,
  // and cancel the job if that pushes the day past its cap.
  const ocrPages = typeof body.ocr_pages === "number" && body.ocr_pages > 0 ? Math.floor(body.ocr_pages) : 0;
  if (ocrPages > 0) {
    const cap = dailyCap(env.DEMO_DAILY_LIMIT, DEFAULT_DAILY_LIMIT);
    if ((await addUsage(env, day, ocrPages)) > cap) {
      const cancelled = await cancelJob(env, body.job_id);
      // Refund only when the job is really stopped; otherwise it keeps its charge.
      if (cancelled) await refundUsage(env, day, ocrPages);
      return json({ error: "daily_limit_reached" }, 429);
    }
  }
  return json(
    {
      job_id: body.job_id,
      pages_total: body.pages_total,
      text_layer_pages: body.text_layer_pages,
      ocr_pages: body.ocr_pages,
      estimated_seconds: body.estimated_seconds,
    },
    202,
  );
}

async function cancelJob(env: Env, jobId: unknown): Promise<boolean> {
  if (typeof jobId !== "string" || !JOB_ID.test(jobId)) return false;
  try {
    const response = await fetch(gatewayUrl(env, `/v1/documents/${jobId}`), {
      method: "DELETE",
      headers: { authorization: `Bearer ${env.DEMO_GATEWAY_TOKEN}` },
      signal: AbortSignal.timeout(15_000),
    });
    return response.ok;
  } catch {
    return false;
  }
}

/** Progress, result or cancel of one document job; the gateway holds the state. */
export async function demoDocumentJob(
  request: Request,
  env: Env,
  id: string,
  view: "progress" | "result",
): Promise<Response> {
  if (!demoConfigured(env)) return json({ error: "demo_unavailable" }, 503);
  if (!JOB_ID.test(id)) return json({ error: "job_not_found" }, 404);
  const limited = await pollLimited(request, env);
  if (limited) return limited;
  const suffix = view === "result" ? "/result" : "";
  const method = request.method === "DELETE" ? "DELETE" : "GET";
  let upstream: Response;
  try {
    upstream = await fetch(gatewayUrl(env, `/v1/documents/${id}${suffix}`), {
      method,
      headers: { authorization: `Bearer ${env.DEMO_GATEWAY_TOKEN}` },
      signal: AbortSignal.timeout(30_000),
    });
  } catch {
    return json({ error: "gateway_unreachable" }, 502);
  }
  const payload: unknown = await upstream.json().catch(() => null);
  if (payload === null || typeof payload !== "object") return json({ error: "gateway_error" }, 502);
  return json(payload, upstream.ok ? upstream.status : upstream.status === 401 ? 502 : upstream.status);
}

const DEFAULT_INTERNAL_DAILY_LIMIT = 50;

async function constantTimeTokenMatch(supplied: string, expected: string): Promise<boolean> {
  const enc = new TextEncoder();
  const [a, b] = await Promise.all([
    crypto.subtle.digest("SHA-256", enc.encode(supplied)),
    crypto.subtle.digest("SHA-256", enc.encode(expected)),
  ]);
  const va = new Uint8Array(a);
  const vb = new Uint8Array(b);
  let diff = 0;
  for (let i = 0; i < va.length; i += 1) diff |= va[i] ^ vb[i];
  return diff === 0;
}

/**
 * Internal service-binding endpoint for knowledge-assistant.
 * Guarded by X-Internal-Token (fail closed) and a dedicated daily quota (no IP limit).
 */
export async function internalAnalyze(request: Request, env: Env): Promise<Response> {
  const expected = env.INTERNAL_SERVICE_TOKEN?.trim();
  const supplied = request.headers.get("x-internal-token") ?? "";
  if (!expected || !supplied || !(await constantTimeTokenMatch(supplied, expected))) {
    return json({ error: "unauthorized" }, 401);
  }
  if (!env.DEMO_GATEWAY_URL || !env.DEMO_GATEWAY_TOKEN) {
    return json({ error: "demo_unavailable" }, 503);
  }

  const declared = Number.parseInt(request.headers.get("content-length") ?? "0", 10);
  if (declared > MAX_BODY_CHARS) return json({ error: "file_too_large" }, 413);
  const input = await readBody(request);
  if (!input || typeof input.file !== "object" || input.file === null || Array.isArray(input.file)) {
    return json({ error: "invalid_request" }, 400);
  }
  const file = input.file as Json;
  const data = typeof file.data === "string" ? file.data.trim() : "";
  const schema = SCHEMAS.find((candidate) => candidate === input.schema_id) ?? "invoice_v1";
  if (data === "" || !/^[A-Za-z0-9+/]+={0,2}$/.test(data.slice(-64)) || data.length % 4 !== 0) {
    return json({ error: "invalid_request" }, 400);
  }
  if (decodedLength(data) > MAX_UPLOAD_BYTES) return json({ error: "file_too_large" }, 413);
  const mime = sniffMime(data);
  if (!mime) return json({ error: "unsupported_file" }, 415);

  const day = new Date().toISOString().slice(0, 10);
  if (!(await withinBudget(env, `${day}:internal`, dailyCap(env.INTERNAL_DAILY_LIMIT, DEFAULT_INTERNAL_DAILY_LIMIT)))) {
    return json({ error: "daily_limit_reached" }, 429);
  }

  const verify = input.verify === true;
  await fetch(gatewayUrl(env, "/health"), { signal: AbortSignal.timeout(STATUS_TIMEOUT_MS) }).catch(() => undefined);

  let upstream: Response;
  try {
    upstream = await fetch(gatewayUrl(env, "/v1/analyze"), {
      method: "POST",
      headers: {
        "content-type": "application/json",
        authorization: `Bearer ${env.DEMO_GATEWAY_TOKEN}`,
      },
      body: JSON.stringify({
        request_id: `ka-${crypto.randomUUID()}`,
        task: "document_extraction",
        privacy_mode: "explicit_consent",
        image: { bytes: data, mime },
        prompt: schema === "receipt_v1" ? "Extract the receipt fields as JSON." : "Extract the invoice fields as JSON.",
        schema_id: schema,
        verify,
        options: {},
      }),
      signal: AbortSignal.timeout(ANALYZE_TIMEOUT_MS),
    });
  } catch (cause) {
    const timedOut = cause instanceof Error && cause.name === "TimeoutError";
    return json({ error: timedOut ? "gateway_timeout" : "gateway_unreachable" }, timedOut ? 504 : 502);
  }

  const payload: unknown = await upstream.json().catch(() => null);
  if (payload === null || typeof payload !== "object" || Array.isArray(payload)) {
    return json({ error: "invalid_gateway_response" }, 502);
  }
  const body = payload as Json;
  if (!upstream.ok) {
    const code = typeof body.error === "string" ? body.error : "gateway_error";
    return json({ error: code }, upstream.status === 401 ? 502 : upstream.status);
  }
  return json({
    model: body.model,
    provider: typeof body.provider === "string" ? body.provider : null,
    latency_ms: body.latency_ms,
    needs_review: body.needs_review,
    warnings: body.warnings ?? [],
    structured: body.structured ?? null,
    verification: body.verification,
  });
}
