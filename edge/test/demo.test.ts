import { env, applyD1Migrations } from "cloudflare:test";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import {
  DEMO_SAMPLES,
  demoAnalyze,
  demoDocumentJob,
  demoDocumentStart,
  demoModels,
  demoStatus,
} from "../src/demo";
import worker from "../src/index";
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

/** The wake-up /health probe comes first; tests care about the analyze call. */
function analyzeCall(spy: { mock: { calls: unknown[][] } }): [string, RequestInit] {
  const call = spy.mock.calls.find(([url]) => String(url).endsWith("/v1/analyze"));
  if (!call) throw new Error("no analyze call");
  return call as [string, RequestInit];
}

const HEALTH = () => new Response("{}", { status: 200 });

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
    const [url, init] = analyzeCall(fetchSpy);
    expect(url).toBe("https://gateway.example/v1/analyze");
    expect((init.headers as Record<string, string>).authorization).toBe("Bearer gateway-secret");
    const sent = JSON.parse(String(init.body)) as Record<string, unknown>;
    expect(sent).toMatchObject({
      task: "document_extraction",
      privacy_mode: "explicit_consent",
      schema_id: "receipt_v1",
      verify: true,
      image: { bytes: btoa(String.fromCharCode(...SAMPLE_BYTES)), mime: "image/png" },
      options: {},
    });
  });

  it("wakes the gateway with /health before posting the analysis", async () => {
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockImplementation(async () => new Response(JSON.stringify(GATEWAY_OK), { status: 200 }));
    await demoAnalyze(post({ sample_id: "receipt-05" }), demoEnv());
    expect(fetchSpy.mock.calls.map(([url]) => String(url))).toEqual([
      "https://gateway.example/health",
      "https://gateway.example/v1/analyze",
    ]);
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
      .mockResolvedValueOnce(HEALTH())
      .mockResolvedValueOnce(
        new Response(JSON.stringify({ error: "gpu_saturated", retry_after: 5 }), { status: 503 }),
      )
      .mockResolvedValueOnce(HEALTH())
      .mockResolvedValueOnce(new Response(JSON.stringify({ error: "unauthorized" }), { status: 401 }));

    const busy = await demoAnalyze(post({ sample_id: DEMO_SAMPLES[0].id }), demoEnv());
    expect(busy.status).toBe(503);
    expect(await busy.json()).toEqual({ error: "gpu_saturated", retry_after: 5 });

    const denied = await demoAnalyze(post({ sample_id: DEMO_SAMPLES[0].id }), demoEnv());
    expect(denied.status).toBe(502);
  });

  it("reports a gateway error when the upstream error body is not JSON", async () => {
    vi.spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(HEALTH())
      .mockResolvedValueOnce(new Response("<html>502</html>", { status: 502 }));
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

  it("accepts an uploaded PNG and forwards it without touching the sample assets", async () => {
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValue(new Response(JSON.stringify(GATEWAY_OK), { status: 200 }));
    const png = btoa(String.fromCharCode(0x89, 0x50, 0x4e, 0x47, 13, 10, 26, 10, 0, 0, 0, 13));

    const response = await demoAnalyze(
      post({ file: { data: png, name: "x.png" }, schema_id: "receipt_v1", verify: true }),
      demoEnv(),
    );

    expect(response.status).toBe(200);
    expect(await response.json()).toMatchObject({ sample_id: null });
    const sent = JSON.parse(String(analyzeCall(fetchSpy)[1].body));
    expect(sent.image).toEqual({ bytes: png, mime: "image/png" });
    expect(sent.schema_id).toBe("receipt_v1");
  });

  it("detects the real format instead of trusting the client", async () => {
    vi.spyOn(globalThis, "fetch");
    const text = btoa("hello world, not an image at all");
    const response = await demoAnalyze(post({ file: { data: text }, schema_id: "invoice_v1" }), demoEnv());
    expect(response.status).toBe(415);
    expect(await response.json()).toEqual({ error: "unsupported_file" });
  });

  it("accepts a PDF with a page number and rejects a bad page", async () => {
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValue(new Response(JSON.stringify({ ...GATEWAY_OK, source_pages: 3 }), { status: 200 }));
    const pdf = btoa("%PDF-1.7\n1 0 obj\n<<>>\nendobj\n");
    const ok = await demoAnalyze(post({ file: { data: pdf }, schema_id: "invoice_v1", pdf_page: 2 }), demoEnv());
    expect(ok.status).toBe(200);
    expect(await ok.json()).toMatchObject({ source_pages: 3 });
    const sent = JSON.parse(String(analyzeCall(fetchSpy)[1].body));
    expect(sent.image.mime).toBe("application/pdf");
    expect(sent.options.pdf_page).toBe(2);

    const bad = await demoAnalyze(post({ file: { data: pdf }, schema_id: "invoice_v1", pdf_page: 0 }), demoEnv());
    expect(bad.status).toBe(400);
  });

  it("rejects files over the size limit before any work", async () => {
    const fetchSpy = vi.spyOn(globalThis, "fetch");
    const huge = "iVBORw0KGgo" + "A".repeat(12 * 1024 * 1024);
    const response = await demoAnalyze(
      post({ file: { data: huge.slice(0, huge.length - (huge.length % 4)) }, schema_id: "invoice_v1" }),
      demoEnv(),
    );
    expect(response.status).toBe(413);
    expect(fetchSpy).not.toHaveBeenCalled();
  });

  it("lists the local model and only offers the API preset when configured", async () => {
    const without = (await demoModels(demoEnv()).json()) as { models: { id: string }[] };
    expect(without.models.map((model) => model.id)).toEqual(["local"]);

    const withApi = demoEnv({
      DEMO_API_BASE_URL: "https://api.example.com/v1",
      DEMO_API_KEY: "preset-secret",
      DEMO_API_MODEL: "gpt-x",
      DEMO_API_LABEL: "GPT X",
    });
    const text = await demoModels(withApi).text();
    expect(JSON.parse(text).models.map((model: { id: string }) => model.id)).toEqual(["local", "api"]);
    expect(text).not.toContain("preset-secret");
    expect(text).not.toContain("api.example.com");
  });

  it("runs the API preset with the owner's key and its own daily cap", async () => {
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockImplementation(async () => new Response(JSON.stringify(GATEWAY_OK), { status: 200 }));
    const configured = demoEnv({
      DEMO_API_BASE_URL: "https://api.example.com/v1",
      DEMO_API_KEY: "preset-secret",
      DEMO_API_MODEL: "gpt-x",
      DEMO_API_DAILY_LIMIT: "1",
    });
    const body = { sample_id: "receipt-05", model: { type: "preset", id: "api" } };

    const first = await demoAnalyze(post(body), configured);
    expect(first.status).toBe(200);
    const sent = JSON.parse(String(analyzeCall(fetchSpy)[1].body));
    expect(sent.options.remote).toEqual({
      base_url: "https://api.example.com/v1",
      model: "gpt-x",
      api_key: "preset-secret",
    });
    expect(JSON.stringify(await first.json())).not.toContain("preset-secret");

    const second = await demoAnalyze(post(body), configured);
    expect(second.status).toBe(429);
    expect(await second.json()).toEqual({ error: "api_daily_limit_reached" });
  });

  it("forwards a visitor's own endpoint and key without echoing them back", async () => {
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValue(new Response(JSON.stringify(GATEWAY_OK), { status: 200 }));
    const response = await demoAnalyze(
      post({
        sample_id: "receipt-05",
        model: { type: "custom", base_url: "https://api.openai.com/v1", model: "gpt-4o", api_key: "sk-mine" },
      }),
      demoEnv(),
    );
    expect(response.status).toBe(200);
    expect(await response.text()).not.toContain("sk-mine");
    const sent = JSON.parse(String(analyzeCall(fetchSpy)[1].body));
    expect(sent.options.remote.api_key).toBe("sk-mine");
  });

  it("rejects a malformed model choice and an unconfigured preset", async () => {
    vi.spyOn(globalThis, "fetch");
    const bad = await demoAnalyze(
      post({ sample_id: "receipt-05", model: { type: "custom", base_url: "", model: "x" } }),
      demoEnv(),
    );
    expect(bad.status).toBe(400);
    expect(await bad.json()).toEqual({ error: "invalid_model" });
    const missing = await demoAnalyze(
      post({ sample_id: "receipt-05", model: { type: "preset", id: "api" } }),
      demoEnv(),
    );
    expect(await missing.json()).toEqual({ error: "model_unavailable" });
  });

  describe("whole documents", () => {
    const pdf = btoa("%PDF-1.7\n1 0 obj\n<<>>\nendobj\n");
    const JOB = "0123456789abcdef0123456789abcdef";
    const doc = (body: unknown) =>
      new Request("https://demo.test/v1/demo/document", {
        method: "POST",
        headers: { "content-type": "application/json", "cf-connecting-ip": "203.0.113.7" },
        body: JSON.stringify(body),
      });

    it("starts a job with an OCR page cap and charges the scanned pages", async () => {
      const fetchSpy = vi.spyOn(globalThis, "fetch").mockImplementation(async (input) =>
        String(input).endsWith("/health")
          ? HEALTH()
          : new Response(
              JSON.stringify({ job_id: JOB, pages_total: 50, text_layer_pages: 45, ocr_pages: 5, estimated_seconds: 30 }),
              { status: 202 },
            ),
      );
      const response = await demoDocumentStart(doc({ file: { data: pdf }, page_from: 2 }), demoEnv());
      expect(response.status).toBe(202);
      expect(await response.json()).toMatchObject({ job_id: JOB, ocr_pages: 5 });
      const sent = JSON.parse(String((fetchSpy.mock.calls.find(([u]) => String(u).endsWith("/v1/documents")) as [string, RequestInit])[1].body));
      expect(sent).toMatchObject({ max_ocr_pages: 30, page_from: 2, file: { mime: "application/pdf" } });
      const usage = await env.DB.prepare("SELECT SUM(count) AS n FROM demo_usage WHERE day NOT LIKE 'rl|%'").first<{ n: number }>();
      expect(usage?.n).toBe(6); // one run plus five scanned pages
    });

    it("passes the page-cap refusal through", async () => {
      vi.spyOn(globalThis, "fetch").mockImplementation(async (input) =>
        String(input).endsWith("/health")
          ? HEALTH()
          : new Response(JSON.stringify({ error: "too_many_pages", ocr_pages: 90, max_ocr_pages: 30 }), { status: 413 }),
      );
      const response = await demoDocumentStart(doc({ file: { data: pdf } }), demoEnv());
      expect(response.status).toBe(413);
      expect(await response.json()).toEqual({ error: "too_many_pages", ocr_pages: 90, max_ocr_pages: 30 });
    });

    it("only accepts PDFs", async () => {
      vi.spyOn(globalThis, "fetch");
      const png = btoa(String.fromCharCode(0x89, 0x50, 0x4e, 0x47, 13, 10, 26, 10, 0, 0, 0, 13));
      const response = await demoDocumentStart(doc({ file: { data: png } }), demoEnv());
      expect(response.status).toBe(415);
    });

    it("cancels and refunds a job that would overrun the daily cap", async () => {
      const fetchSpy = vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
        if (String(input).endsWith("/health")) return HEALTH();
        if (init?.method === "DELETE") return new Response("{}", { status: 200 });
        return new Response(JSON.stringify({ job_id: JOB, ocr_pages: 5 }), { status: 202 });
      });
      const response = await demoDocumentStart(doc({ file: { data: pdf } }), demoEnv({ DEMO_DAILY_LIMIT: "3" }));
      expect(response.status).toBe(429);
      expect(await response.json()).toEqual({ error: "daily_limit_reached" });
      const del = fetchSpy.mock.calls.find(([, init]) => init?.method === "DELETE") as [string, RequestInit];
      expect(String(del[0])).toBe(`https://gateway.example/v1/documents/${JOB}`);
      expect((del[1].headers as Record<string, string>).authorization).toBe("Bearer gateway-secret");
      const usage = await env.DB.prepare("SELECT SUM(count) AS n FROM demo_usage WHERE day NOT LIKE 'rl|%'").first<{ n: number }>();
      expect(usage?.n).toBe(1); // only the start run; the pages were refunded
    });

    it("rate limits polling per ip and works without the limiter", async () => {
      const fetchSpy = vi.spyOn(globalThis, "fetch").mockResolvedValue(new Response("{}", { status: 200 }));
      const limiter = { limit: vi.fn().mockResolvedValue({ success: false }) } as unknown as RateLimit;
      const limited = await demoDocumentJob(
        new Request("https://demo.test/x"),
        demoEnv({ DEMO_POLL_LIMITER: limiter }),
        JOB,
        "progress",
      );
      expect(limited.status).toBe(429);
      expect(await limited.json()).toMatchObject({ error: "rate_limited" });
      expect(fetchSpy).not.toHaveBeenCalled();
      const free = await demoDocumentJob(new Request("https://demo.test/x"), demoEnv(), JOB, "progress");
      expect(free.status).toBe(200);
    });

    it("proxies progress and results for a valid job id only", async () => {
      const fetchSpy = vi
        .spyOn(globalThis, "fetch")
        .mockResolvedValue(new Response(JSON.stringify({ status: "running", pages_done: 3 }), { status: 200 }));
      const ok = await demoDocumentJob(new Request("https://demo.test/x"), demoEnv(), JOB, "progress");
      expect(await ok.json()).toMatchObject({ pages_done: 3 });
      expect(String(fetchSpy.mock.calls[0][0])).toBe(`https://gateway.example/v1/documents/${JOB}`);
      await demoDocumentJob(new Request("https://demo.test/x"), demoEnv(), JOB, "result");
      expect(String(fetchSpy.mock.calls[1][0])).toBe(`https://gateway.example/v1/documents/${JOB}/result`);

      const bad = await demoDocumentJob(new Request("https://demo.test/x"), demoEnv(), "../etc", "progress");
      expect(bad.status).toBe(404);
      expect(fetchSpy).toHaveBeenCalledTimes(2);
    });
  });

  it("limits each IP to six runs a minute even without the rate-limiting binding", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) =>
      String(input).endsWith("/health") ? HEALTH() : new Response(JSON.stringify(GATEWAY_OK), { status: 200 }),
    );
    const statuses: number[] = [];
    for (let run = 0; run < 8; run += 1) {
      statuses.push((await demoAnalyze(post({ sample_id: "receipt-05" }, "198.51.100.9"), demoEnv())).status);
    }
    expect(statuses).toEqual([200, 200, 200, 200, 200, 200, 429, 429]);
    // Another visitor is unaffected.
    expect((await demoAnalyze(post({ sample_id: "receipt-05" }, "198.51.100.10"), demoEnv())).status).toBe(200);
  });

  it("limits polling per IP to 120 a minute", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async () => new Response(JSON.stringify({ status: "running" }), { status: 200 }));
    const job = "0123456789abcdef0123456789abcdef";
    const codes = new Set<number>();
    for (let i = 0; i < 125; i += 1) {
      codes.add((await demoDocumentJob(new Request("https://demo.test/x", { headers: { "cf-connecting-ip": "198.51.100.20" } }), demoEnv(), job, "progress")).status);
    }
    expect([...codes].sort()).toEqual([200, 429]);
  });

  it("internal endpoint requires valid X-Internal-Token and enforces dedicated daily quota", async () => {
    const pngBase64 = btoa("\x89PNG\r\n\x1a\n" + "a".repeat(32));
    const unauth = await worker.fetch(
      new Request("https://demo.test/v1/internal/analyze", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ file: { data: pngBase64 }, schema_id: "invoice_v1" }),
      }),
      { ...env, DEMO_GATEWAY_URL: "https://gw.test", DEMO_GATEWAY_TOKEN: "gw-tok", INTERNAL_SERVICE_TOKEN: "sec-123" } as unknown as Env,
    );
    expect(unauth.status).toBe(401);

    const fetchSpy = vi.spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(new Response(JSON.stringify({ ok: true }), { status: 200 }))
      .mockResolvedValueOnce(
        new Response(
          JSON.stringify({
            model: "gemma4:e4b",
            provider: "modal",
            latency_ms: 420,
            needs_review: false,
            warnings: [],
            structured: { total: "100000" },
            verification: { passed: true },
          }),
          { status: 200 },
        ),
      );
    const ok = await worker.fetch(
      new Request("https://demo.test/v1/internal/analyze", {
        method: "POST",
        headers: { "content-type": "application/json", "x-internal-token": "sec-123" },
        body: JSON.stringify({ file: { data: pngBase64 }, schema_id: "invoice_v1" }),
      }),
      {
        ...env,
        DEMO_GATEWAY_URL: "https://gw.test",
        DEMO_GATEWAY_TOKEN: "gw-tok",
        INTERNAL_SERVICE_TOKEN: "sec-123",
        INTERNAL_DAILY_LIMIT: "1",
      } as unknown as Env,
    );
    expect(ok.status).toBe(200);
    expect((await ok.json()) as Record<string, unknown>).toMatchObject({ structured: { total: "100000" } });
    expect(fetchSpy).toHaveBeenCalledTimes(2);

    const over = await worker.fetch(
      new Request("https://demo.test/v1/internal/analyze", {
        method: "POST",
        headers: { "content-type": "application/json", "x-internal-token": "sec-123" },
        body: JSON.stringify({ file: { data: pngBase64 }, schema_id: "invoice_v1" }),
      }),
      {
        ...env,
        DEMO_GATEWAY_URL: "https://gw.test",
        DEMO_GATEWAY_TOKEN: "gw-tok",
        INTERNAL_SERVICE_TOKEN: "sec-123",
        INTERNAL_DAILY_LIMIT: "1",
      } as unknown as Env,
    );
    expect(over.status).toBe(429);
  });
});
