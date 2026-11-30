import { useEffect, useMemo, useState } from "react";
import {
  DemoClient,
  GatewayClient,
  SAMPLE_IMAGES,
  privateFlowSupported,
  type DemoReadiness,
  type Verification,
} from "./api";
import {
  describeWarning,
  errorMessage,
  formatAmount,
  formatDate,
  formatSeconds,
  reviewBadge,
} from "./format";

/** The gateway decodes only these; anything else would fail after upload. */
const ACCEPTED_IMAGE_TYPES = ["image/png", "image/jpeg", "image/webp"];

type Tab = "demo" | "private";

interface LocalResult {
  model: string;
  latency_ms: number;
  needs_review: boolean;
  warnings: string[];
  structured: Record<string, unknown> | null;
  verification: Verification;
  vlm_passes: number;
}

type SchemaId = "invoice_v1" | "receipt_v1";

/** How often the demo tab re-checks a booting GPU, and for how long. */
const STATUS_POLL_MS = 5_000;
const STATUS_POLL_LIMIT = 60;

export default function App() {
  const [tab, setTab] = useState<Tab>("demo");
  const [sampleId, setSampleId] = useState(SAMPLE_IMAGES[0].id);
  const [file, setFile] = useState<File | null>(null);
  const [schemaId, setSchemaId] = useState<SchemaId>("invoice_v1");
  // On by default: the OCR safety net lets the first read skip reasoning,
  // which is faster on average and catches misread totals and tax ids.
  const [verify, setVerify] = useState(true);
  const [allowRemoteModel, setAllowRemoteModel] = useState(false);
  const [readiness, setReadiness] = useState<DemoReadiness | "checking">("checking");
  const [result, setResult] = useState<LocalResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  /** Panels are scoped to the tab that produced them; switching tabs clears them. */
  function switchTab(next: Tab) {
    if (next !== tab) {
      setResult(null);
      setError(null);
      setTab(next);
    }
  }

  const demo = useMemo(() => new DemoClient(), []);
  const gateway = useMemo(() => new GatewayClient(), []);
  const privateSupported = privateFlowSupported(!import.meta.env.PROD);

  // Opening the demo tab wakes the cloud GPU; poll until it answers.
  useEffect(() => {
    if (tab !== "demo") return;
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let attempts = 0;
    const check = async () => {
      let state: DemoReadiness;
      try {
        state = await demo.status();
      } catch {
        state = "unavailable";
      }
      if (cancelled) return;
      setReadiness(state);
      attempts += 1;
      if (state === "booting" && attempts < STATUS_POLL_LIMIT) {
        timer = setTimeout(check, STATUS_POLL_MS);
      }
    };
    void check();
    return () => {
      cancelled = true;
      if (timer) clearTimeout(timer);
    };
  }, [tab, demo]);

  async function runDemo() {
    if (busy) return;
    setError(null);
    setResult(null);
    setBusy(true);
    try {
      const response = await demo.analyze(sampleId, verify);
      setReadiness("ready");
      setResult({
        model: response.model,
        latency_ms: response.latency_ms,
        needs_review: response.needs_review,
        warnings: response.warnings ?? [],
        structured: response.structured ?? null,
        verification: response.verification,
        vlm_passes: response.vlm_passes,
      });
    } catch (cause) {
      setError(errorMessage(cause instanceof Error ? cause.message : "demo_failed"));
    } finally {
      setBusy(false);
    }
  }

  async function runPrivate() {
    if (busy) return;
    setError(null);
    setResult(null);
    setBusy(true);
    try {
      if (!privateSupported) {
        throw new Error("Bản build tĩnh không hỗ trợ gateway có xác thực. Chạy UI bằng npm run dev để dùng proxy cục bộ.");
      }
      if (!file) {
        throw new Error("Chưa chọn tệp.");
      }
      if (!ACCEPTED_IMAGE_TYPES.includes(file.type)) {
        throw new Error("Chỉ nhận ảnh PNG, JPEG hoặc WEBP.");
      }
      if (file.size > 25 * 1024 * 1024) {
        throw new Error("Ảnh vượt quá giới hạn 25 MiB.");
      }
      const buffer = await file.arrayBuffer();
      const response = await gateway.analyze({
        bytes: Array.from(new Uint8Array(buffer)),
        mime: file.type,
        prompt:
          schemaId === "receipt_v1"
            ? "Extract the receipt fields as JSON."
            : "Extract the invoice fields as JSON.",
        schemaId,
        verify,
        allowRemoteModel,
        requestId: crypto.randomUUID(),
      });
      setResult({
        model: response.model,
        latency_ms: response.latency_ms,
        needs_review: response.needs_review,
        warnings: response.warnings ?? [],
        structured: response.structured ?? null,
        verification: response.verification,
        vlm_passes: response.vlm_passes,
      });
    } catch (cause) {
      setError(errorMessage(cause instanceof Error ? cause.message : "request_failed"));
    } finally {
      setBusy(false);
    }
  }

  const badge = result
    ? reviewBadge(result.needs_review, result.warnings, result.verification)
    : null;
  const fields = result?.structured ?? {};

  return (
    <main className="app">
      <header>
        <h1>Vision Assistant</h1>
        <p className="muted">
          Trích xuất hoá đơn bằng VLM, có kiểm chứng schema và cờ cần kiểm tra.
        </p>
      </header>


      <nav className="tabs" role="tablist">
        <button role="tab" aria-selected={tab === "demo"} onClick={() => switchTab("demo")}>
          Demo mẫu
        </button>
        <button role="tab" aria-selected={tab === "private"} onClick={() => switchTab("private")}>
          Tài liệu riêng tư
        </button>
      </nav>

      {tab === "demo" ? (
        <section className="panel">
          <p className="badge" role="note">
            Demo mẫu — chỉ chạy trên ảnh tổng hợp có sẵn, không nhận ảnh của bạn. Ảnh được xử lý
            trên GPU cloud (Modal) bằng cùng gateway và model với bản local.
          </p>
          <p className={`badge ${readiness === "ready" ? "badge-info" : ""}`} role="status">
            {readiness === "checking" && "Đang kiểm tra GPU…"}
            {readiness === "booting" &&
              "GPU đang khởi động (lần đầu sau khi nghỉ mất khoảng 1–2 phút). Bạn vẫn có thể bấm chạy; yêu cầu sẽ chờ GPU."}
            {readiness === "ready" && "GPU sẵn sàng."}
            {readiness === "unavailable" && "Demo GPU chưa được cấu hình ở máy chủ này."}
          </p>
          <label>
            Ảnh mẫu
            <select value={sampleId} onChange={(event) => setSampleId(event.target.value)}>
              {SAMPLE_IMAGES.map((sample) => (
                <option key={sample.id} value={sample.id}>
                  {sample.label}
                </option>
              ))}
            </select>
          </label>
          <img
            className="sample-preview"
            src={SAMPLE_IMAGES.find((sample) => sample.id === sampleId)?.src}
            alt="Ảnh mẫu đã chọn"
          />
          <label className="checkbox">
            <input
              type="checkbox"
              checked={verify}
              onChange={(event) => setVerify(event.target.checked)}
            />
            Đối chiếu OCR (khuyên dùng: đọc nhanh rồi kiểm tra tổng tiền, MST, ngày với văn bản OCR;
            chỉ đọc lại kỹ khi phát hiện sai lệch)
          </label>
          <button disabled={busy || readiness === "unavailable"} onClick={runDemo}>
            Chạy trích xuất
          </button>
          {busy ? (
            <p className="badge badge-info" role="status" aria-live="polite">
              Đang phân tích… thường 10–30 giây; nếu GPU vừa khởi động có thể tới 2–3 phút.
            </p>
          ) : null}
        </section>
      ) : (
        <section className="panel">
          <p className={`badge ${allowRemoteModel ? "" : "badge-info"}`} role="note">
            {allowRemoteModel
              ? "Đã cho phép gửi ảnh tới model API bên ngoài nếu gateway được cấu hình như vậy."
              : "Tài liệu riêng tư — ảnh chỉ được xử lý trên máy này, không gửi lên cloud."}{" "}
            Gateway: 127.0.0.1:8080 (đổi bằng biến GATEWAY_PROXY_TARGET khi chạy npm run dev).
          </p>
          <label>
            Loại chứng từ
            <select
              value={schemaId}
              onChange={(event) => setSchemaId(event.target.value as SchemaId)}
            >
              <option value="invoice_v1">Hoá đơn GTGT</option>
              <option value="receipt_v1">Biên lai / phiếu thanh toán</option>
            </select>
          </label>
          <label className="checkbox">
            <input
              type="checkbox"
              checked={verify}
              onChange={(event) => setVerify(event.target.checked)}
            />
            Đối chiếu OCR (khuyên dùng: đọc nhanh rồi kiểm tra tổng tiền, MST, ngày với văn bản OCR;
            chỉ đọc lại kỹ khi phát hiện sai lệch)
          </label>
          <label className="checkbox">
            <input
              type="checkbox"
              checked={allowRemoteModel}
              onChange={(event) => setAllowRemoteModel(event.target.checked)}
            />
            Cho phép gửi ảnh tới model API bên ngoài (chỉ cần khi gateway chạy VLM_PROVIDER=openai
            với một nhà cung cấp cloud)
          </label>
          <label>
            Tệp ảnh (PNG, JPEG, WEBP)
            <input
              type="file"
              accept="image/png,image/jpeg,image/webp"
              onChange={(event) => setFile(event.target.files?.[0] ?? null)}
            />
          </label>
          <button disabled={busy} onClick={runPrivate}>
            Phân tích local
          </button>
          {busy ? (
            <p className="badge badge-info" role="status" aria-live="polite">
              Đang phân tích… thường 5–10 giây; tới khoảng 25 giây nếu phải đọc lại kỹ, và lâu
              hơn ở lần đầu khi model còn đang nạp.
            </p>
          ) : null}
          {!privateSupported ? (
            <p className="error" role="status">
              Bản build tĩnh không hỗ trợ gateway có xác thực. Chạy UI bằng <code>npm run dev</code> để dùng proxy cục bộ.
            </p>
          ) : null}
          <p className="muted">
            Ảnh được gửi qua proxy local tới gateway trên máy bạn. PDF chưa được nối vào pipeline này.
          </p>
        </section>
      )}

      {error ? <p className="error" role="alert">{error}</p> : null}

      {result && badge ? (
        <section className="panel result">
          <h2>{tab === "private" ? "Kết quả local" : "Kết quả demo"}</h2>
          <p className={`badge ${badge.tone === "warn" ? "" : "badge-info"}`} role="status">
            {badge.label}
          </p>
          {result.warnings.length > 0 ? (
            <ul className="warnings">
              {result.warnings.map((warning) => (
                <li key={warning}>{describeWarning(warning)}</li>
              ))}
            </ul>
          ) : null}
          <dl>
            <dt>Model</dt>
            <dd>{result.model}</dd>
            <dt>Thời gian xử lý</dt>
            <dd>
              {formatSeconds(result.latency_ms)}
              {result.vlm_passes > 1 ? " (đã đọc lại kỹ do phát hiện sai lệch)" : ""}
            </dd>
            <dt>Nhà cung cấp</dt>
            <dd>{String(fields.supplier_name ?? "—")}</dd>
            <dt>Mã số thuế</dt>
            <dd>{String(fields.tax_id ?? "—")}</dd>
            <dt>Số hoá đơn</dt>
            <dd>{String(fields.invoice_no ?? "—")}</dd>
            <dt>Ngày</dt>
            <dd>{formatDate(fields.issue_date as string | null)}</dd>
            <dt>Tổng tiền</dt>
            <dd>
              {formatAmount(
                fields.total_amount as number | null,
                fields.currency as string | null,
              )}
            </dd>
          </dl>
        </section>
      ) : null}

    </main>
  );
}
