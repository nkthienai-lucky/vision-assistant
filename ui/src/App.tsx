import { useMemo, useState } from "react";
import {
  EdgeClient,
  SAMPLE_IMAGES,
  demoJobAllowed,
  privateUploadAllowed,
  type JobStatus,
  type PrivacyMode,
} from "./api";

type Tab = "demo" | "private";

const PRIVATE_MODES: Array<{ value: PrivacyMode; label: string }> = [
  { value: "local_strict", label: "Local strict — không gọi cloud" },
  { value: "metadata_only_cloud", label: "Metadata only — không gửi nội dung" },
];

export default function App() {
  const [tab, setTab] = useState<Tab>("demo");
  const [baseUrl, setBaseUrl] = useState("/");
  const [token, setToken] = useState("");
  const [sampleId, setSampleId] = useState(SAMPLE_IMAGES[0].id);
  const [privacyMode, setPrivacyMode] = useState<PrivacyMode>("local_strict");
  const [file, setFile] = useState<File | null>(null);
  const [job, setJob] = useState<JobStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const client = useMemo(() => new EdgeClient(baseUrl, token), [baseUrl, token]);

  async function runDemo() {
    setError(null);
    setBusy(true);
    try {
      if (!demoJobAllowed("explicit_consent", sampleId)) {
        throw new Error("Chỉ ảnh mẫu trong danh sách mới được chạy demo.");
      }
      const created = await client.createJob("explicit_consent", {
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
    setError(null);
    setBusy(true);
    try {
      if (!privateUploadAllowed(privacyMode)) {
        throw new Error("Tab riêng tư chỉ cho phép chế độ local.");
      }
      if (!file) {
        throw new Error("Chưa chọn tệp.");
      }
      const ticket = await client.createUpload(privacyMode, file.type, file.size);
      const upload = await fetch(ticket.upload_url, {
        method: "PUT",
        headers: ticket.headers,
        body: file,
      });
      if (!upload.ok) {
        throw new Error("upload_failed");
      }
      const created = await client.createJob(privacyMode, {
        artifactUri: ticket.artifact_uri,
        idempotencyKey: crypto.randomUUID(),
      });
      setJob({ ...created, artifact_uri: ticket.artifact_uri, result_uri: null, demo: 0 });
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "private_failed");
    } finally {
      setBusy(false);
    }
  }

  async function refresh() {
    if (!job) return;
    setError(null);
    try {
      setJob(await client.job(job.job_id));
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "refresh_failed");
    }
  }

  return (
    <main className="app">
      <header>
        <h1>Vision Assistant</h1>
        <p className="muted">
          Trích xuất hoá đơn/hoá đơn giá trị bằng VLM, có kiểm chứng schema.
        </p>
      </header>

      <section className="settings">
        <label>
          Gateway URL
          <input value={baseUrl} onChange={(event) => setBaseUrl(event.target.value)} />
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
      </section>

      <nav className="tabs" role="tablist">
        <button role="tab" aria-selected={tab === "demo"} onClick={() => setTab("demo")}>
          Demo mẫu
        </button>
        <button role="tab" aria-selected={tab === "private"} onClick={() => setTab("private")}>
          Tài liệu riêng tư
        </button>
      </nav>

      {tab === "demo" ? (
        <section className="panel">
          <p className="badge" role="note">
            Sample demo — no private uploads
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
          <p className="muted">
            Chỉ bốn ảnh mẫu công khai được gửi tới Modal GPU. Không tải tài liệu cá nhân ở tab này.
          </p>
          <button disabled={busy} onClick={runDemo}>
            Chạy demo mẫu
          </button>
        </section>
      ) : (
        <section className="panel">
          <p className="badge badge-info" role="note">
            Tài liệu riêng tư — không rời máy này
          </p>
          <label>
            Chế độ riêng tư
            <select
              value={privacyMode}
              onChange={(event) => setPrivacyMode(event.target.value as PrivacyMode)}
            >
              {PRIVATE_MODES.map((mode) => (
                <option key={mode.value} value={mode.value}>
                  {mode.label}
                </option>
              ))}
            </select>
          </label>
          <label>
            Tệp (PNG, JPEG, WEBP, PDF)
            <input
              type="file"
              accept="image/png,image/jpeg,image/webp,application/pdf"
              onChange={(event) => setFile(event.target.files?.[0] ?? null)}
            />
          </label>
          <button disabled={busy} onClick={runPrivate}>
            Gửi tài liệu
          </button>
        </section>
      )}

      {error ? <p className="error">{error}</p> : null}

      {job ? (
        <section className="panel result">
          <h2>Trạng thái công việc</h2>
          <dl>
            <dt>Mã</dt>
            <dd>{job.job_id}</dd>
            <dt>Trạng thái</dt>
            <dd>{job.status}</dd>
            <dt>Phiên bản</dt>
            <dd>{job.version}</dd>
          </dl>
          <button onClick={refresh}>Làm mới trạng thái</button>
        </section>
      ) : null}
    </main>
  );
}
