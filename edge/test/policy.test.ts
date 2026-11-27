import { describe, expect, it } from "vitest";
import { createJob } from "../src/policy";

describe("job privacy policy", () => {
  it("metadata-only cloud job requires no upload and forbids cloud content", () => {
    const job = createJob({
      privacyMode: "metadata_only_cloud",
      upload: null,
    });

    expect(job.uploadRequired).toBe(false);
    expect(job.allowedCloudContent).toBe(false);
  });

  it("requires explicit upload consent before cloud content can be sent", () => {
    const job = createJob({
      privacyMode: "local_strict",
      upload: { contentType: "image/png" },
    });

    expect(job.uploadRequired).toBe(false);
    expect(job.allowedCloudContent).toBe(false);
  });

  it("marks a sample-only demo for cloud upload", () => {
    const job = createJob({
      privacyMode: "explicit_consent",
      upload: { contentType: "image/png" },
      demo: true,
    });

    expect(job.uploadRequired).toBe(true);
    expect(job.allowedCloudContent).toBe(true);
    expect(job.demo).toBe(true);
  });
});
