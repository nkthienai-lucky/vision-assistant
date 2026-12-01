import { useEffect, useRef, useState, type DragEvent } from "react";
import { SAMPLE_IMAGES } from "../api";
import { ACCEPT_ATTR, formatBytes, type PreparedUpload } from "../upload";
import { Card, Segmented, Spinner, UploadIcon } from "./common";

export type SourceTab = "sample" | "upload";
export type SchemaId = "invoice_v1" | "receipt_v1";

export interface PickedFile {
  file: File;
  previewUrl: string | null;
  /** Null while the browser is still reading or shrinking it. */
  prepared: PreparedUpload | null;
}

export interface SourceProps {
  tab: SourceTab;
  onTab: (tab: SourceTab) => void;
  sampleId: string;
  onSample: (id: string) => void;
  picked: PickedFile | null;
  onFile: (file: File) => void;
  onClear: () => void;
  schemaId: SchemaId;
  onSchema: (schema: SchemaId) => void;
  pdfPage: number;
  onPdfPage: (page: number) => void;
  disabled: boolean;
  /** Local gateway mode has no bundled samples. */
  localOnly?: boolean;
  /** Whole-document reading is only offered on the cloud demo. */
  docAllowed?: boolean;
  docMode: boolean;
  onDocMode: (value: boolean) => void;
  pageFrom: string;
  pageTo: string;
  onRange: (from: string, to: string) => void;
}

