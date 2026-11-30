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
  it("explains the actual loopback proxy target instead of offering a nonfunctional URL setting", async () => {
    render(<App />);
    const fetch = stubFetch(VALID_RESULT);
    expect(screen.queryByLabelText("Gateway URL (local)")).toBeNull();

    fireEvent.click(screen.getByRole("tab", { name: "Tài liệu riêng tư" }));

    expect(screen.getByRole("note").textContent).toContain("127.0.0.1:8080");
    expect(screen.getByRole("note").textContent).toContain("GATEWAY_PROXY_TARGET");
    await analyzeWithFile();

    await waitFor(() => {
      expect(fetch).toHaveBeenCalledWith(
        "/api/private/analyze",
        expect.objectContaining({ method: "POST" }),
      );
    });
  });

  it("shows an error instead of crashing on a malformed gateway response", async () => {
    render(<App />);
    stubFetch({ ...VALID_RESULT, needs_review: "false" });
    fireEvent.click(screen.getByRole("tab", { name: "Tài liệu riêng tư" }));

    await analyzeWithFile();

    await waitFor(() => {
      expect(screen.getByRole("alert").textContent).toContain(
        "Gateway trả về dữ liệu không đúng định dạng",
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

function stubDemo(status: unknown, analyze: unknown, analyzeOk = true) {
  const fetch = vi.fn(async (url: string) =>
    url === "/v1/demo/status"
      ? ({ ok: true, json: async () => status } as Response)
      : ({ ok: analyzeOk, json: async () => analyze } as Response),
  );
  vi.stubGlobal("fetch", fetch);
  return fetch;
}

describe("public demo tab", () => {
  it("sends only a sample id to the same-origin demo endpoint, with no credentials", async () => {
    const fetch = stubDemo({ configured: true, ready: true }, { ...VALID_RESULT, verification: "not_verified" });
    render(<App />);

    await waitFor(() => expect(screen.getByText("GPU sẵn sàng.")).toBeTruthy());
    expect(screen.queryByLabelText("Edge API token (chỉ giữ trong bộ nhớ)")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Chạy trích xuất" }));

    await waitFor(() => expect(screen.getByText("Kết quả demo")).toBeTruthy());
    expect(screen.getByText("ABC")).toBeTruthy();
    const call = fetch.mock.calls.find(([url]) => url === "/v1/demo/analyze") as unknown as [string, RequestInit];
    expect(JSON.parse(String(call[1].body))).toEqual({ sample_id: "invoice-clean", verify: false });
    expect(JSON.stringify(call[1].headers)).not.toContain("authorization");
  });

  it("tells the visitor the GPU is starting", async () => {
    stubDemo({ configured: true, ready: false }, VALID_RESULT);
    render(<App />);
    await waitFor(() => expect(screen.getByText(/GPU đang khởi động/)).toBeTruthy());
  });

  it("explains rate limits in Vietnamese", async () => {
    stubDemo({ configured: true, ready: true }, { error: "rate_limited" }, false);
    render(<App />);
    await waitFor(() => expect(screen.getByText("GPU sẵn sàng.")).toBeTruthy());
    fireEvent.click(screen.getByRole("button", { name: "Chạy trích xuất" }));
    await waitFor(() => expect(screen.getByRole("alert").textContent).toContain("Đợi khoảng 1 phút"));
  });

  it("disables the run button when the demo is not configured", async () => {
    stubDemo({ configured: false, ready: false }, VALID_RESULT);
    render(<App />);
    await waitFor(() =>
      expect((screen.getByRole("button", { name: "Chạy trích xuất" }) as HTMLButtonElement).disabled).toBe(true),
    );
  });
});
