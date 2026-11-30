// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import App from "../src/App";
import { privateFlowSupported } from "../src/api";

const VALID_RESULT = {
  model: "local-model",
  latency_ms: 12,
  needs_review: false,
  warnings: [],
  structured: { supplier_name: "ABC" },
};

function selectPrivateFile(file: File) {
  fireEvent.click(screen.getByRole("tab", { name: "Tài liệu riêng tư" }));
  fireEvent.change(screen.getByLabelText("Tệp ảnh (PNG, JPEG, WEBP)"), {
    target: { files: [file] },
  });
  fireEvent.click(screen.getByRole("button", { name: "Phân tích local" }));
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("private analysis flow", () => {
  it("rejects oversized images before reading bytes or sending a request", async () => {
    const file = new File([new Uint8Array(25 * 1024 * 1024 + 1)], "large.png", { type: "image/png" });
    const arrayBuffer = vi.fn();
    Object.defineProperty(file, "arrayBuffer", { value: arrayBuffer });
    const fetch = vi.fn();
    vi.stubGlobal("fetch", fetch);
    render(<App />);

    selectPrivateFile(file);

    await waitFor(() => expect(screen.getByRole("alert").textContent).toContain("25 MiB"));
    expect(arrayBuffer).not.toHaveBeenCalled();
    expect(fetch).not.toHaveBeenCalled();
  });

  it("sends private requests through same-origin dev proxy without a browser bearer token", async () => {
    const fetch = vi.fn().mockResolvedValue({
      ok: true,
      json: async () => VALID_RESULT,
    } as Response);
    vi.stubGlobal("fetch", fetch);
    render(<App />);
    const file = new File([new Uint8Array([1, 2, 3])], "receipt.png", {
      type: "image/png",
    });
    Object.defineProperty(file, "arrayBuffer", {
      value: async () => new Uint8Array([1, 2, 3]).buffer,
    });

    selectPrivateFile(file);

    await waitFor(() => expect(screen.getByText("Kết quả local")).toBeTruthy());
    expect(fetch).toHaveBeenCalledWith(
      "/api/private/analyze",
      expect.objectContaining({ method: "POST" }),
    );
    expect(fetch.mock.calls[0][1].headers).not.toHaveProperty("authorization");
  });

  it("marks private analysis unsupported when no dev proxy is available", () => {
    expect(privateFlowSupported(false)).toBe(false);
    expect(privateFlowSupported(true)).toBe(true);
  });
});
