import react from "@vitejs/plugin-react";
import { defineConfig, type Plugin } from "vite";
import type { IncomingMessage, ServerResponse } from "node:http";
import { isIPv4, isIPv6 } from "node:net";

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
    } as RequestInit & { duplex: "half" })
      .then(async (upstream) => {
        res.statusCode = upstream.status;
        upstream.headers.forEach((value, name) => {
          if (name !== "transfer-encoding" && name !== "content-encoding") {
            res.setHeader(name, value);
          }
        });
        res.end(Buffer.from(await upstream.arrayBuffer()));
      })
      .catch(() => {
        res.statusCode = 502;
        res.end(JSON.stringify({ error: "gateway_unreachable" }));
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
