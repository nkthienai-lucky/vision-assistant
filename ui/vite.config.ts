import react from "@vitejs/plugin-react";
import { defineConfig, type Plugin } from "vite";
import type { IncomingMessage, ServerResponse } from "node:http";
import { isIPv4, isIPv6 } from "node:net";
import { Agent } from "undici";

/**
 * Must outlast the gateway's worst case (idle-model eviction + OCR 120 s +
 * VLM 420 s). Node's fetch otherwise gives up after 300 s and the UI would
 * report an unreachable gateway that is still working.
 */
const UPSTREAM_TIMEOUT_MS = 660_000;
const upstreamAgent = new Agent({
  headersTimeout: UPSTREAM_TIMEOUT_MS,
  bodyTimeout: UPSTREAM_TIMEOUT_MS,
});

function isTimeout(error: unknown): boolean {
  if (!(error instanceof Error)) return false;
  const code = (error as { code?: string }).code ?? "";
  const cause = (error as { cause?: { code?: string; name?: string } }).cause;
  return (
    error.name === "TimeoutError" ||
    /TIMEOUT/.test(code) ||
    /TIMEOUT/.test(cause?.code ?? "") ||
    cause?.name === "HeadersTimeoutError" ||
    cause?.name === "BodyTimeoutError"
  );
}

export function createPrivateGatewayHandler(
  target: string,
  token: string | undefined,
  fetcher: typeof fetch = fetch,
): (req: IncomingMessage, res: ServerResponse) => void {
  let targetUrl: URL;
  try {
    targetUrl = new URL(target);
  } catch {
    throw new Error("GATEWAY_PROXY_TARGET must be a loopback URL");
  }
  const hostname = targetUrl.hostname.replace(/^\[|\]$/g, "");
  const isLoopbackHost =
    hostname === "localhost" ||
    (isIPv4(hostname) && hostname.split(".")[0] === "127") ||
    (isIPv6(hostname) && hostname === "::1");
  if (!isLoopbackHost || !["http:", "https:"].includes(targetUrl.protocol)) {
    throw new Error("GATEWAY_PROXY_TARGET must be a loopback URL");
  }
  return (req, res) => {
    if (req.method !== "POST" || req.url !== "/analyze") {
      res.statusCode = 404;
      res.end("not found");
      return;
    }
    const headers = new Headers();
    if (typeof req.headers["content-type"] === "string") {
      headers.set("content-type", req.headers["content-type"]);
    }
    if (token) headers.set("authorization", `Bearer ${token}`);
    fetcher(new URL("/v1/analyze", targetUrl), {
      method: "POST",
      headers,
      body: req as unknown as BodyInit,
      duplex: "half",
      dispatcher: upstreamAgent,
    } as RequestInit & { duplex: "half"; dispatcher: Agent })
      .then(async (upstream) => {
        res.statusCode = upstream.status;
        upstream.headers.forEach((value, name) => {
          if (name !== "transfer-encoding" && name !== "content-encoding") {
            res.setHeader(name, value);
          }
        });
        res.end(Buffer.from(await upstream.arrayBuffer()));
      })
      .catch((error: unknown) => {
        const timedOut = isTimeout(error);
        res.statusCode = timedOut ? 504 : 502;
        res.end(JSON.stringify({ error: timedOut ? "gateway_timeout" : "gateway_unreachable" }));
      });
  };
}

export function privateGatewayProxy(): Plugin {
  return {
    name: "private-gateway-proxy",
    configureServer(server) {
      const token = process.env.GATEWAY_AUTH_TOKEN?.trim();
      const target = process.env.GATEWAY_PROXY_TARGET ?? "http://127.0.0.1:8080";
      const handler = createPrivateGatewayHandler(target, token);
      server.middlewares.use("/api/private", handler);
    },
  };
}

export default defineConfig({
  plugins: [react(), privateGatewayProxy()],
  server: { host: "127.0.0.1", strictPort: true },
  build: { outDir: "dist", emptyOutDir: true },
});
