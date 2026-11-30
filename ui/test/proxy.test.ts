import { describe, expect, it, vi } from "vitest";
import { createPrivateGatewayHandler } from "../vite.config";
import { EventEmitter } from "node:events";
import type { IncomingMessage, ServerResponse } from "node:http";

function invokeProxy(method: string, path: string, token?: string) {
  const fetcher = vi.fn().mockResolvedValue(new Response("{\"ok\":true}", {
    status: 200,
    headers: { "content-type": "application/json" },
  }));
  const handler = createPrivateGatewayHandler("http://127.0.0.1:8080", token, fetcher);
  const req = Object.assign(new EventEmitter(), {
    method,
    url: path,
    headers: { "content-type": "application/json", authorization: "Bearer browser-token" },
  }) as IncomingMessage;
  const responseBody: Buffer[] = [];
  const res = Object.assign(new EventEmitter(), {
    statusCode: 200,
    headers: {} as Record<string, string>,
    setHeader(name: string, value: string) { this.headers[name] = value; },
    end(chunk?: Buffer | string) { if (chunk) responseBody.push(Buffer.from(chunk)); (this as unknown as EventEmitter).emit("finish"); },
  }) as unknown as ServerResponse;
  handler(req, res);
  return { fetcher, res, responseBody, req };
}

describe("private gateway dev proxy", () => {
  it("only accepts loopback upstream targets", () => {
    expect(() => createPrivateGatewayHandler("https://gateway.example", undefined)).toThrow(/loopback/);
    expect(() => createPrivateGatewayHandler("http://192.168.1.1:8080", undefined)).toThrow(/loopback/);
  });

  it("injects server token and does not forward a browser-supplied authorization header", async () => {
    const { fetcher, res, responseBody } = invokeProxy("POST", "/analyze", "server-secret");
    await vi.waitFor(() => expect(fetcher).toHaveBeenCalledOnce());
    const init = fetcher.mock.calls[0][1] as RequestInit;
    expect(fetcher.mock.calls[0][0]).toBeInstanceOf(URL);
    expect(new Headers(init.headers).get("authorization")).toBe("Bearer server-secret");
    expect(new Headers(init.headers).get("authorization")).not.toBe("Bearer browser-token");
    await vi.waitFor(() => expect(responseBody.length).toBe(1));
    expect(Buffer.concat(responseBody).toString()).toBe('{"ok":true}');
  });

  it("rejects non-POST and non-analyze paths", () => {
    const { fetcher, res } = invokeProxy("GET", "/health");
    expect(fetcher).not.toHaveBeenCalled();
    expect(res.statusCode).toBe(404);
  });
});

describe("private gateway dev proxy timeouts", () => {
  it("waits longer than the gateway's worst case and reports a timeout as such", async () => {
    const timeout = Object.assign(new Error("headers timeout"), { name: "TimeoutError" });
    const fetcher = vi.fn().mockRejectedValue(timeout);
    const handler = createPrivateGatewayHandler("http://127.0.0.1:8080", undefined, fetcher);
    const body: Buffer[] = [];
    const req = Object.assign(new EventEmitter(), {
      method: "POST",
      url: "/analyze",
      headers: { "content-type": "application/json" },
    }) as IncomingMessage;
    const res = Object.assign(new EventEmitter(), {
      statusCode: 200,
      setHeader() {},
      end(chunk?: Buffer | string) { if (chunk) body.push(Buffer.from(chunk)); },
    }) as unknown as ServerResponse;
    handler(req, res);
    await vi.waitFor(() => expect(body.length).toBe(1));
    expect(res.statusCode).toBe(504);
    expect(Buffer.concat(body).toString()).toContain("gateway_timeout");
    const init = fetcher.mock.calls[0][1] as RequestInit & { dispatcher?: unknown };
    expect(init.dispatcher).toBeDefined();
  });
});
