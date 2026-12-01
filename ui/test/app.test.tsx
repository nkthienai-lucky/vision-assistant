// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import App from "../src/App";

const RESULT = {
  model: "gemma4:e4b",
  provider: "ollama",
  latency_ms: 8123,
  needs_review: false,
  warnings: [],
  verification: "ocr_corroborated",
  vlm_passes: 1,
  structured: {
    document_type: "invoice_vn",
    supplier_name: "ABC",
    total_amount: 1250000,
    currency: "VND",
    tax_id: "0101234567",
    issue_date: "2026-05-14",
  },
};

interface Routes {
  status?: unknown;
  models?: unknown;
  analyze?: unknown;
  analyzeOk?: boolean;
  private?: unknown;
  privateOk?: boolean;
  docStart?: unknown;
  docOk?: boolean;
  docProgress?: unknown;
}

const JOB = "0123456789abcdef0123456789abcdef";
const DOC_START = { job_id: JOB, pages_total: 3, text_layer_pages: 2, ocr_pages: 1, estimated_seconds: 6 };
const DOC_DONE = {
  status: "done",
  pages_total: 3,
  pages_done: 3,
  text_layer_pages: 2,
  ocr_pages: 1,
  ocr_done: 1,
  failed_pages: 0,
  elapsed_ms: 4200,
};
const DOC_PAGES = [
  { page: 1, source: "text_layer", text: "Trang một có chữ Hoá đơn", chars: 20 },
  { page: 2, source: "ocr", text: "Trang hai quét ra Tổng cộng", chars: 22 },
  { page: 3, source: "text_layer", text: "Trang ba", chars: 7 },
];

function stub(routes: Routes = {}) {
  const fetch = vi.fn(async (url: string) => {
    const reply = (ok: boolean, body: unknown) => ({ ok, status: ok ? 200 : 400, json: async () => body }) as Response;
    if (url === "/v1/demo/status") return reply(true, routes.status ?? { configured: true, ready: true });
    if (url === "/v1/demo/models") {
      return reply(
        true,
        routes.models ?? {
          models: [{ id: "local", kind: "local", label: "Gemma 4 E4B + GLM-OCR", detail: "GPU" }],
          custom_allowed: true,
        },
      );
    }
    if (url === "/v1/demo/document") {
      return reply(routes.docOk ?? true, routes.docStart ?? DOC_START);
    }
    if (url.startsWith("/v1/demo/document/") && url.endsWith("/result")) {
      return reply(true, { progress: DOC_DONE, pages: DOC_PAGES });
    }
    if (url.startsWith("/v1/demo/document/")) return reply(true, routes.docProgress ?? DOC_DONE);
    if (url === "/v1/demo/analyze") return reply(routes.analyzeOk ?? true, routes.analyze ?? RESULT);
    if (url === "/api/private/analyze") return reply(routes.privateOk ?? true, routes.private ?? RESULT);
    throw new Error(`unexpected ${url}`);
  });
  vi.stubGlobal("fetch", fetch);
  return fetch;
}

function body(fetch: ReturnType<typeof stub>, url: string): Record<string, any> {
  const call = fetch.mock.calls.find(([target]) => target === url) as unknown as [string, RequestInit];
  return JSON.parse(String(call[1].body));
}

const png = (name = "doc.png", size = 3) =>
  new File([new Uint8Array(size).fill(1)], name, { type: "image/png" });

function chooseFile(file: File) {
  fireEvent.click(screen.getByRole("button", { name: "Tải tệp lên" }));
  fireEvent.change(screen.getByLabelText("Chọn tệp"), { target: { files: [file] } });
}