export function SourceStep(props: SourceProps) {
  const { tab, picked } = props;
  const input = useRef<HTMLInputElement>(null);
  const camera = useRef<HTMLInputElement>(null);
  const [over, setOver] = useState(false);
  const coarse = typeof window !== "undefined" && window.matchMedia?.("(pointer: coarse)").matches === true;

  // Paste a screenshot or copied image straight into the page.
  useEffect(() => {
    if (tab !== "upload") return;
    const onPaste = (event: ClipboardEvent) => {
      const file = Array.from(event.clipboardData?.files ?? [])[0];
      if (file) props.onFile(file);
    };
    window.addEventListener("paste", onPaste);
    return () => window.removeEventListener("paste", onPaste);
  }, [tab, props.onFile]);

  function drop(event: DragEvent) {
    event.preventDefault();
    setOver(false);
    const file = event.dataTransfer.files?.[0];
    if (file) props.onFile(file);
  }

  function pick(files: FileList | null) {
    const file = files?.[0];
    if (file) props.onFile(file);
  }

  const isPdf = picked?.file.type === "application/pdf" || picked?.prepared?.kind === "pdf";

  return (
    <Card step={1} title="Chọn tài liệu">
      {props.localOnly ? null : (
      <Segmented
        label="Nguồn tài liệu"
        value={tab}
        onChange={props.onTab}
        disabled={props.disabled}
        options={[
          { value: "sample", label: "Ảnh mẫu" },
          { value: "upload", label: "Tải tệp lên" },
        ]}
      />
      )}

      {tab === "sample" ? (
        <>
          <div className="samples">
            {SAMPLE_IMAGES.map((sample) => (
              <button
                key={sample.id}
                type="button"
                className="sample"
                aria-pressed={props.sampleId === sample.id}
                disabled={props.disabled}
                onClick={() => props.onSample(sample.id)}
              >
                <img src={sample.src} alt="" loading="lazy" />
                <span>{sample.label}</span>
              </button>
            ))}
          </div>
          <p className="hint">Ảnh tổng hợp, không chứa dữ liệu thật. Muốn thử tài liệu của bạn, chọn “Tải tệp lên”.</p>
        </>
      ) : (
        <>
          {!picked ? (
            <div
              className={`dropzone${over ? " over" : ""}`}
              role="button"
              tabIndex={0}
              aria-label="Thả tệp vào đây hoặc bấm để chọn"
              onClick={() => input.current?.click()}
              onKeyDown={(event) => {
                if (event.key === "Enter" || event.key === " ") {
                  event.preventDefault();
                  input.current?.click();
                }
              }}
              onDragOver={(event) => {
                event.preventDefault();
                setOver(true);
              }}
              onDragLeave={() => setOver(false)}
              onDrop={drop}
            >
              <UploadIcon />
              <strong>Thả tệp vào đây, hoặc bấm để chọn</strong>
              <span className="hint">PNG, JPEG, WEBP hoặc PDF · tối đa 8 MB · có thể dán ảnh (Ctrl+V)</span>
              {coarse ? (
                <span className="file-actions">
                  <button
                    type="button"
                    className="btn small"
                    onClick={(event) => {
                      event.stopPropagation();
                      camera.current?.click();
                    }}
                  >
                    Chụp ảnh
                  </button>
                </span>
              ) : null}
            </div>
          ) : (
            <div className="file-card">
              {picked.previewUrl ? (
                <img className="file-thumb" src={picked.previewUrl} alt="Xem trước tài liệu" />
              ) : (
                <div className="file-thumb" aria-hidden="true">PDF</div>
              )}
              <div className="file-meta">
                <strong>{picked.file.name}</strong>
                <span className="hint">
                  {picked.prepared ? (
                    <>
                      {formatBytes(picked.prepared.bytes)}
                      {picked.prepared.downscaled ? " · đã thu nhỏ để tải nhanh hơn" : ""}
                    </>
                  ) : (
                    <>
                      <Spinner /> Đang xử lý tệp…
                    </>
                  )}
                </span>
                <div className="file-row">
                  <button type="button" className="btn small" disabled={props.disabled} onClick={() => input.current?.click()}>
                    Đổi tệp
                  </button>
                  <button type="button" className="btn small ghost" disabled={props.disabled} onClick={props.onClear}>
                    Xoá
                  </button>
                </div>
              </div>
            </div>
          )}
          <input
            ref={input}
            className="sr-only"
            type="file"
            aria-label="Chọn tệp"
            accept={ACCEPT_ATTR}
            tabIndex={-1}
            onChange={(event) => {
              pick(event.target.files);
              event.target.value = "";
            }}
          />
          <input
            ref={camera}
            className="sr-only"
            type="file"
            aria-label="Chụp ảnh bằng camera"
            accept="image/*"
            capture="environment"
            tabIndex={-1}
            onChange={(event) => {
              pick(event.target.files);
              event.target.value = "";
            }}
          />

          {isPdf && props.docAllowed ? (
            <div className="field">
              <span>Cách đọc PDF</span>
              <Segmented
                label="Cách đọc PDF"
                value={props.docMode ? "all" : "fields"}
                onChange={(value) => props.onDocMode(value === "all")}
                disabled={props.disabled}
                options={[
                  { value: "fields", label: "Trích xuất trường (1 trang)" },
                  { value: "all", label: "Đọc toàn bộ chữ" },
                ]}
              />
              {props.docMode ? (
                <span className="hint">
                  Trang đã có lớp chữ được lấy ngay, không cần OCR. Chỉ trang quét mới chạy OCR trên GPU.
                </span>
              ) : null}
            </div>
          ) : null}

          {isPdf && props.docMode && props.docAllowed ? (
            <div className="range">
              <label className="field">
                <span>Từ trang</span>
                <input
                  className="input"
                  type="number"
                  min={1}
                  max={300}
                  inputMode="numeric"
                  placeholder="1"
                  value={props.pageFrom}
                  disabled={props.disabled}
                  onChange={(event) => props.onRange(event.target.value, props.pageTo)}
                />
              </label>
              <label className="field">
                <span>Đến trang</span>
                <input
                  className="input"
                  type="number"
                  min={1}
                  max={300}
                  inputMode="numeric"
                  placeholder="hết"
                  value={props.pageTo}
                  disabled={props.disabled}
                  onChange={(event) => props.onRange(props.pageFrom, event.target.value)}
                />
              </label>
            </div>
          ) : isPdf ? (
            <label className="field">
              <span>Trang cần đọc</span>
              <input
                className="input"
                type="number"
                min={1}
                max={300}
                inputMode="numeric"
                value={props.pdfPage}
                disabled={props.disabled}
                onChange={(event) => props.onPdfPage(Math.max(1, Math.min(300, Math.trunc(Number(event.target.value)) || 1)))}
              />
              <span className="hint">Mỗi lần đọc một trang. PDF nhiều trang: đổi số trang rồi chạy lại, hoặc chọn “Đọc toàn bộ chữ”.</span>
            </label>
          ) : null}

          {isPdf && props.docMode && props.docAllowed ? null : (
          <div className="field">
            <span id="schema-label">Loại chứng từ</span>
            <Segmented
              label="Loại chứng từ"
              value={props.schemaId}
              onChange={props.onSchema}
              disabled={props.disabled}
              options={[
                { value: "invoice_v1", label: "Hoá đơn GTGT" },
                { value: "receipt_v1", label: "Biên lai / phiếu" },
              ]}
            />
          </div>
          )}
        </>
      )}
    </Card>
  );
}
