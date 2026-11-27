import { env, SELF, applyD1Migrations } from "cloudflare:test";
import { beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { insertJob, transition } from "../src/jobs";

const AUTH = { authorization: "Bearer test-edge-token", "content-type": "application/json" };

beforeAll(async () => {
  await applyD1Migrations(env.DB, env.TEST_MIGRATIONS ?? []);
});

beforeEach(async () => {
  await env.DB.prepare("DELETE FROM jobs").run();
  vi.restoreAllMocks();
});

function api(path: string, init: RequestInit = {}): Promise<Response> {
  return SELF.fetch(`https://edge.test${path}`, {
    ...init,
    headers: { ...AUTH, ...(init.headers as Record<string, string> | undefined) },
  });
}

describe("D1 job state transitions", () => {
  it("stale version cannot transition job state", async () => {
    await insertJob(env.DB, {
      job_id: "job-1",
      status: "created",
      version: 0,
      idempotency_key: "idem-1",
      privacy_mode: "local_strict",
      demo: 0,
      artifact_uri: null,
      model: null,
      provider: null,
      result_uri: null,
      created_at: "2026-11-27T00:00:00.000Z",
      updated_at: "2026-11-27T00:00:00.000Z",
    });

    const ok = await transition(env.DB, "job-1", 0, "queued");
    const stale = await transition(env.DB, "job-1", 0, "running");
    const row = await env.DB.prepare("SELECT status, version FROM jobs WHERE job_id = ?")
      .bind("job-1")
      .first<{ status: string; version: number }>();

    expect(ok).toBe(true);
    expect(stale).toBe(false);
    expect(row).toEqual({ status: "queued", version: 1 });
  });
});

describe("edge health and auth", () => {
  it("health is public", async () => {
    const response = await SELF.fetch("https://edge.test/v1/health");
    expect(response.status).toBe(200);
    expect(await response.json()).toEqual({ status: "ok" });
  });

  it("jobs and uploads require a bearer token", async () => {
    const jobs = await SELF.fetch("https://edge.test/v1/jobs/job-1");
    const uploads = await SELF.fetch("https://edge.test/v1/uploads", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ privacy_mode: "explicit_consent", content_type: "image/png", size_bytes: 10 }),
    });
    expect(jobs.status).toBe(401);
    expect(uploads.status).toBe(401);
  });

  it("rejects a wrong token of equal length", async () => {
    const response = await SELF.fetch("https://edge.test/v1/providers", {
      headers: { authorization: "Bearer test-edge-tokeN" },
    });
    expect(response.status).toBe(401);
  });

  it("lists providers for the sample demo", async () => {
    const response = await api("/v1/providers");
    expect(response.status).toBe(200);
    expect(await response.json()).toEqual({
      providers: ["modal", "ollama", "llama_cpp"],
      demo_provider: "modal",
      demo_ready: false,
    });
  });
});

describe("presigned uploads", () => {
  it("refuses uploads for metadata-only cloud jobs", async () => {
    const response = await api("/v1/uploads", {
      method: "POST",
      body: JSON.stringify({ privacy_mode: "metadata_only_cloud", content_type: "image/png", size_bytes: 10 }),
    });

    expect(response.status).toBe(403);
    expect(await response.json()).toEqual({ error: "upload_forbidden_by_privacy_policy" });
  });

  it("returns an upload_id that is not a job id", async () => {
    const response = await api("/v1/uploads", {
      method: "POST",
      body: JSON.stringify({ privacy_mode: "explicit_consent", content_type: "image/png", size_bytes: 1024 }),
    });
    const body = (await response.json()) as {
      upload_id: string;
      upload_url: string;
      artifact_uri: string;
      expires_in: number;
    };

    expect(response.status).toBe(201);
    expect(body.upload_id).toMatch(/^[0-9a-f-]{36}$/);
    expect(body).not.toHaveProperty("job_id");
    expect(body.artifact_uri).toBe(`r2://vision-assistant-uploads/tenant/owner/${body.upload_id}/upload`);
    expect(body.expires_in).toBeLessThanOrEqual(900);
    const url = new URL(body.upload_url);
    expect(url.host).toBe("local-account.r2.cloudflarestorage.com");
    expect(url.searchParams.get("X-Amz-Expires")).toBe("300");
    expect(url.searchParams.get("X-Amz-SignedHeaders")).toBe("content-type;host");
    expect(url.searchParams.get("X-Amz-Signature")).toMatch(/^[0-9a-f]{64}$/);
    expect(url.pathname).toBe(`/vision-assistant-uploads/tenant/owner/${body.upload_id}/upload`);
  });

  it("rejects non-image content types", async () => {
    const response = await api("/v1/uploads", {
      method: "POST",
      body: JSON.stringify({ privacy_mode: "explicit_consent", content_type: "text/html", size_bytes: 10 }),
    });
    expect(response.status).toBe(415);
  });
});

