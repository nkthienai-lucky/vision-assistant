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

/** Calls to the private proxy only; the demo tab's GPU status probe is ignored. */
function privateCalls(fetch: { mock: { calls: any[][] } }): any[][] {
  return fetch.mock.calls.filter(([url]) => url === "/api/private/analyze");
}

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
    expect(privateCalls(fetch)).toHaveLength(0);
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
    expect(privateCalls(fetch)[0][1].headers).not.toHaveProperty("authorization");
  });

  it("marks private analysis unsupported when no dev proxy is available", () => {
    expect(privateFlowSupported(false)).toBe(false);
    expect(privateFlowSupported(true)).toBe(true);
  });
});

function stubGateway(payload: unknown, ok = true, status = 200) {
  const fetch = vi.fn().mockResolvedValue({
    ok,
    status,
    json: async () => payload,
  } as Response);
  vi.stubGlobal("fetch", fetch);
  return fetch;
}

function pngFile(name = "doc.png") {
  const file = new File([new Uint8Array([1, 2, 3])], name, { type: "image/png" });
  Object.defineProperty(file, "arrayBuffer", {
    value: async () => new Uint8Array([1, 2, 3]).buffer,
  });
  return file;
}

function sentBody(fetch: ReturnType<typeof vi.fn>) {
  return JSON.parse(privateCalls(fetch)[0][1].body as string);
}

describe("private analysis options", () => {
  it("sends the receipt schema when the document type is a receipt", async () => {
    const fetch = stubGateway(VALID_RESULT);
    render(<App />);
    fireEvent.click(screen.getByRole("tab", { name: "Tài liệu riêng tư" }));
    fireEvent.change(screen.getByLabelText("Loại chứng từ"), { target: { value: "receipt_v1" } });
    selectPrivateFile(pngFile());

    await waitFor(() => expect(privateCalls(fetch).length).toBeGreaterThan(0));
    expect(sentBody(fetch).schema_id).toBe("receipt_v1");
    // OCR corroboration is the default (fast first read + safety net).
    expect(sentBody(fetch).verify).toBe(true);
  });

  it("requests OCR verification by default", async () => {
    const fetch = stubGateway({ ...VALID_RESULT, verification: "ocr_corroborated" });
    render(<App />);
    fireEvent.click(screen.getByRole("tab", { name: "Tài liệu riêng tư" }));
    selectPrivateFile(pngFile());

    await waitFor(() => expect(screen.getByText("Đã đối chiếu OCR")).toBeTruthy());
    expect(sentBody(fetch).schema_id).toBe("invoice_v1");
    expect(sentBody(fetch).verify).toBe(true);
  });

  it("can turn OCR verification off", async () => {
    const fetch = stubGateway(VALID_RESULT);
    render(<App />);
    fireEvent.click(screen.getByRole("tab", { name: "Tài liệu riêng tư" }));
    fireEvent.click(screen.getByLabelText(/Đối chiếu OCR/));
    selectPrivateFile(pngFile());

    await waitFor(() => expect(privateCalls(fetch).length).toBeGreaterThan(0));
    expect(sentBody(fetch).verify).toBe(false);
  });

  it("says when a flagged answer was re-read", async () => {
    stubGateway({ ...VALID_RESULT, verification: "ocr_corroborated", vlm_passes: 2 });
    render(<App />);
    fireEvent.click(screen.getByRole("tab", { name: "Tài liệu riêng tư" }));
    selectPrivateFile(pngFile());

    await waitFor(() => expect(screen.getByText(/đã đọc lại kỹ/)).toBeTruthy());
  });

  it("does not claim a check that did not happen", async () => {
    stubGateway({ ...VALID_RESULT, verification: "not_verified" });
    render(<App />);
    selectPrivateFile(pngFile());
    await waitFor(() => expect(screen.getByText("Chưa đối chiếu OCR")).toBeTruthy());
    expect(screen.queryByText("Đã kiểm tra")).toBeNull();
  });

  it("names the flagged fields in Vietnamese", async () => {
    stubGateway({
      ...VALID_RESULT,
      needs_review: true,
      verification: "ocr_corroborated",
      warnings: ["total_amount not corroborated by OCR text", "invalid issue_date"],
    });
    render(<App />);
    selectPrivateFile(pngFile());
    await waitFor(() => expect(screen.getByText("Cần kiểm tra")).toBeTruthy());
    expect(screen.getByText(/Tổng tiền: không khớp với OCR/)).toBeTruthy();
    expect(screen.getByText(/Ngày: giá trị không hợp lệ/)).toBeTruthy();
  });

  it("explains gateway errors in Vietnamese", async () => {
    stubGateway({ error: "gpu_saturated", retry_after: 5 }, false, 503);
    render(<App />);
    selectPrivateFile(pngFile());
    await waitFor(() => expect(screen.getByRole("alert").textContent).toContain("GPU đang bận"));
  });
});

