export interface SampleImage {
  id: string;
  label: string;
  /** Bundled sample asset path (uploads are handled separately in upload.ts). */
  src: string;
}

/** Bundled synthetic samples; ids match edge/src/demo.ts. Uploads are a separate source. */
export const SAMPLE_IMAGES: SampleImage[] = [
  { id: "invoice-clean", label: "Hoá đơn GTGT — bản in rõ", src: "/samples/invoice-01.png" },
  { id: "invoice-phone", label: "Hoá đơn GTGT — chụp nghiêng bằng điện thoại", src: "/samples/invoice-10.jpg" },
  { id: "invoice-phone-2", label: "Hoá đơn GTGT — chụp nghiêng, ánh sáng không đều", src: "/samples/invoice-11.jpg" },
  { id: "receipt-05", label: "Biên lai bán lẻ 1", src: "/samples/receipt-05.png" },
  { id: "receipt-06", label: "Biên lai bán lẻ 2", src: "/samples/receipt-06.png" },
  { id: "receipt-small-text", label: "Biên lai chữ nhỏ, bảng 4 cột", src: "/samples/receipt-01.png" },
];

export type PrivacyMode =
  | "local_strict"
  | "metadata_only_cloud"
  | "cloud_assisted"
  | "explicit_consent";

export interface EdgeTrust {
  /** Whether the configured base is safe to contact. */
  allowed: boolean;
  /** Safe request origin; equals the configured base unchanged when rejected. */
  url: string;
  /** Machine-readable rejection reason when allowed is false. */
  reason: string;
}

/**
 * Decide whether a configured Edge base may receive the bearer token.
 * Relative bases always use the current page origin; absolute bases must be
 * same-origin or an explicit loopback host.
 */
export function checkEdgeTrust(baseUrl: string, pageUrl: string): EdgeTrust {
  const base = baseUrl.trim();
  if (base === "" || base === "/") {
    return { allowed: true, url: new URL("/", pageUrl).origin, reason: "same-origin" };
  }
  if (base.startsWith("/")) {
    if (base.startsWith("//") || base.startsWith("/\\")) {
      return { allowed: false, url: base, reason: "protocol_relative_url" };
    }
    return { allowed: true, url: new URL(base, pageUrl).origin, reason: "same-origin" };
  }
  const parsed = parseUrl(base);
  if (!parsed) {
    return { allowed: false, url: base, reason: "invalid_edge_url" };
  }
  if (parsed.username || parsed.password) {
    return { allowed: false, url: base, reason: "url_with_credentials" };
  }
  if (isLoopbackUrl(parsed) || sameOrigin(parsed, pageUrl)) {
    return { allowed: true, url: parsed.origin, reason: "trusted_edge_host" };
  }
  return { allowed: false, url: base, reason: "untrusted_edge_host" };
}

function parseUrl(value: string): URL | null {
  try {
    return new URL(value);
  } catch {
    return null;
  }
}

function sameOrigin(candidate: URL, pageUrl: string): boolean {
  try {
    return candidate.origin === new URL(pageUrl).origin;
  } catch {
    return false;
  }
}

function isLoopbackUrl(parsed: URL): boolean {
  const hostname = parsed.hostname.toLowerCase().replace(/^\[|\]$/g, "");
  return (
    hostname === "localhost" ||
    hostname === "::1" ||
    /^127(?:\.\d{1,3}){3}$/.test(hostname)
  );
}

/** Join a configured base with an absolute path without doubling separators. */
export function joinUrl(baseUrl: string, path: string): string {
  const base = baseUrl.trim().replace(/\/+$/, "");
  return `${base}${path.startsWith("/") ? path : `/${path}`}`;
}

/** Only consented modes may send bytes to the edge's R2 upload endpoint. */
export function edgeContentAllowed(mode: PrivacyMode): boolean {
  return mode === "cloud_assisted" || mode === "explicit_consent";
}

export function privateFlowSupported(isDevServer: boolean): boolean {
  return isDevServer;
}