describe("job creation", () => {
  it("queues a consented cloud job with ids only", async () => {
    const key = "tenant/owner/abc/upload";
    await env.UPLOADS.put(key, new Uint8Array([1, 2, 3]).buffer, { httpMetadata: { contentType: "image/png" } });
    const send = vi.spyOn(env.JOB_QUEUE, "send");

    const response = await api("/v1/jobs", {
      method: "POST",
      headers: { "idempotency-key": "idem-cloud-1" },
      body: JSON.stringify({
        privacy_mode: "explicit_consent",
        artifact_uri: "r2://vision-assistant-uploads/tenant/owner/abc/upload",
      }),
    });
    const body = (await response.json()) as { job_id: string; status: string };

    expect(response.status).toBe(202);
    expect(body.status).toBe("queued");
    expect(send).toHaveBeenCalledTimes(1);
    const message = send.mock.calls[0][0] as unknown as Record<string, unknown>;
    expect(Object.keys(message).sort()).toEqual(["artifact_uri", "attempt_id", "job_id", "policy_version"]);
    expect(message.job_id).toBe(body.job_id);
  });

  it("never queues or stores bytes for metadata-only jobs", async () => {
    const send = vi.spyOn(env.JOB_QUEUE, "send");
    const response = await api("/v1/jobs", {
      method: "POST",
      headers: { "idempotency-key": "idem-meta-1" },
      body: JSON.stringify({ privacy_mode: "metadata_only_cloud" }),
    });
    const body = (await response.json()) as { job_id: string };

    expect(response.status).toBe(202);
    expect(send).not.toHaveBeenCalled();
    const row = await env.DB.prepare("SELECT artifact_uri FROM jobs WHERE job_id = ?")
      .bind(body.job_id)
      .first<{ artifact_uri: string | null }>();
    expect(row?.artifact_uri).toBeNull();
  });

  it("forbids content upload for local_strict", async () => {
    const response = await api("/v1/jobs", {
      method: "POST",
      headers: { "idempotency-key": "idem-local-1" },
      body: JSON.stringify({
        privacy_mode: "local_strict",
        artifact_uri: "r2://vision-assistant-uploads/tenant/owner/abc/upload",
      }),
    });
    expect(response.status).toBe(403);
  });

  it("returns the same job for a repeated idempotency key", async () => {
    const make = () =>
      api("/v1/jobs", {
        method: "POST",
        headers: { "idempotency-key": "idem-repeat-1" },
        body: JSON.stringify({ privacy_mode: "metadata_only_cloud" }),
      });
    const first = (await (await make()).json()) as { job_id: string };
    const second = (await (await make()).json()) as { job_id: string };

    expect(second.job_id).toBe(first.job_id);
    const count = await env.DB.prepare("SELECT COUNT(*) AS total FROM jobs").first<{ total: number }>();
    expect(count?.total).toBe(1);
  });

  it("rejects a demo job without sample-only consent", async () => {
    const response = await api("/v1/jobs", {
      method: "POST",
      headers: { "idempotency-key": "idem-demo-1" },
      body: JSON.stringify({ privacy_mode: "metadata_only_cloud", demo: true }),
    });
    expect(response.status).toBe(400);
  });

  it("rejects cloud jobs that have no artifact", async () => {
    for (const [privacy_mode, key] of [
      ["cloud_assisted", "idem-cloud-no-artifact"],
      ["explicit_consent", "idem-consent-no-artifact"],
    ] as const) {
      const response = await api("/v1/jobs", {
        method: "POST",
        headers: { "idempotency-key": key },
        body: JSON.stringify({ privacy_mode }),
      });

      expect(response.status).toBe(400);
      expect(await response.json()).toEqual({ error: "upload_required" });
      const count = await env.DB.prepare("SELECT COUNT(*) AS total FROM jobs").first<{ total: number }>();
      expect(count?.total).toBe(0);
    }
  });

  it("keeps sample-only demo jobs without an artifact", async () => {
    const response = await api("/v1/jobs", {
      method: "POST",
      headers: { "idempotency-key": "idem-demo-no-artifact" },
      body: JSON.stringify({ privacy_mode: "explicit_consent", demo: true, sample_only: true }),
    });

    expect(response.status).toBe(202);
    expect((await response.json() as { status: string }).status).toBe("created");
  });

  it("requires an idempotency key", async () => {
    const response = await api("/v1/jobs", {
      method: "POST",
      body: JSON.stringify({ privacy_mode: "metadata_only_cloud" }),
    });
    expect(response.status).toBe(400);
    expect(await response.json()).toEqual({ error: "idempotency_key_required" });
  });

  it("rejects a foreign bucket in artifact_uri", async () => {
    const key = "tenant/owner/foreign-bucket/upload";
    await env.UPLOADS.put(key, new Uint8Array([1, 2, 3]).buffer, {
      httpMetadata: { contentType: "image/png" },
    });
    const send = vi.spyOn(env.JOB_QUEUE, "send");
    const response = await api("/v1/jobs", {
      method: "POST",
      headers: { "idempotency-key": "idem-foreign-bucket" },
      body: JSON.stringify({
        privacy_mode: "explicit_consent",
        artifact_uri: `r2://foreign-bucket/${key}`,
      }),
    });

    expect(response.status).toBe(400);
    expect(await response.json()).toEqual({ error: "invalid_artifact_uri" });
    expect(send).not.toHaveBeenCalled();
    const count = await env.DB.prepare("SELECT COUNT(*) AS total FROM jobs").first<{ total: number }>();
    expect(count?.total).toBe(0);
  });

  it("reports job status by id", async () => {
    const created = (await (
      await api("/v1/jobs", {
        method: "POST",
        headers: { "idempotency-key": "idem-status-1" },
        body: JSON.stringify({ privacy_mode: "metadata_only_cloud" }),
      })
    ).json()) as { job_id: string };

    const response = await api(`/v1/jobs/${created.job_id}`);
    const body = (await response.json()) as { status: string; privacy_mode: string };
    expect(response.status).toBe(200);
    expect(body.status).toBe("created");
    expect(body.privacy_mode).toBe("metadata_only_cloud");
  });
});

