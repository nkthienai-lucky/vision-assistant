import type { PrivacyMode } from "./types";

export type { PrivacyMode } from "./types";

export interface UploadRequest {
  contentType: string;
}

export interface CreateJobInput {
  privacyMode: PrivacyMode;
  upload: UploadRequest | null;
  demo?: boolean;
}

export interface JobPolicy {
  uploadRequired: boolean;
  allowedCloudContent: boolean;
  demo: boolean;
}

export function createJob(input: CreateJobInput): JobPolicy {
  const allowedCloudContent =
    input.privacyMode === "cloud_assisted" ||
    input.privacyMode === "explicit_consent";

  return {
    uploadRequired: allowedCloudContent && input.upload !== null,
    allowedCloudContent,
    demo: input.demo === true,
  };
}

export function canUpload(privacyMode: PrivacyMode): boolean {
  return privacyMode === "cloud_assisted" || privacyMode === "explicit_consent";
}