export interface PrivateAnalyzeInput {
  /** Raw bytes, or the same bytes as base64 (4x smaller on the wire). */
  bytes: number[] | string;
  mime: string;
  /** PDF only: 1-based page to read. */
  pdfPage?: number;
  prompt: string;
  schemaId?: string;
  requestId: string;
  /** Ask the gateway to corroborate fields against an OCR pass (slower). */
  verify?: boolean;
  /**
   * Explicit consent to send the image to a hosted model API when the gateway
   * runs with VLM_PROVIDER=openai. Off means local_strict: the gateway then
   * refuses any remote provider.
   */
  allowRemoteModel?: boolean;
}

export type Verification = "not_verified" | "ocr_corroborated";

export interface GatewayResult {
  model: string;
  latency_ms: number;
  needs_review: boolean;
  warnings: string[];
  structured: Record<string, unknown> | null;
  verification: Verification;
  /** 2 when a flagged fast answer was re-read with reasoning. */
  vlm_passes: number;
  provider: string | null;
  /** Page count of a PDF input. */
  source_pages: number | null;
}

/**
 * The private tab talks to the local gateway. Without consent the request is
 * local_strict, so the image cannot leave the machine even if the gateway is
 * configured with a hosted model.
 */
export function buildPrivateAnalyzeRequest(input: PrivateAnalyzeInput): Record<string, unknown> {
  return {
    request_id: input.requestId,
    task: "document_extraction",
    privacy_mode: input.allowRemoteModel ? "cloud_assisted" : "local_strict",
    image: { bytes: input.bytes, mime: input.mime },
    prompt: input.prompt,
    schema_id: input.schemaId,
    verify: input.verify ?? false,
    ...(input.pdfPage ? { options: { pdf_page: input.pdfPage } } : {}),
  };
}

export function isSampleImageId(id: string): boolean {
  return SAMPLE_IMAGES.some((sample) => sample.id === id);
}

/** The private tab never requests cloud content egress. */
export function privateUploadAllowed(mode: PrivacyMode): boolean {
  return mode === "local_strict" || mode === "metadata_only_cloud";
}

/** The private /v1/jobs demo flag is sample-only and needs explicit consent; uploads and PDFs go through /v1/demo/analyze and /v1/demo/document. */
export function demoJobAllowed(mode: PrivacyMode, sampleId: string): boolean {
  return mode === "explicit_consent" && isSampleImageId(sampleId);
}

export interface JobStatus {
  job_id: string;
  status: string;
  version: number;
  artifact_uri: string | null;
  result_uri: string | null;
  demo: number;
}

export interface UploadTicket {
  upload_id: string;
  upload_url: string;
  artifact_uri: string;
  expires_in: number;
  headers: Record<string, string>;
}

export class GatewayClient {
  constructor(private readonly baseUrl = "/api/private") {}

  /** Uses the same-origin local dev proxy; the browser never receives the gateway token. */
  async analyze(
    input: PrivateAnalyzeInput,
  ): Promise<GatewayResult> {
    if (this.baseUrl !== "/api/private") {
      throw new Error("private_proxy_required");
    }
    let response: Response;
    try {
      response = await fetch(`${this.baseUrl}/analyze`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(buildPrivateAnalyzeRequest(input)),
      });
    } catch {
      throw new Error("gateway_unreachable");
    }
    const payload: unknown = await response.json().catch(() => null);
    if (!response.ok) {
      const code =
        payload !== null &&
        typeof payload === "object" &&
        typeof (payload as { error?: unknown }).error === "string"
          ? (payload as { error: string }).error
          : "request_failed";
      throw new Error(code);
    }
    return parseGatewayResult(payload);
  }
}

export type DemoReadiness = "ready" | "booting" | "unavailable";

export interface DemoModelOption {
  id: string;
  kind: "local" | "api";
  label: string;
  detail: string;
}

export interface DemoModels {
  models: DemoModelOption[];
  customAllowed: boolean;
}

/** Which model reads the document. A custom key is sent once and never stored. */
export type ModelChoice =
  | { type: "preset"; id: string }
  | { type: "custom"; baseUrl: string; model: string; apiKey: string };

export type DemoSource =
  | { kind: "sample"; id: string }
  | { kind: "file"; base64: string; schemaId: string };

export interface DemoAnalyzeInput {
  source: DemoSource;
  verify: boolean;
  model: ModelChoice;
  pdfPage?: number;
}

