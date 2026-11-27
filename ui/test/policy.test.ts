import { describe, expect, it } from "vitest";
import {
  SAMPLE_IMAGES,
  buildPrivateAnalyzeRequest,
  demoJobAllowed,
  edgeContentAllowed,
  isSampleImageId,
  joinUrl,
  privateUploadAllowed,
  checkEdgeTrust,
  checkGatewayTrust,
  parseGatewayResult,
} from "../src/api";

describe("sample image allowlist", () => {
  it("accepts a listed sample id", () => {
    expect(isSampleImageId(SAMPLE_IMAGES[0].id)).toBe(true);
  });

  it("rejects paths, urls and unknown ids", () => {
    expect(isSampleImageId("../etc/passwd")).toBe(false);
    expect(isSampleImageId("https://evil.example/a.png")).toBe(false);
    expect(isSampleImageId("receipt-sample-99")).toBe(false);
    expect(isSampleImageId("")).toBe(false);
  });
});

describe("private tab privacy", () => {
  it("allows local modes only", () => {
    expect(privateUploadAllowed("local_strict")).toBe(true);
    expect(privateUploadAllowed("metadata_only_cloud")).toBe(true);
    expect(privateUploadAllowed("cloud_assisted")).toBe(false);
    expect(privateUploadAllowed("explicit_consent")).toBe(false);
  });
});

describe("demo tab consent", () => {
  it("requires explicit consent and a sample id", () => {
    expect(demoJobAllowed("explicit_consent", SAMPLE_IMAGES[0].id)).toBe(true);
    expect(demoJobAllowed("local_strict", SAMPLE_IMAGES[0].id)).toBe(false);
    expect(demoJobAllowed("explicit_consent", "not-a-sample")).toBe(false);
  });
});

describe("url join", () => {
  it("joins absolute bases without doubling the slash", () => {
    expect(joinUrl("http://localhost:8080", "/v1/health")).toBe("http://localhost:8080/v1/health");
    expect(joinUrl("http://localhost:8080/", "/v1/health")).toBe("http://localhost:8080/v1/health");
    expect(joinUrl("http://localhost:8080///", "/v1/health")).toBe("http://localhost:8080/v1/health");
  });

  it("keeps a same-origin base relative", () => {
    expect(joinUrl("/", "/v1/health")).toBe("/v1/health");
    expect(joinUrl("", "/v1/health")).toBe("/v1/health");
  });
});

const PAGE_URL = "http://localhost:5173/";

describe("credential host allowlist", () => {
  it("accepts a same-origin relative edge URL", () => {
    expect(checkEdgeTrust("/", PAGE_URL)).toMatchObject({
      allowed: true,
      url: "http://localhost:5173",
    });
  });

  it("accepts an explicit loopback edge URL", () => {
    expect(checkEdgeTrust("http://127.0.0.1:8787", PAGE_URL).allowed).toBe(true);
    expect(checkEdgeTrust("http://localhost:8787", PAGE_URL).allowed).toBe(true);
    expect(checkEdgeTrust("http://[::1]:8787", PAGE_URL).allowed).toBe(true);
  });

  it("rejects a foreign edge URL so the bearer token is not sent", () => {
    expect(checkEdgeTrust("https://evil.example", PAGE_URL)).toMatchObject({
      allowed: false,
      reason: "untrusted_edge_host",
    });
  });

  it("rejects a hostname that merely looks like a loopback", () => {
    expect(checkEdgeTrust("http://127.0.0.1.evil.example", PAGE_URL).allowed).toBe(false);
    expect(checkEdgeTrust("http://localhost.evil.example", PAGE_URL).allowed).toBe(false);
  });

  it("rejects a foreign base with userinfo spoofing the host", () => {
    expect(checkEdgeTrust("http://localhost:5173@evil.example", PAGE_URL).allowed).toBe(false);
  });

  it("rejects a same-origin base with embedded credentials", () => {
    expect(checkEdgeTrust("http://attacker@localhost:5173", PAGE_URL).allowed).toBe(false);
  });

  it("rejects an absolute URL with an unparseable host", () => {
    expect(checkEdgeTrust("https://", PAGE_URL).allowed).toBe(false);
  });

  it("rejects protocol-relative URLs that resolve to a foreign origin", () => {
    expect(checkEdgeTrust("//evil.example", PAGE_URL)).toMatchObject({
      allowed: false,
      reason: "protocol_relative_url",
    });
    expect(checkEdgeTrust("/\\evil.example", PAGE_URL).allowed).toBe(false);
  });
});

describe("private gateway host allowlist", () => {
  it("accepts loopback gateway URLs", () => {
    expect(checkGatewayTrust("http://127.0.0.1:8080").allowed).toBe(true);
    expect(checkGatewayTrust("http://localhost:8080").allowed).toBe(true);
    expect(checkGatewayTrust("http://[::1]:8080").allowed).toBe(true);
  });

  it("rejects a remote gateway URL that would break the local-only promise", () => {
    expect(checkGatewayTrust("https://gateway.example")).toMatchObject({
      allowed: false,
      reason: "gateway_must_be_local",
    });
  });

  it("rejects a relative gateway URL instead of guessing an origin", () => {
    expect(checkGatewayTrust("/gateway").allowed).toBe(false);
  });
});

describe("privacy routing", () => {
  it("sends only consented modes to the edge upload endpoint", () => {
    expect(edgeContentAllowed("explicit_consent")).toBe(true);
    expect(edgeContentAllowed("cloud_assisted")).toBe(true);
    expect(edgeContentAllowed("local_strict")).toBe(false);
    expect(edgeContentAllowed("metadata_only_cloud")).toBe(false);
  });

  it("builds a local request that never leaves the machine", () => {
    const request = buildPrivateAnalyzeRequest({
      bytes: [1, 2, 3],
      mime: "image/png",
      prompt: "Trích xuất",
      schemaId: "invoice_v1",
      requestId: "req-1",
    });

    expect(request.privacy_mode).toBe("local_strict");
    expect(request.task).toBe("document_extraction");
    expect(request.image).toEqual({ bytes: [1, 2, 3], mime: "image/png" });
    expect(request.schema_id).toBe("invoice_v1");
  });
});


describe("gateway response validation", () => {
  const valid = {
    model: "local-model",
    latency_ms: 12,
    needs_review: false,
    warnings: [],
    structured: { total_amount: 1250000 },
  };

  it("rejects a malformed payload before render", () => {
    expect(() => parseGatewayResult({ ...valid, needs_review: "false" })).toThrow(
      "invalid_gateway_response",
    );
    expect(() => parseGatewayResult(null)).toThrow("invalid_gateway_response");
    expect(() => parseGatewayResult({ ...valid, warnings: "none" })).toThrow(
      "invalid_gateway_response",
    );
  });

  it("defaults missing optional fields", () => {
    expect(parseGatewayResult({ model: "m", latency_ms: 0, needs_review: true })).toEqual({
      model: "m",
      latency_ms: 0,
      needs_review: true,
      warnings: [],
      structured: null,
    });
  });
});
