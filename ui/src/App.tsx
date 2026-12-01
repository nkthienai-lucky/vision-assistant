import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  DemoClient,
  GatewayClient,
  SAMPLE_IMAGES,
  privateFlowSupported,
  type DemoModelOption,
  type DemoReadiness,
  type DocPage,
  type DocProgress,
  type DocStart,
} from "./api";
import { Card, Segmented, Spinner, Switch } from "./components/common";
import { ModelStep, customModelReady, type CustomModel } from "./components/ModelStep";
import { DocumentPanel } from "./components/DocumentPanel";
import { ResultPanel, type ResultView } from "./components/ResultPanel";
import { SourceStep, type PickedFile, type SchemaId, type SourceTab } from "./components/SourceStep";
import { errorMessage } from "./format";
import { UploadError, prepareUpload } from "./upload";

type Mode = "cloud" | "local";

/** How often a booting GPU is re-checked, and for how long. */
const STATUS_POLL_MS = 5_000;
const STATUS_POLL_LIMIT = 60;

const LOCAL_MODEL: DemoModelOption = {
  id: "local",
  kind: "local",
  label: "Gemma 4 E4B + GLM-OCR",
  detail: "Chạy trên GPU của demo (Modal). Không cần khoá API.",
};

function readinessLabel(state: DemoReadiness | "checking"): { text: string; tone: string } {
  switch (state) {
    case "ready":
      return { text: "GPU sẵn sàng", tone: "ready" };
    case "booting":
      return { text: "GPU đang khởi động", tone: "booting" };
    case "unavailable":
      return { text: "Chưa cấu hình GPU", tone: "" };
    default:
      return { text: "Đang kiểm tra GPU…", tone: "booting" };
  }
}