export interface DocStart {
  job_id: string;
  pages_total: number;
  text_layer_pages: number;
  ocr_pages: number;
  estimated_seconds: number;
}

export type DocStatus = "running" | "done" | "cancelled" | "failed";

export interface DocProgress {
  status: DocStatus;
  pages_total: number;
  pages_done: number;
  text_layer_pages: number;
  ocr_pages: number;
  ocr_done: number;
  failed_pages: number;
  elapsed_ms: number;
  error?: string;
}

export interface DocPage {
  page: number;
  source: "text_layer" | "ocr" | "failed";
  text: string;
  chars: number;
  error?: string;
}

function errorCode(payload: unknown): string {
  return payload !== null && typeof payload === "object" && typeof (payload as { error?: unknown }).error === "string"
    ? (payload as { error: string }).error
    : "request_failed";
}

/** Same-origin public demo on the Worker; it holds no credentials at all. */
export class DemoClient {
  private async docRequest<T>(path: string, init?: RequestInit): Promise<T> {
    let response: Response;
    try {
      response = await fetch(path, { cache: "no-store", ...init });
    } catch {
      throw new Error("gateway_unreachable");
    }
    const payload: unknown = await response.json().catch(() => null);
    if (!response.ok) throw new Error(errorCode(payload));
    return payload as T;
  }

  /** Read a whole PDF: text-layer pages are free, scanned pages are OCR'd. */
  startDocument(base64: string, pageFrom?: number, pageTo?: number): Promise<DocStart> {
    return this.docRequest<DocStart>("/v1/demo/document", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ file: { data: base64 }, page_from: pageFrom, page_to: pageTo }),
    });
  }

  documentProgress(id: string): Promise<DocProgress> {
    return this.docRequest<DocProgress>(`/v1/demo/document/${id}`);
  }

  async documentPages(id: string): Promise<DocPage[]> {
    const body = await this.docRequest<{ pages: DocPage[] }>(`/v1/demo/document/${id}/result`);
    return body.pages;
  }

  async cancelDocument(id: string): Promise<void> {
    await this.docRequest(`/v1/demo/document/${id}`, { method: "DELETE" }).catch(() => undefined);
  }

  async status(): Promise<DemoReadiness> {
    const response = await fetch("/v1/demo/status", { cache: "no-store" });
    const payload: unknown = await response.json().catch(() => null);
    if (!response.ok || payload === null || typeof payload !== "object") return "unavailable";
    const body = payload as { ready?: unknown; configured?: unknown };
    if (body.configured !== true) return "unavailable";
    return body.ready === true ? "ready" : "booting";
  }

  async models(): Promise<DemoModels> {
    const fallback: DemoModels = {
      models: [{ id: "local", kind: "local", label: "Gemma 4 E4B + GLM-OCR", detail: "Chạy trên GPU của demo." }],
      customAllowed: false,
    };
    try {
      const response = await fetch("/v1/demo/models", { cache: "no-store" });
      const payload = (await response.json().catch(() => null)) as {
        models?: DemoModelOption[];
        custom_allowed?: boolean;
      } | null;
      if (!response.ok || !payload || !Array.isArray(payload.models) || payload.models.length === 0) {
        return fallback;
      }
      return { models: payload.models, customAllowed: payload.custom_allowed === true };
    } catch {
      return fallback;
    }
  }

  async analyze(input: DemoAnalyzeInput): Promise<GatewayResult> {
    if (input.source.kind === "sample" && !isSampleImageId(input.source.id)) {
      throw new Error("unknown_sample");
    }
    const body: Record<string, unknown> = { verify: input.verify };
    if (input.source.kind === "sample") {
      body.sample_id = input.source.id;
    } else {
      // The format is sniffed server-side; the client never states it.
      body.file = { data: input.source.base64 };
      body.schema_id = input.source.schemaId;
    }
    if (input.pdfPage) body.pdf_page = input.pdfPage;
    body.model =
      input.model.type === "preset"
        ? { type: "preset", id: input.model.id }
        : {
            type: "custom",
            base_url: input.model.baseUrl.trim(),
            model: input.model.model.trim(),
            api_key: input.model.apiKey.trim(),
          };
    let response: Response;
    try {
      response = await fetch("/v1/demo/analyze", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(body),
      });
    } catch {
      throw new Error("gateway_unreachable");
    }
    const payload: unknown = await response.json().catch(() => null);
    if (!response.ok) {
      const code =
        payload !== null &&
        typeof payload === "object" &&
        typeof (payload as { error?: unknown }).error === "string"
          ? (payload as { error: string }).error
          : "request_failed";
      throw new Error(code);
    }
    return parseGatewayResult(payload);
  }
}

