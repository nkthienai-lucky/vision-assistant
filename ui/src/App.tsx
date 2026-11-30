import { useMemo, useState } from "react";
import {
  EdgeClient,
  GatewayClient,
  SAMPLE_IMAGES,
  checkEdgeTrust,
  demoJobAllowed,
  privateFlowSupported,
  type JobStatus,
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
}

type SchemaId = "invoice_v1" | "receipt_v1";

export default function App() {
  const [tab, setTab] = useState<Tab>("demo");
  const [edgeUrl, setEdgeUrl] = useState("/");
  const [token, setToken] = useState("");
  const [sampleId, setSampleId] = useState(SAMPLE_IMAGES[0].id);
  const [file, setFile] = useState<File | null>(null);
  const [schemaId, setSchemaId] = useState<SchemaId>("invoice_v1");
  const [verify, setVerify] = useState(false);
  const [job, setJob] = useState<JobStatus | null>(null);
  const [result, setResult] = useState<LocalResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  /** Panels are scoped to the tab that produced them; switching tabs clears them. */
  function switchTab(next: Tab) {
    if (next !== tab) {
      setResult(null);
      setJob(null);
      setError(null);
      setTab(next);
    }
  }

  const edgeTrust = useMemo(() => checkEdgeTrust(edgeUrl, window.location.href), [edgeUrl]);
  const edge = useMemo(
    () => new EdgeClient(edgeTrust.url, token),
    [edgeTrust, token],
  );
  const gateway = useMemo(() => new GatewayClient(), []);
  const privateSupported = privateFlowSupported(!import.meta.env.PROD);

  async function runDemo() {
    if (busy) return;
    setError(null);
    setBusy(true);
    try {
      if (!edgeTrust.allowed) {
        throw new Error(`Edge URL bị từ chối: ${edgeTrust.reason}. Token chỉ gửi tới cùng nguồn hoặc localhost.`);
      }
      if (!demoJobAllowed("explicit_consent", sampleId)) {
        throw new Error("Chỉ ảnh mẫu trong danh sách mới được chạy demo.");
      }
      const created = await edge.createJob("explicit_consent", {
        demo: true,
        idempotencyKey: crypto.randomUUID(),
      });
      setJob({ ...created, artifact_uri: null, result_uri: null, demo: 1 });
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "demo_failed");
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
        requestId: crypto.randomUUID(),
      });
      setResult({
        model: response.model,
        latency_ms: response.latency_ms,
        needs_review: response.needs_review,
        warnings: response.warnings ?? [],
        structured: response.structured ?? null,
        verification: response.verification,
      });
    } catch (cause) {
      setError(errorMessage(cause instanceof Error ? cause.message : "request_failed"));
    } finally {
      setBusy(false);
    }
  }

  async function refresh() {
    if (!job || busy) return;
    setError(null);
    try {
      setJob(await edge.job(job.job_id));
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "refresh_failed");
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
            Sample demo — no private uploads
          </p>
          <div className="settings">
            <label>
              Edge URL (Worker)
              <input value={edgeUrl} onChange={(event) => setEdgeUrl(event.target.value)} />
            </label>
            <label>
              Edge API token (chỉ giữ trong bộ nhớ)
              <input
                type="password"
                value={token}
                autoComplete="off"
                onChange={(event) => setToken(event.target.value)}
              />
            </label>
          </div>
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
          <p className="muted">
            Chỉ bốn ảnh mẫu công khai được gửi tới Modal GPU. Không tải tài liệu cá nhân ở tab này.
          </p>
          <button disabled={busy} onClick={runDemo}>
            Tạo job demo mẫu
          </button>
          <p className="muted">
            Queue consumer chưa được nối, nên job demo dừng ở trạng thái “created” — chưa có
            inference nào chạy.
          </p>
        </section>
      ) : (
        <section className="panel">
          <p className="badge badge-info" role="note">
            Tài liệu riêng tư — ảnh chỉ được xử lý trên máy này, không gửi lên cloud. Gateway:
            127.0.0.1:8080 (đổi bằng biến GATEWAY_PROXY_TARGET khi chạy npm run dev).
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
            Đối chiếu OCR (chậm hơn ~20 giây, kiểm tra từng trường với văn bản OCR)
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
              Đang phân tích… thường 10–25 giây; lần đầu có thể tới khoảng 1 phút khi nạp
              model{verify ? ", đối chiếu OCR thêm khoảng 20 giây" : ""}.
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

      {tab === "private" && result && badge ? (
        <section className="panel result">
          <h2>Kết quả local</h2>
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
            <dd>{formatSeconds(result.latency_ms)}</dd>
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

      {tab === "demo" && job ? (
        <section className="panel result">
          <h2>Trạng thái job demo</h2>
          <dl>
            <dt>Mã</dt>
            <dd>{job.job_id}</dd>
            <dt>Trạng thái</dt>
            <dd>{job.status}</dd>
            <dt>Phiên bản</dt>
            <dd>{job.version}</dd>
          </dl>
          <button disabled={busy} onClick={refresh}>Làm mới trạng thái</button>
        </section>
      ) : null}
    </main>
  );
}