export default function App() {
  const privateSupported = privateFlowSupported(!import.meta.env.PROD);
  const [mode, setMode] = useState<Mode>("cloud");
  const [tab, setTab] = useState<SourceTab>("sample");
  const [sampleId, setSampleId] = useState(SAMPLE_IMAGES[0].id);
  const [picked, setPicked] = useState<PickedFile | null>(null);
  const [schemaId, setSchemaId] = useState<SchemaId>("invoice_v1");
  const [pdfPage, setPdfPage] = useState(1);
  const [models, setModels] = useState<DemoModelOption[]>([LOCAL_MODEL]);
  const [customAllowed, setCustomAllowed] = useState(false);
  const [choice, setChoice] = useState("local");
  const [custom, setCustom] = useState<CustomModel>({ baseUrl: "", model: "", apiKey: "" });
  // On by default: the OCR safety net lets the first read skip reasoning,
  // which is faster on average and catches misread totals and tax ids.
  const [verify, setVerify] = useState(true);
  const [allowRemoteModel, setAllowRemoteModel] = useState(false);
  const [consent, setConsent] = useState(false);
  const [readiness, setReadiness] = useState<DemoReadiness | "checking">("checking");
  const [result, setResult] = useState<ResultView | null>(null);
  const [resultPreview, setResultPreview] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [elapsed, setElapsed] = useState(0);
  const [docMode, setDocMode] = useState(false);
  const [pageFrom, setPageFrom] = useState("");
  const [pageTo, setPageTo] = useState("");
  const [docStart, setDocStart] = useState<DocStart | null>(null);
  const [docProgress, setDocProgress] = useState<DocProgress | null>(null);
  const [docPages, setDocPages] = useState<DocPage[] | null>(null);
  const resultRef = useRef<HTMLDivElement>(null);
  const pickToken = useRef(0);

  const demo = useMemo(() => new DemoClient(), []);
  const gateway = useMemo(() => new GatewayClient(), []);

  // Opening the page wakes the cloud GPU; poll until it answers.
  useEffect(() => {
    if (mode !== "cloud") return;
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
    void demo.models().then((list) => {
      if (cancelled) return;
      setModels(list.models);
      setCustomAllowed(list.customAllowed);
    });
    return () => {
      cancelled = true;
      if (timer) clearTimeout(timer);
    };
  }, [mode, demo]);

  // Elapsed seconds while a run is in flight.
  useEffect(() => {
    if (!busy) return;
    setElapsed(0);
    const started = Date.now();
    const timer = setInterval(() => setElapsed(Math.floor((Date.now() - started) / 1000)), 1000);
    return () => clearInterval(timer);
  }, [busy]);

  // Follow a whole-document job until it finishes, then fetch its pages.
  const docId = docStart?.job_id;
  useEffect(() => {
    if (!docId) return;
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let misses = 0;
    let shown = -1;
    const tick = async () => {
      try {
        const progress = await demo.documentProgress(docId);
        if (cancelled) return;
        misses = 0;
        setDocProgress(progress);
        const finished = progress.status !== "running";
        // Re-download the text only when it changed (it can be megabytes).
        if (finished || progress.pages_done !== shown) {
          const pages = await demo.documentPages(docId);
          if (cancelled) return;
          shown = progress.pages_done;
          setDocPages(pages);
        }
        if (!finished) timer = setTimeout(tick, 1500);
        else setBusy(false);
      } catch (cause) {
        if (cancelled) return;
        const code = cause instanceof Error ? cause.message : "request_failed";
        misses += 1;
        if (code === "job_not_found" || misses >= 5) {
          setError(errorMessage(code === "job_not_found" ? code : "gateway_unreachable"));
          setBusy(false);
        } else {
          timer = setTimeout(tick, 3000);
        }
      }
    };
    void tick();
    return () => {
      cancelled = true;
      if (timer) clearTimeout(timer);
    };
  }, [docId, demo]);

  // Free the object URL of the previous file.
  useEffect(() => {
    const url = picked?.previewUrl;
    return () => {
      if (url && typeof URL.revokeObjectURL === "function") URL.revokeObjectURL(url);
    };
  }, [picked?.previewUrl]);

  const clearOutput = useCallback(() => {
    setBusy(false);
    setResult(null);
    setError(null);
    setDocStart(null);
    setDocProgress(null);
    setDocPages(null);
  }, []);

  const onFile = useCallback(
    (file: File) => {
      const token = ++pickToken.current;
      clearOutput();
      const previewUrl =
        file.type.startsWith("image/") && typeof URL.createObjectURL === "function"
          ? URL.createObjectURL(file)
          : null;
      setPicked({ file, previewUrl, prepared: null });
      setPdfPage(1);
      prepareUpload(file).then(
        (prepared) => {
          if (token === pickToken.current) setPicked({ file, previewUrl, prepared });
        },
        (cause: unknown) => {
          if (token !== pickToken.current) return;
          setPicked(null);
          setError(errorMessage(cause instanceof UploadError ? cause.code : "unreadable_file"));
        },
      );
    },
    [clearOutput],
  );

  const onClear = useCallback(() => {
    pickToken.current += 1;
    setPicked(null);
    clearOutput();
  }, [clearOutput]);

  const usingUpload = tab === "upload";
  const isPdfUpload = usingUpload && picked?.prepared?.kind === "pdf";
  const docRun = mode === "cloud" && isPdfUpload && docMode;
  const remoteModel = mode === "cloud" && choice !== "local" && !docRun;
  const needsConsent = mode === "cloud" && (usingUpload || remoteModel);
  const sourceReady = usingUpload ? picked?.prepared != null : true;
  const modelReady = docRun || choice !== "custom" || customModelReady(custom);
  const canRun =
    !busy &&
    sourceReady &&
    modelReady &&
    (!needsConsent || consent) &&
    (mode === "local" || readiness !== "unavailable");

  let blocker: string | null = null;
  if (usingUpload && !picked) blocker = "Chọn một tệp để bắt đầu.";
  else if (!sourceReady) blocker = "Đang xử lý tệp…";
  else if (!modelReady) blocker = "Điền địa chỉ https và tên model.";
  else if (needsConsent && !consent) blocker = "Cần đồng ý gửi tài liệu để chạy.";
  else if (mode === "cloud" && readiness === "unavailable") blocker = "Demo GPU chưa được cấu hình ở máy chủ này.";

  async function run() {
    if (!canRun) return;
    clearOutput();
    setBusy(true);
    if (docRun) {
      try {
        const from = Number.parseInt(pageFrom, 10);
        const to = Number.parseInt(pageTo, 10);
        const started = await demo.startDocument(
          picked!.prepared!.base64,
          Number.isInteger(from) && from > 0 ? from : undefined,
          Number.isInteger(to) && to > 0 ? to : undefined,
        );
        setReadiness("ready");
        setDocStart(started);
        // The polling effect keeps `busy` until the job ends.
        requestAnimationFrame(() => resultRef.current?.scrollIntoView?.({ behavior: "smooth", block: "start" }));
      } catch (cause) {
        setError(errorMessage(cause instanceof Error ? cause.message : "request_failed"));
        setBusy(false);
      }
      return;
    }
    const preview = usingUpload ? (picked?.previewUrl ?? null) : (SAMPLE_IMAGES.find((s) => s.id === sampleId)?.src ?? null);
    try {
      let response;
      if (mode === "cloud") {
        const source = usingUpload
          ? { kind: "file" as const, base64: picked!.prepared!.base64, schemaId }
          : { kind: "sample" as const, id: sampleId };
        response = await demo.analyze({
          source,
          verify,
          pdfPage: usingUpload && picked?.prepared?.kind === "pdf" ? pdfPage : undefined,
          model:
            choice === "custom"
              ? { type: "custom", baseUrl: custom.baseUrl, model: custom.model, apiKey: custom.apiKey }
              : { type: "preset", id: choice },
        });
        setReadiness("ready");
      } else {
        if (!picked?.prepared) throw new Error("unsupported_file");
        response = await gateway.analyze({
          bytes: picked.prepared.base64,
          mime: picked.prepared.mime,
          pdfPage: picked.prepared.kind === "pdf" ? pdfPage : undefined,
          prompt:
            schemaId === "receipt_v1"
              ? "Extract the receipt fields as JSON."
              : "Extract the invoice fields as JSON.",
          schemaId,
          verify,
          allowRemoteModel,
          requestId: crypto.randomUUID(),
        });
      }
      setResult(response);
      setResultPreview(preview);
      // On phones the result sits below the form.
      requestAnimationFrame(() => resultRef.current?.scrollIntoView?.({ behavior: "smooth", block: "start" }));
    } catch (cause) {
      setError(errorMessage(cause instanceof Error ? cause.message : "request_failed"));
    } finally {
      setBusy(false);
    }
  }

  const status = readinessLabel(readiness);
  const waitHint =
    mode === "cloud" && readiness !== "ready" && elapsed > 8
      ? "GPU vừa thức dậy nên lần đầu lâu hơn: có thể 20–60 giây, hiếm khi tới 2–3 phút."
      : verify
        ? "Đọc nhanh rồi đối chiếu OCR: thường 5–15 giây."
        : "Thường mất 5–10 giây.";

  const localMode = mode === "local";

  return (
    <div className="shell">
      <header className="topbar">
        <div className="brand">
          <span className="brand-mark" aria-hidden="true">
            <svg viewBox="0 0 24 24" fill="none" stroke="#fff" strokeWidth="2.4" strokeLinecap="round">
              <path d="M6 7h12M6 12h12M6 17h7" />
            </svg>
          </span>
          <div>
            <h1>Vision Assistant</h1>
            <p>Đọc hoá đơn và biên lai bằng mô hình thị giác</p>
          </div>
        </div>
        {mode === "cloud" ? (
          <span className="pill" role="status" aria-live="polite">
            <span className={`dot ${status.tone}`} aria-hidden="true" />
            {status.text}
          </span>
        ) : null}
      </header>

      {privateSupported ? (
        <Segmented
          label="Nơi xử lý"
          disabled={busy}
          value={mode}
          onChange={(next) => {
            setMode(next);
            clearOutput();
          }}
          options={[
            { value: "cloud", label: "Demo cloud" },
            { value: "local", label: "Gateway trên máy bạn" },
          ]}
        />
      ) : null}

      <section className="hero">
        <h2>Từ ảnh chụp đến dữ liệu có cấu trúc</h2>
        <p>
          Tải hoá đơn, biên lai (ảnh hoặc PDF), chọn model chạy trên GPU hoặc qua API, và nhận các trường đã chuẩn hoá,
          kiểm tra schema, đối chiếu OCR, kèm cờ cần kiểm tra.
        </p>
      </section>

      <div className="layout">
        <div className="col">
          <SourceStep
            tab={localMode ? "upload" : tab}
            onTab={(next) => {
              setTab(next);
              clearOutput();
            }}
            sampleId={sampleId}
            onSample={(id) => {
              setSampleId(id);
              clearOutput();
            }}
            picked={picked}
            onFile={onFile}
            onClear={onClear}
            schemaId={schemaId}
            onSchema={setSchemaId}
            pdfPage={pdfPage}
            onPdfPage={setPdfPage}
            disabled={busy}
            localOnly={localMode}
            docAllowed={!localMode}
            docMode={docMode}
            onDocMode={(value) => {
              setDocMode(value);
              clearOutput();
            }}
            pageFrom={pageFrom}
            pageTo={pageTo}
            onRange={(from, to) => {
              setPageFrom(from);
              setPageTo(to);
            }}
          />

          {localMode ? (
            <Card step={2} title="Gateway trên máy bạn">
              <p className="notice">
                Ảnh đi qua proxy dev tới gateway ở 127.0.0.1:8080 (đổi bằng GATEWAY_PROXY_TARGET). Không gửi lên cloud
                nếu bạn không bật bên dưới.
              </p>
              <Switch
                checked={verify}
                onChange={setVerify}
                title="Đối chiếu OCR"
                description="Đọc nhanh, rồi kiểm tra tổng tiền, MST, ngày với văn bản OCR. Chỉ đọc lại kỹ khi phát hiện sai lệch."
              />
              <Switch
                checked={allowRemoteModel}
                onChange={setAllowRemoteModel}
                title="Cho phép gửi ảnh tới model API ngoài"
                description="Chỉ cần khi gateway chạy VLM_PROVIDER=openai với một nhà cung cấp cloud."
              />
            </Card>
          ) : docRun ? (
            <Card step={2} title="Đọc toàn bộ chữ">
              <p className="notice">
                Lớp chữ có sẵn của PDF được lấy trực tiếp. Trang quét được đọc bằng GLM-OCR trên GPU, lần lượt từng
                trang (khoảng 3 giây mỗi trang, lâu hơn khi GPU đang nguội). Demo giới hạn 30 trang quét mỗi lần và 8 MB mỗi tệp.
              </p>
            </Card>
          ) : (
            <ModelStep
              models={models}
              customAllowed={customAllowed}
              choice={choice}
              onChoice={(next) => {
                setChoice(next);
                clearOutput();
              }}
              custom={custom}
              onCustom={setCustom}
              verify={verify}
              onVerify={setVerify}
              disabled={busy}
            />
          )}

          <div className="card">
            {needsConsent ? (
              <label className="consent">
                <input type="checkbox" checked={consent} onChange={(event) => setConsent(event.target.checked)} />
                <span>
                  Tôi đồng ý gửi tài liệu này tới máy chủ demo (GPU Modal)
                  {remoteModel ? " và tới nhà cung cấp model API đã chọn" : ""}. Tệp chỉ dùng để xử lý yêu cầu này và
                  không được lưu. Chỉ tải lên tài liệu mà bạn có quyền chia sẻ.
                </span>
              </label>
            ) : null}
            <button type="button" className="btn primary large" disabled={!canRun} onClick={run}>
              {busy ? <Spinner /> : null}
              {localMode ? "Phân tích local" : docRun ? "Đọc toàn bộ" : "Trích xuất"}
            </button>
            {blocker && !busy ? <p className="hint" role="note">{blocker}</p> : null}
          </div>
        </div>

        <div className="col result-col" ref={resultRef}>
          {docStart ? (
            <DocumentPanel
              start={docStart}
              progress={docProgress}
              pages={docPages}
              onCancel={() => {
                void demo.cancelDocument(docStart.job_id);
              }}
            />
          ) : (
          <ResultPanel
            result={result}
            previewUrl={resultPreview}
            error={error}
            busy={busy}
            elapsed={elapsed}
            waitHint={waitHint}
          />
          )}
        </div>
      </div>

      <p className="footer">
        Kết quả do mô hình sinh ra và có thể sai. Luôn kiểm tra các trường bị gắn cờ trước khi dùng cho kế toán.
      </p>
    </div>
  );
}