export class EdgeClient {
  constructor(
    private readonly baseUrl: string,
    private readonly token: string,
  ) {}

  private headers(extra: Record<string, string> = {}): Record<string, string> {
    return { authorization: `Bearer ${this.token}`, ...extra };
  }

  async providers(): Promise<{
    providers: string[];
    demo_provider: string;
    demo_ready: boolean;
  }> {
    return this.request("/v1/providers");
  }

  async createUpload(
    privacyMode: PrivacyMode,
    contentType: string,
    sizeBytes: number,
  ): Promise<UploadTicket> {
    if (!edgeContentAllowed(privacyMode)) {
      throw new Error("Chế độ local không được tải lên cloud; hãy gửi thẳng tới gateway.");
    }
    return this.request("/v1/uploads", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        privacy_mode: privacyMode,
        content_type: contentType,
        size_bytes: sizeBytes,
      }),
    });
  }

  async createJob(
    privacyMode: PrivacyMode,
    options: { artifactUri?: string; demo?: boolean; idempotencyKey: string },
  ): Promise<{ job_id: string; status: string; version: number }> {
    return this.request("/v1/jobs", {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "idempotency-key": options.idempotencyKey,
      },
      body: JSON.stringify({
        privacy_mode: privacyMode,
        artifact_uri: options.artifactUri,
        demo: options.demo ?? false,
        sample_only: options.demo === true,
      }),
    });
  }

  async job(jobId: string): Promise<JobStatus> {
    if (!/^[A-Za-z0-9_-]{1,128}$/.test(jobId)) {
      throw new Error("Mã công việc không hợp lệ.");
    }
    return this.request(`/v1/jobs/${jobId}`);
  }

  private async request<T>(path: string, init: RequestInit = {}): Promise<T> {
    const response = await fetch(joinUrl(this.baseUrl, path), {
      ...init,
      headers: this.headers((init.headers as Record<string, string>) ?? {}),
    });
    const payload = await response.json().catch(() => ({}));
    if (!response.ok) {
      const code = typeof payload?.error === "string" ? payload.error : "request_failed";
      throw new Error(code);
    }
    return payload as T;
  }
}

/** Reject malformed gateway output before it reaches render or .toUpperCase(). */
export function parseGatewayResult(
  payload: unknown,
): GatewayResult {
  if (payload === null || typeof payload !== "object" || Array.isArray(payload)) {
    throw new Error("invalid_gateway_response");
  }
  const body = payload as Record<string, unknown>;
  if (
    typeof body.model !== "string" ||
    typeof body.latency_ms !== "number" ||
    !Number.isFinite(body.latency_ms) ||
    typeof body.needs_review !== "boolean" ||
    (body.warnings !== undefined &&
      (!Array.isArray(body.warnings) ||
        !body.warnings.every((warning) => typeof warning === "string"))) ||
    (body.structured !== null &&
      body.structured !== undefined &&
      (typeof body.structured !== "object" || Array.isArray(body.structured)))
  ) {
    throw new Error("invalid_gateway_response");
  }
  return {
    model: body.model,
    latency_ms: body.latency_ms,
    needs_review: body.needs_review,
    warnings: (body.warnings as string[] | undefined) ?? [],
    structured: (body.structured as Record<string, unknown> | null) ?? null,
    // Older gateways omit the field; never assume a check that is not stated.
    verification: body.verification === "ocr_corroborated" ? "ocr_corroborated" : "not_verified",
    vlm_passes: body.vlm_passes === 2 ? 2 : 1,
    provider: typeof body.provider === "string" ? body.provider : null,
    source_pages: typeof body.source_pages === "number" ? body.source_pages : null,
  };
}
