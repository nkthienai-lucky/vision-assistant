import type { Env } from "./types";

const MAX_TTL_SECONDS = 15 * 60;
const encoder = new TextEncoder();

function hex(bytes: ArrayBuffer): string {
  return Array.from(new Uint8Array(bytes), (byte) => byte.toString(16).padStart(2, "0")).join("");
}

function encode(value: string): string {
  return encodeURIComponent(value).replace(/[!'()*]/g, (character) =>
    `%${character.charCodeAt(0).toString(16).toUpperCase()}`,
  );
}

async function hmac(key: BufferSource, message: string): Promise<ArrayBuffer> {
  const cryptoKey = await crypto.subtle.importKey(
    "raw",
    key,
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"],
  );
  return crypto.subtle.sign("HMAC", cryptoKey, encoder.encode(message));
}

export async function presignPut(
  env: Env,
  objectKey: string,
  contentType: string,
  ttlSeconds = 300,
  now = new Date(),
): Promise<string> {
  const ttl = Math.min(Math.max(Math.floor(ttlSeconds), 1), MAX_TTL_SECONDS);
  const date = now.toISOString().replace(/[:-]|\.\d{3}/g, "");
  const day = date.slice(0, 8);
  const region = "auto";
  const service = "s3";
  const scope = `${day}/${region}/${service}/aws4_request`;
  const host = `${env.R2_ACCOUNT_ID}.r2.cloudflarestorage.com`;
  const path = `/${encode(env.R2_BUCKET_NAME)}/${objectKey.split("/").map(encode).join("/")}`;
  const parameters: Array<[string, string]> = [
    ["X-Amz-Algorithm", "AWS4-HMAC-SHA256"],
    ["X-Amz-Credential", `${env.R2_ACCESS_KEY_ID}/${scope}`],
    ["X-Amz-Date", date],
    ["X-Amz-Expires", String(ttl)],
    ["X-Amz-SignedHeaders", "content-type;host"],
  ];
  const query = parameters
    .map(([key, value]) => [encode(key), encode(value)] as const)
    .sort(([left], [right]) => left.localeCompare(right))
    .map(([key, value]) => `${key}=${value}`)
    .join("&");
  const canonicalRequest = [
    "PUT",
    path,
    query,
    `content-type:${contentType.trim()}\nhost:${host}\n`,
    "content-type;host",
    "UNSIGNED-PAYLOAD",
  ].join("\n");
  const requestHash = hex(await crypto.subtle.digest("SHA-256", encoder.encode(canonicalRequest)));
  const stringToSign = `AWS4-HMAC-SHA256\n${date}\n${scope}\n${requestHash}`;
  const dateKey = await hmac(encoder.encode(`AWS4${env.R2_SECRET_ACCESS_KEY}`), day);
  const regionKey = await hmac(dateKey, region);
  const serviceKey = await hmac(regionKey, service);
  const signingKey = await hmac(serviceKey, "aws4_request");
  const signature = hex(await hmac(signingKey, stringToSign));

  return `https://${host}${path}?${query}&X-Amz-Signature=${signature}`;
}

export function createUploadKey(jobId: string): string {
  return `tenant/owner/${jobId}/upload`;
}
