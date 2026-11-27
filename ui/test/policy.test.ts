import { describe, expect, it } from "vitest";
import {
  SAMPLE_IMAGES,
  isSampleImageId,
  privateUploadAllowed,
  demoJobAllowed,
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
