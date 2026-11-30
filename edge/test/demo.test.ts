import { env, applyD1Migrations } from "cloudflare:test";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { DEMO_SAMPLES, demoAnalyze, demoStatus } from "../src/demo";
import type { Env } from "../src/types";

const SAMPLE_BYTES = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 1, 2, 3]);

beforeAll(async () => {
  await applyD1Migrations(env.DB, env.TEST_MIGRATIONS ?? []);
});

beforeEach(async () => {
  await env.DB.prepare("DELETE FROM demo_usage").run();
});

afterEach(() => {
  vi.restoreAllMocks();
});

function demoEnv(overrides: Partial<Env> = {}): Env {
  const assetPaths: string[] = [];
  const assets = {
    fetch: async (request: Request) => {
      assetPaths.push(new URL(request.url).pathname);
      return new Response(SAMPLE_BYTES);
    },
    connect: () => {
      throw new Error("unused");
    },
  } as unknown as Fetcher;
  return {
    ...env,
    ASSETS: assets,
    DEMO_GATEWAY_URL: "https://gateway.example/",
    DEMO_GATEWAY_TOKEN: "gateway-secret",
    ...overrides,
  };
}

function post(body: unknown, ip = "203.0.113.7"): Request {
  return new Request("https://demo.test/v1/demo/analyze", {
    method: "POST",
    headers: { "content-type": "application/json", "cf-connecting-ip": ip },
    body: JSON.stringify(body),
  });
}

const GATEWAY_OK = {
  request_id: "x",
  provider: "ollama",
  model: "gemma4:e4b",
  latency_ms: 8123,
  needs_review: false,
  warnings: [],
  structured: { supplier_name: "A", total_amount: 1000 },
  verification: "not_verified",
  raw_text: "must not be forwarded",
};

describe("public demo", () => {
  it("forwards a known sample to the gateway with the server-side token", async () => {
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValue(new Response(JSON.stringify(GATEWAY_OK), { status: 200 }));

    const response = await demoAnalyze(post({ sample_id: "receipt-05", verify: true }), demoEnv());

    expect(response.status).toBe(200);
    const body = (await response.json()) as Record<string, unknown>;
    expect(body).toMatchObject({ sample_id: "receipt-05", model: "gemma4:e4b", latency_ms: 8123, vlm_passes: 1 });
    expect(body).not.toHaveProperty("raw_text");
    const [url, init] = fetchSpy.mock.calls[0] as [string, RequestInit];
    expect(url).toBe("https://gateway.example/v1/analyze");
    expect((init.headers as Record<string, string>).authorization).toBe("Bearer gateway-secret");
    const sent = JSON.parse(String(init.body)) as Record<string, unknown>;
    expect(sent).toMatchObject({
      task: "document_extraction",
      privacy_mode: "explicit_consent",
      schema_id: "receipt_v1",
      verify: true,
      image: { bytes: Array.from(SAMPLE_BYTES), mime: "image/png" },
    });
  });

  it("rejects ids outside the sample list without calling the gateway", async () => {
    const fetchSpy = vi.spyOn(globalThis, "fetch");
    const response = await demoAnalyze(post({ sample_id: "../secret.png" }), demoEnv());
    expect(response.status).toBe(400);
    expect(await response.json()).toEqual({ error: "unknown_sample" });
    expect(fetchSpy).not.toHaveBeenCalled();
  });

  it("is unavailable until the gateway url and token are configured", async () => {
    const response = await demoAnalyze(
      post({ sample_id: DEMO_SAMPLES[0].id }),
      demoEnv({ DEMO_GATEWAY_TOKEN: undefined }),
    );
    expect(response.status).toBe(503);
    expect(await response.json()).toEqual({ error: "demo_unavailable" });
  });

  it("enforces the per-ip rate limit", async () => {
    const fetchSpy = vi.spyOn(globalThis, "fetch");
    const limiter = { limit: vi.fn().mockResolvedValue({ success: false }) } as unknown as RateLimit;
    const response = await demoAnalyze(
      post({ sample_id: DEMO_SAMPLES[0].id }),
      demoEnv({ DEMO_RATE_LIMITER: limiter }),
    );
    expect(response.status).toBe(429);
    expect(fetchSpy).not.toHaveBeenCalled();
  });

  it("stops at the daily budget", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(
      async () => new Response(JSON.stringify(GATEWAY_OK), { status: 200 }),
    );
    const capped = demoEnv({ DEMO_DAILY_LIMIT: "2" });
    const statuses: number[] = [];
    for (let run = 0; run < 3; run += 1) {
      statuses.push((await demoAnalyze(post({ sample_id: DEMO_SAMPLES[0].id }), capped)).status);
    }
    expect(statuses).toEqual([200, 200, 429]);
  });

  it("passes gateway error codes through but hides auth failures", async () => {
    vi.spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(
        new Response(JSON.stringify({ error: "gpu_saturated", retry_after: 5 }), { status: 503 }),
      )
      .mockResolvedValueOnce(new Response(JSON.stringify({ error: "unauthorized" }), { status: 401 }));

    const busy = await demoAnalyze(post({ sample_id: DEMO_SAMPLES[0].id }), demoEnv());
    expect(busy.status).toBe(503);
    expect(await busy.json()).toEqual({ error: "gpu_saturated", retry_after: 5 });

    const denied = await demoAnalyze(post({ sample_id: DEMO_SAMPLES[0].id }), demoEnv());
    expect(denied.status).toBe(502);
  });

  it("reports a gateway error when the upstream error body is not JSON", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(new Response("<html>502</html>", { status: 502 }));
    const response = await demoAnalyze(post({ sample_id: DEMO_SAMPLES[0].id }), demoEnv());
    expect(response.status).toBe(502);
    expect(await response.json()).toEqual({ error: "gateway_error" });
  });

  it("status reports readiness from the gateway health check", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(new Response("{}", { status: 200 }));
    const ready = await demoStatus(demoEnv());
    expect(await ready.json()).toEqual({ ready: true, configured: true });

    vi.spyOn(globalThis, "fetch").mockRejectedValueOnce(new DOMException("t", "TimeoutError"));
    const booting = await demoStatus(demoEnv());
    expect(await booting.json()).toEqual({ ready: false, configured: true });
  });
});
