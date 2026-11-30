import type { Env } from "./types";

/**
 * Public, sample-only demo. Visitors pick one of these synthetic documents by
 * id; the Worker reads the bytes from its own static assets, so no visitor
 * content ever reaches the GPU. The gateway token never leaves the Worker.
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
const STATUS_TIMEOUT_MS = 8_000;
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

async function readBody(request: Request): Promise<Json | null> {
  try {
    const value: unknown = await request.json();
    return value !== null && typeof value === "object" && !Array.isArray(value) ? (value as Json) : null;
  } catch {
    return null;
  }
}

/** Counts every accepted run; returns false once today's budget is spent. */
async function withinDailyBudget(env: Env): Promise<boolean> {
  const limit = Number.parseInt(env.DEMO_DAILY_LIMIT ?? "", 10);
  const cap = Number.isSafeInteger(limit) && limit > 0 ? limit : DEFAULT_DAILY_LIMIT;
  const day = new Date().toISOString().slice(0, 10);
  const row = await env.DB.prepare(
    "INSERT INTO demo_usage (day, count) VALUES (?, 1) " +
      "ON CONFLICT(day) DO UPDATE SET count = count + 1 RETURNING count",
  )
    .bind(day)
    .first<{ count: number }>();
  return (row?.count ?? cap + 1) <= cap;
}

export async function demoAnalyze(request: Request, env: Env): Promise<Response> {
  if (!demoConfigured(env)) return json({ error: "demo_unavailable" }, 503);
  const input = await readBody(request);
  if (!input) return json({ error: "invalid_request" }, 400);
  const sample = DEMO_SAMPLES.find((candidate) => candidate.id === input.sample_id);
  if (!sample) return json({ error: "unknown_sample" }, 400);
  const verify = input.verify === true;

  if (env.DEMO_RATE_LIMITER) {
    const key = request.headers.get("cf-connecting-ip") ?? "unknown";
    const { success } = await env.DEMO_RATE_LIMITER.limit({ key });
    if (!success) return json({ error: "rate_limited", retry_after: 60 }, 429);
  }
  if (!(await withinDailyBudget(env))) return json({ error: "daily_limit_reached" }, 429);

  const asset = await env.ASSETS!.fetch(new Request(new URL(sample.path, request.url)));
  if (!asset.ok) return json({ error: "sample_missing" }, 500);
  const bytes = new Uint8Array(await asset.arrayBuffer());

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
        // Synthetic samples only; the GPU is remote, so the run is labelled as
        // consented remote processing rather than local.
        privacy_mode: "explicit_consent",
        image: { bytes: Array.from(bytes), mime: sample.mime },
        prompt:
          sample.schemaId === "receipt_v1"
            ? "Extract the receipt fields as JSON."
            : "Extract the invoice fields as JSON.",
        schema_id: sample.schemaId,
        verify,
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
    sample_id: sample.id,
    model: body.model,
    latency_ms: body.latency_ms,
    needs_review: body.needs_review,
    warnings: body.warnings ?? [],
    structured: body.structured ?? null,
    verification: body.verification,
    vlm_passes: body.vlm_passes ?? 1,
  });
}