describe("private analysis usability", () => {
  it("rejects a non-image file before sending anything", async () => {
    const fetch = stubGateway(VALID_RESULT);
    render(<App />);
    selectPrivateFile(new File(["# notes"], "README.md", { type: "text/markdown" }));
    await waitFor(() =>
      expect(screen.getByRole("alert").textContent).toContain("Chỉ nhận ảnh PNG, JPEG hoặc WEBP"),
    );
    expect(privateCalls(fetch)).toHaveLength(0);
  });

  it("tells the user analysis is running and may take a while", async () => {
    let resolve: (value: Response) => void = () => {};
    const fetch = vi.fn().mockReturnValue(new Promise<Response>((r) => { resolve = r; }));
    vi.stubGlobal("fetch", fetch);
    render(<App />);
    selectPrivateFile(pngFile());
    await waitFor(() => expect(screen.getByRole("status").textContent).toContain("Đang phân tích"));
    resolve({ ok: true, status: 200, json: async () => VALID_RESULT } as Response);
    await waitFor(() => expect(screen.getByText("Kết quả local")).toBeTruthy());
  });

  it("keeps cloud edge settings out of the private tab", () => {
    render(<App />);
    fireEvent.click(screen.getByRole("tab", { name: "Tài liệu riêng tư" }));
    expect(screen.queryByLabelText("Edge URL (Worker)")).toBeNull();
    fireEvent.click(screen.getByRole("tab", { name: "Demo mẫu" }));
    // The public demo needs no edge settings at all.
    expect(screen.queryByLabelText("Edge URL (Worker)")).toBeNull();
    expect(screen.getByLabelText("Ảnh mẫu")).toBeTruthy();
  });

  it("shows latency in seconds", async () => {
    stubGateway({ ...VALID_RESULT, latency_ms: 8292 });
    render(<App />);
    selectPrivateFile(pngFile());
    await waitFor(() => expect(screen.getByText("8,3 giây")).toBeTruthy());
  });
});

describe("hosted model consent", () => {
  it("stays local_strict unless the visitor consents", async () => {
    const fetch = vi.fn().mockResolvedValue({ ok: true, json: async () => VALID_RESULT } as Response);
    vi.stubGlobal("fetch", fetch);
    render(<App />);
    fireEvent.click(screen.getByRole("tab", { name: "Tài liệu riêng tư" }));
    const file = new File([new Uint8Array([1, 2, 3])], "a.png", { type: "image/png" });
    Object.defineProperty(file, "arrayBuffer", { value: async () => new Uint8Array([1, 2, 3]).buffer });
    selectPrivateFile(file);
    await waitFor(() => expect(privateCalls(fetch).length).toBe(1));
    expect(JSON.parse(privateCalls(fetch)[0][1].body as string).privacy_mode).toBe("local_strict");

    fireEvent.click(screen.getByLabelText(/Cho phép gửi ảnh tới model API/));
    fireEvent.click(screen.getByRole("button", { name: "Phân tích local" }));
    await waitFor(() => expect(privateCalls(fetch).length).toBe(2));
    expect(JSON.parse(privateCalls(fetch)[1][1].body as string).privacy_mode).toBe("cloud_assisted");
  });

  it("explains a policy refusal from a gateway with a hosted model", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue({ ok: false, json: async () => ({ error: "policy_denied" }) } as Response),
    );
    render(<App />);
    fireEvent.click(screen.getByRole("tab", { name: "Tài liệu riêng tư" }));
    const file = new File([new Uint8Array([1, 2, 3])], "a.png", { type: "image/png" });
    Object.defineProperty(file, "arrayBuffer", { value: async () => new Uint8Array([1, 2, 3]).buffer });
    selectPrivateFile(file);
    await waitFor(() => expect(screen.getByRole("alert").textContent).toContain("model API bên ngoài"));
  });
});