async function ready() {
  await waitFor(() => expect(screen.getByText("GPU sẵn sàng")).toBeTruthy());
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("sample flow", () => {
  it("sends a sample id and the model choice, with no credentials", async () => {
    const fetch = stub();
    render(<App />);
    await ready();

    fireEvent.click(screen.getByRole("button", { name: "Trích xuất" }));

    await waitFor(() => expect(screen.getByText("Đã đối chiếu OCR")).toBeTruthy());
    expect(body(fetch, "/v1/demo/analyze")).toEqual({
      verify: true,
      sample_id: "invoice-clean",
      model: { type: "preset", id: "local" },
    });
    const call = fetch.mock.calls.find(([url]) => url === "/v1/demo/analyze") as unknown as [string, RequestInit];
    expect(JSON.stringify(call[1].headers)).not.toContain("authorization");
    expect(screen.getByText("ABC")).toBeTruthy();
    expect(screen.getByText("1.250.000 VND")).toBeTruthy();
    expect(screen.getByText("14/05/2026")).toBeTruthy();
  });

  it("needs no consent for a sample on the built-in GPU model", async () => {
    stub();
    render(<App />);
    await ready();
    expect(screen.queryByRole("checkbox", { name: /Tôi đồng ý/ })).toBeNull();
    expect((screen.getByRole("button", { name: "Trích xuất" }) as HTMLButtonElement).disabled).toBe(false);
  });

  it("tells the visitor the GPU is starting", async () => {
    stub({ status: { configured: true, ready: false } });
    render(<App />);
    await waitFor(() => expect(screen.getByText("GPU đang khởi động")).toBeTruthy());
  });

  it("explains rate limits in Vietnamese", async () => {
    stub({ analyze: { error: "rate_limited" }, analyzeOk: false });
    render(<App />);
    await ready();
    fireEvent.click(screen.getByRole("button", { name: "Trích xuất" }));
    await waitFor(() => expect(screen.getByRole("alert").textContent).toContain("Đợi khoảng 1 phút"));
  });

  it("disables running when the demo is not configured", async () => {
    stub({ status: { configured: false, ready: false } });
    render(<App />);
    await waitFor(() => expect(screen.getByText("Chưa cấu hình GPU")).toBeTruthy());
    expect((screen.getByRole("button", { name: "Trích xuất" }) as HTMLButtonElement).disabled).toBe(true);
  });

  it("flags the fields that need review", async () => {
    stub({
      analyze: {
        ...RESULT,
        needs_review: true,
        warnings: ["total_amount not corroborated by OCR text"],
      },
    });
    render(<App />);
    await ready();
    fireEvent.click(screen.getByRole("button", { name: "Trích xuất" }));
    await waitFor(() => expect(screen.getByText("Cần kiểm tra")).toBeTruthy());
    expect(screen.getByText(/Tổng tiền: không khớp với OCR/)).toBeTruthy();
    expect(screen.getByText("⚠ cần kiểm tra")).toBeTruthy();
  });

  it("shows the JSON and says when a flagged answer was re-read", async () => {
    stub({ analyze: { ...RESULT, vlm_passes: 2 } });
    render(<App />);
    await ready();
    fireEvent.click(screen.getByRole("button", { name: "Trích xuất" }));
    await waitFor(() => expect(screen.getByText(/Đã đọc lại kỹ/)).toBeTruthy());
    fireEvent.click(screen.getByRole("tab", { name: "JSON" }));
    expect(screen.getByLabelText("Kết quả JSON").textContent).toContain('"supplier_name": "ABC"');
  });

  it("can turn OCR verification off", async () => {
    const fetch = stub();
    render(<App />);
    await ready();
    fireEvent.click(screen.getByRole("switch", { name: /Đối chiếu OCR/ }));
    fireEvent.click(screen.getByRole("button", { name: "Trích xuất" }));
    await waitFor(() => expect(fetch.mock.calls.some(([url]) => url === "/v1/demo/analyze")).toBe(true));
    expect(body(fetch, "/v1/demo/analyze").verify).toBe(false);
  });
});

describe("upload flow", () => {
  it("requires consent, then sends the file as base64 with its document type", async () => {
    const fetch = stub();
    render(<App />);
    await ready();
    chooseFile(png("hoadon.png"));

    const run = screen.getByRole("button", { name: "Trích xuất" }) as HTMLButtonElement;
    await waitFor(() => expect(screen.getByText("hoadon.png")).toBeTruthy());
    await waitFor(() => expect(screen.queryByText(/Đang xử lý tệp/)).toBeNull());
    expect(run.disabled).toBe(true);
    fireEvent.click(screen.getByRole("button", { name: "Biên lai / phiếu" }));
    fireEvent.click(screen.getByRole("checkbox", { name: /Tôi đồng ý/ }));
    expect(run.disabled).toBe(false);
    fireEvent.click(run);

    await waitFor(() => expect(screen.getByText("ABC")).toBeTruthy());
    const sent = body(fetch, "/v1/demo/analyze");
    expect(sent.sample_id).toBeUndefined();
    expect(sent.schema_id).toBe("receipt_v1");
    expect(sent.file.data).toBe(btoa(String.fromCharCode(1, 1, 1)));
    expect(sent.file.mime).toBeUndefined();
  });

  it("rejects an unsupported file type before uploading", async () => {
    const fetch = stub();
    render(<App />);
    await ready();
    chooseFile(new File(["hello"], "notes.txt", { type: "text/plain" }));
    await waitFor(() => expect(screen.getByRole("alert").textContent).toContain("PNG, JPEG, WEBP hoặc tệp PDF"));
    expect(fetch.mock.calls.some(([url]) => url === "/v1/demo/analyze")).toBe(false);
  });

  it("rejects a file over 8 MB", async () => {
    stub();
    render(<App />);
    await ready();
    chooseFile(png("big.png", 8 * 1024 * 1024 + 1));
    await waitFor(() => expect(screen.getByRole("alert").textContent).toContain("8 MB"));
  });

  it("asks for a PDF page and sends it", async () => {
    const fetch = stub({ analyze: { ...RESULT, source_pages: 3 } });
    render(<App />);
    await ready();
    chooseFile(new File(["%PDF-1.7"], "scan.pdf", { type: "application/pdf" }));
    const page = (await screen.findByLabelText(/Trang cần đọc/)) as HTMLInputElement;
    fireEvent.change(page, { target: { value: "2" } });
    await waitFor(() => expect(screen.queryByText(/Đang xử lý tệp/)).toBeNull());
    fireEvent.click(screen.getByRole("checkbox", { name: /Tôi đồng ý/ }));
    fireEvent.click(screen.getByRole("button", { name: "Trích xuất" }));

    await waitFor(() => expect(screen.getByText("3 trang")).toBeTruthy());
    expect(body(fetch, "/v1/demo/analyze").pdf_page).toBe(2);
  });
});

describe("whole-document reading", () => {
  async function openPdf(fetch: ReturnType<typeof stub>) {
    void fetch;
    await ready();
    chooseFile(new File(["%PDF-1.7"], "sach.pdf", { type: "application/pdf" }));
    await waitFor(() => expect(screen.queryByText(/Đang xử lý tệp/)).toBeNull());
    fireEvent.click(screen.getByRole("button", { name: "Đọc toàn bộ chữ" }));
    fireEvent.click(screen.getByRole("checkbox", { name: /Tôi đồng ý/ }));
  }

  it("reads every page, showing which came from the text layer", async () => {
    const fetch = stub();
    render(<App />);
    await openPdf(fetch);
    fireEvent.change(screen.getByLabelText("Từ trang"), { target: { value: "2" } });
    fireEvent.click(screen.getByRole("button", { name: "Đọc toàn bộ" }));

    await waitFor(() => expect(screen.getByText("Đã đọc 3 trang")).toBeTruthy());
    const sent = body(fetch, "/v1/demo/document");
    expect(sent.file.data).toBe(btoa("%PDF-1.7"));
    expect(sent.page_from).toBe(2);
    expect(screen.getAllByText("lớp chữ có sẵn").length).toBe(2);
    expect(screen.getByText("OCR")).toBeTruthy();
    expect(screen.getByText(/Có lớp chữ/).textContent).toContain("2 trang");
    // Search narrows the pages.
    fireEvent.change(screen.getByPlaceholderText("Tìm trong văn bản…"), { target: { value: "quét ra" } });
    expect(screen.getAllByText(/^Trang \d/, { selector: "summary" }).length).toBe(1);
  });

  it("explains a job that is over the scanned-page cap", async () => {
    const fetch = stub({ docStart: { error: "too_many_pages" }, docOk: false });
    render(<App />);
    await openPdf(fetch);
    fireEvent.click(screen.getByRole("button", { name: "Đọc toàn bộ" }));
    await waitFor(() => expect(screen.getByRole("alert").textContent).toContain("30 trang quét"));
  });
});

describe("model choice", () => {
  const withApi = {
    models: [
      { id: "local", kind: "local", label: "Gemma 4 E4B + GLM-OCR", detail: "GPU" },
      { id: "api", kind: "api", label: "GPT preset", detail: "API của chủ demo" },
    ],
    custom_allowed: true,
  };

  it("offers the API preset and sends its id, never a key", async () => {
    const fetch = stub({ models: withApi });
    render(<App />);
    await ready();
    fireEvent.click(await screen.findByRole("radio", { name: /GPT preset/ }));
    fireEvent.click(screen.getByRole("checkbox", { name: /Tôi đồng ý/ }));
    fireEvent.click(screen.getByRole("button", { name: "Trích xuất" }));

    await waitFor(() => expect(screen.getByText("ABC")).toBeTruthy());
    expect(body(fetch, "/v1/demo/analyze").model).toEqual({ type: "preset", id: "api" });
  });

  it("lets a visitor bring their own endpoint and key", async () => {
    const fetch = stub();
    render(<App />);
    await ready();
    fireEvent.click(await screen.findByRole("radio", { name: /API của bạn/ }));

    const run = screen.getByRole("button", { name: "Trích xuất" }) as HTMLButtonElement;
    expect(run.disabled).toBe(true);
    fireEvent.click(screen.getByRole("button", { name: "OpenAI" }));
    fireEvent.change(screen.getByLabelText(/Tên model/), { target: { value: "gpt-4o-mini" } });
    fireEvent.change(screen.getByLabelText(/Khoá API/), { target: { value: "sk-mine" } });
    fireEvent.click(screen.getByRole("checkbox", { name: /Tôi đồng ý/ }));
    expect(run.disabled).toBe(false);
    fireEvent.click(run);

    await waitFor(() => expect(screen.getByText("ABC")).toBeTruthy());
    expect(body(fetch, "/v1/demo/analyze").model).toEqual({
      type: "custom",
      base_url: "https://api.openai.com/v1",
      model: "gpt-4o-mini",
      api_key: "sk-mine",
    });
    // The key stays in its password field and is never rendered as text.
    expect(document.body.textContent).not.toContain("sk-mine");
    expect((screen.getByLabelText(/Khoá API/) as HTMLInputElement).type).toBe("password");
  });

  it("refuses a non-https address", async () => {
    stub();
    render(<App />);
    await ready();
    fireEvent.click(await screen.findByRole("radio", { name: /API của bạn/ }));
    fireEvent.change(screen.getByLabelText(/Địa chỉ API/), { target: { value: "http://api.example.com/v1" } });
    fireEvent.change(screen.getByLabelText(/Tên model/), { target: { value: "m" } });
    fireEvent.click(screen.getByRole("checkbox", { name: /Tôi đồng ý/ }));
    expect((screen.getByRole("button", { name: "Trích xuất" }) as HTMLButtonElement).disabled).toBe(true);
  });

  it("explains a rejected key and a refused address", async () => {
    stub({ analyze: { error: "remote_auth_failed" }, analyzeOk: false });
    render(<App />);
    await ready();
    fireEvent.click(await screen.findByRole("radio", { name: /API của bạn/ }));
    fireEvent.click(screen.getByRole("button", { name: "OpenAI" }));
    fireEvent.change(screen.getByLabelText(/Tên model/), { target: { value: "m" } });
    fireEvent.click(screen.getByRole("checkbox", { name: /Tôi đồng ý/ }));
    fireEvent.click(screen.getByRole("button", { name: "Trích xuất" }));
    await waitFor(() => expect(screen.getByRole("alert").textContent).toContain("từ chối khoá API"));
  });
});

describe("local gateway mode (dev server only)", () => {
  function openLocal() {
    fireEvent.click(screen.getByRole("button", { name: "Gateway trên máy bạn" }));
  }

  it("posts a base64 image through the dev proxy without a token", async () => {
    const fetch = stub();
    render(<App />);
    openLocal();
    fireEvent.change(screen.getByLabelText("Chọn tệp"), { target: { files: [png()] } });
    await waitFor(() => expect(screen.queryByText(/Đang xử lý tệp/)).toBeNull());
    fireEvent.click(screen.getByRole("button", { name: "Phân tích local" }));

    await waitFor(() => expect(screen.getByText("ABC")).toBeTruthy());
    const sent = body(fetch, "/api/private/analyze");
    expect(sent.privacy_mode).toBe("local_strict");
    expect(sent.image.bytes).toBe(btoa(String.fromCharCode(1, 1, 1)));
    expect(sent.verify).toBe(true);
    const call = fetch.mock.calls.find(([url]) => url === "/api/private/analyze") as unknown as [string, RequestInit];
    expect(call[1].headers).not.toHaveProperty("authorization");
  });

  it("only allows a hosted model after the explicit switch", async () => {
    const fetch = stub();
    render(<App />);
    openLocal();
    fireEvent.change(screen.getByLabelText("Chọn tệp"), { target: { files: [png()] } });
    await waitFor(() => expect(screen.queryByText(/Đang xử lý tệp/)).toBeNull());
    fireEvent.click(screen.getByRole("switch", { name: /Cho phép gửi ảnh tới model API ngoài/ }));
    fireEvent.click(screen.getByRole("button", { name: "Phân tích local" }));
    await waitFor(() => expect(screen.getByText("ABC")).toBeTruthy());
    expect(body(fetch, "/api/private/analyze").privacy_mode).toBe("cloud_assisted");
  });

  it("shows an error instead of crashing on a malformed gateway response", async () => {
    stub({ private: { ...RESULT, needs_review: "false" } });
    render(<App />);
    openLocal();
    fireEvent.change(screen.getByLabelText("Chọn tệp"), { target: { files: [png()] } });
    await waitFor(() => expect(screen.queryByText(/Đang xử lý tệp/)).toBeNull());
    fireEvent.click(screen.getByRole("button", { name: "Phân tích local" }));
    await waitFor(() =>
      expect(screen.getByRole("alert").textContent).toContain("Gateway trả về dữ liệu không đúng định dạng"),
    );
  });
});
