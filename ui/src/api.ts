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
  job_id: string;
  upload_url: string;
  artifact_uri: string;
  expires_in: number;
  headers: Record<string, string>;
}

export class EdgeClient {
  constructor(
    private readonly baseUrl: string,
    private readonly token: string,
  ) {}

  private headers(extra: Record<string, string> = {}): Record<string, string> {
    return { authorization: `Bearer ${this.token}`, ...extra };
  }

  async providers(): Promise<{ providers: string[]; demo_provider: string }> {
    return this.request("/v1/providers");
  }

  async createUpload(
    privacyMode: PrivacyMode,
    contentType: string,
    sizeBytes: number,
  ): Promise<UploadTicket> {
    if (!privateUploadAllowed(privacyMode)) {
      throw new Error("Chế độ riêng tư này không cho phép tải lên.");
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
    const response = await fetch(`${this.baseUrl}${path}`, {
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
