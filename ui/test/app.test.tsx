// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import App from "../src/App";

const VALID_RESULT = {
  model: "local-model",
  latency_ms: 12,
  needs_review: false,
  warnings: [],
  structured: { supplier_name: "ABC", total_amount: 1250000, currency: "VND" },
};

function setInput(label: string, value: string) {
  fireEvent.change(screen.getByLabelText(label), { target: { value } });
}

function stubFetch(payload: unknown, ok = true) {
  const fetch = vi.fn().mockResolvedValue({
    ok,
    json: async () => payload,
  } as Response);
  vi.stubGlobal("fetch", fetch);
  return fetch;
}

async function analyzeWithFile() {
  const file = new File([new Uint8Array([1, 2, 3])], "receipt.png", {
    type: "image/png",
  });
  Object.defineProperty(file, "arrayBuffer", {
    value: async () => new Uint8Array([1, 2, 3]).buffer,
  });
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

describe("App host trust enforcement", () => {
  it("refuses a remote edge URL before any request carries the bearer token", async () => {
    render(<App />);
    const fetch = stubFetch({ job_id: "j", status: "created", version: 1 });
    setInput("Edge URL (Worker)", "https://evil.example");

    fireEvent.click(screen.getByRole("button", { name: "Tạo job demo mẫu" }));

    await waitFor(() => {
      expect(screen.getByRole("alert").textContent).toContain("untrusted_edge_host");
    });
    expect(fetch).not.toHaveBeenCalled();
  });

  it("rejects a remote gateway setting before reading the private file", async () => {
    render(<App />);
    const fetch = stubFetch(VALID_RESULT);
    fireEvent.click(screen.getByRole("tab", { name: "Tài liệu riêng tư" }));
    setInput("Gateway URL (local)", "https://gateway.example");
    const file = new File([new Uint8Array([1, 2, 3])], "receipt.png", { type: "image/png" });
    const arrayBuffer = vi.fn();
    Object.defineProperty(file, "arrayBuffer", { value: arrayBuffer });
    fireEvent.change(screen.getByLabelText("Tệp ảnh (PNG, JPEG, WEBP)"), { target: { files: [file] } });
    fireEvent.click(screen.getByRole("button", { name: "Phân tích local" }));

    await waitFor(() => {
      expect(screen.getByRole("alert").textContent).toContain("gateway_must_be_local");
    });
    expect(screen.getByRole("note").textContent).toContain("không được tin cậy");
    expect(arrayBuffer).not.toHaveBeenCalled();
    expect(fetch).not.toHaveBeenCalled();
  });

  it("shows an error instead of crashing on a malformed gateway response", async () => {
    render(<App />);
    stubFetch({ ...VALID_RESULT, needs_review: "false" });
    fireEvent.click(screen.getByRole("tab", { name: "Tài liệu riêng tư" }));

    await analyzeWithFile();

    await waitFor(() => {
      expect(screen.getByRole("alert").textContent).toContain(
        "invalid_gateway_response",
      );
    });
    expect(screen.queryByText("Kết quả local")).toBeNull();
  });

  it("hides private result fields when switching to the demo tab", async () => {
    render(<App />);
    stubFetch(VALID_RESULT);
    fireEvent.click(screen.getByRole("tab", { name: "Tài liệu riêng tư" }));

    await analyzeWithFile();

    await waitFor(() => {
      expect(screen.getByText("Kết quả local")).toBeTruthy();
    });
    expect(screen.getByText("ABC")).toBeTruthy();
    expect(screen.getByText("1.250.000 VND")).toBeTruthy();

    fireEvent.click(screen.getByRole("tab", { name: "Demo mẫu" }));

    expect(screen.queryByText("Kết quả local")).toBeNull();
    expect(screen.queryByText("ABC")).toBeNull();
    expect(screen.queryByText("1.250.000 VND")).toBeNull();
  });
});
