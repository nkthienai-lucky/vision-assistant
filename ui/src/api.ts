export interface SampleImage {
  id: string;
  label: string;
  /** Static asset path shipped with the demo; never a user upload. */
  src: string;
}

/** Demo tab may only send these non-sensitive samples. */
export const SAMPLE_IMAGES: SampleImage[] = [
  { id: "receipt-sample-01", label: "Hoá đơn mẫu 01", src: "/samples/receipt-01.png" },
  { id: "receipt-sample-02", label: "Hoá đơn mẫu 02", src: "/samples/receipt-02.png" },
  { id: "receipt-sample-03", label: "Hoá đơn mẫu 03", src: "/samples/receipt-03.png" },
  { id: "receipt-sample-04", label: "Hoá đơn mẫu 04", src: "/samples/receipt-04.png" },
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

/** Private documents may only be sent to a loopback gateway. */
export function checkGatewayTrust(baseUrl: string): EdgeTrust {
  const base = baseUrl.trim();
  const parsed = parseUrl(base);
  if (!parsed) {
    return { allowed: false, url: base, reason: "invalid_gateway_url" };
  }
  if (parsed.username || parsed.password) {
    return { allowed: false, url: base, reason: "url_with_credentials" };
  }
  if (!isLoopbackUrl(parsed)) {
    return { allowed: false, url: base, reason: "gateway_must_be_local" };
  }
  return { allowed: true, url: parsed.origin, reason: "loopback_gateway" };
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

export interface PrivateAnalyzeInput {
  bytes: number[];
  mime: string;
  prompt: string;
  schemaId?: string;
  requestId: string;
}

/** The private tab talks to the local gateway only; it never leaves the machine. */
export function buildPrivateAnalyzeRequest(input: PrivateAnalyzeInput): Record<string, unknown> {
  return {
    request_id: input.requestId,
    task: "document_extraction",
    privacy_mode: "local_strict",
    image: { bytes: input.bytes, mime: input.mime },
    prompt: input.prompt,
    schema_id: input.schemaId,
  };
}

export function isSampleImageId(id: string): boolean {
  return SAMPLE_IMAGES.some((sample) => sample.id === id);
}

/** The private tab never requests cloud content egress. */
export function privateUploadAllowed(mode: PrivacyMode): boolean {
  return mode === "local_strict" || mode === "metadata_only_cloud";
}

/** The demo tab is sample-only and needs explicit consent for the GPU demo. */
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
  constructor(private readonly baseUrl: string) {}

  /**
   * Runs a private document locally and returns a validated response. The
   * gateway is checked at call time so a later edit to the URL input cannot
   * leak document bytes to a remote host.
   */
  async analyze(
    input: PrivateAnalyzeInput,
  ): Promise<{ model: string; latency_ms: number; needs_review: boolean; warnings: string[]; structured: Record<string, unknown> | null }> {
    const trust = checkGatewayTrust(this.baseUrl);
    if (!trust.allowed) {
      throw new Error(trust.reason);
    }
    let response: Response;
    try {
      response = await fetch(joinUrl(trust.url, "/v1/analyze"), {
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
): { model: string; latency_ms: number; needs_review: boolean; warnings: string[]; structured: Record<string, unknown> | null } {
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
  };
}