describe("CORS", () => {
  it("echoes only the configured origin", async () => {
    const allowed = await SELF.fetch("https://edge.test/v1/health", {
      headers: { origin: "http://localhost:5173" },
    });
    const blocked = await SELF.fetch("https://edge.test/v1/health", {
      headers: { origin: "https://evil.example" },
    });
    expect(allowed.headers.get("access-control-allow-origin")).toBe("http://localhost:5173");
    expect(blocked.headers.get("access-control-allow-origin")).toBeNull();
  });
});

describe("dispatch honesty", () => {
  it("marks a job created without a queue message as created, not queued", async () => {
    const response = await api("/v1/jobs", {
      method: "POST",
      headers: { "idempotency-key": "idem-created-1" },
      body: JSON.stringify({ privacy_mode: "metadata_only_cloud" }),
    });
    const body = (await response.json()) as { job_id: string; status: string };

    expect(response.status).toBe(202);
    expect(body.status).toBe("created");
    const row = await env.DB.prepare("SELECT status FROM jobs WHERE job_id = ?")
      .bind(body.job_id)
      .first<{ status: string }>();
    expect(row?.status).toBe("created");
  });

  it("does not advertise a ready demo until a consumer exists", async () => {
    const response = await api("/v1/providers");
    const body = (await response.json()) as Record<string, unknown>;

    expect(body.demo_provider).toBe("modal");
    expect(body.demo_ready).toBe(false);
  });

  it("removes the job when the queue rejects the message", async () => {
    const key = "tenant/owner/queuefail/upload";
    await env.UPLOADS.put(key, new Uint8Array([1, 2, 3]).buffer, {
      httpMetadata: { contentType: "image/png" },
    });
    const send = vi.spyOn(env.JOB_QUEUE, "send").mockRejectedValueOnce(new Error("queue down"));

    const response = await api("/v1/jobs", {
      method: "POST",
      headers: { "idempotency-key": "idem-queue-fail" },
      body: JSON.stringify({
        privacy_mode: "explicit_consent",
        artifact_uri: "r2://vision-assistant-uploads/tenant/owner/queuefail/upload",
      }),
    });

    expect(response.status).toBe(503);
    expect(await response.json()).toEqual({ error: "queue_unavailable" });
    const count = await env.DB.prepare("SELECT COUNT(*) AS total FROM jobs").first<{ total: number }>();
    expect(count?.total).toBe(0);

    send.mockRestore();
    const retry = await api("/v1/jobs", {
      method: "POST",
      headers: { "idempotency-key": "idem-queue-fail" },
      body: JSON.stringify({
        privacy_mode: "explicit_consent",
        artifact_uri: "r2://vision-assistant-uploads/tenant/owner/queuefail/upload",
      }),
    });
    expect(retry.status).toBe(202);
  });
});
