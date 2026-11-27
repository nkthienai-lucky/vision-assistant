import { describe, expect, it } from "vitest";
import {
  SAMPLE_IMAGES,
  buildPrivateAnalyzeRequest,
  demoJobAllowed,
  edgeContentAllowed,
  isSampleImageId,
  joinUrl,
  privateUploadAllowed,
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
