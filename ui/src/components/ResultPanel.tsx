import { useState } from "react";
import type { Verification } from "../api";
import {
  FIELD_LABELS,
  describeWarning,
  flaggedFields,
  formatAmount,
  formatDate,
  formatSeconds,
  reviewBadge,
} from "../format";
import { AlertIcon, CheckIcon, DocIcon, InfoIcon, Spinner } from "./common";

export interface ResultView {
  model: string;
  provider: string | null;
  latency_ms: number;
  needs_review: boolean;
  warnings: string[];
  structured: Record<string, unknown> | null;
  verification: Verification;
  vlm_passes: number;
  source_pages: number | null;
}

const FIELD_ORDER = [
  "supplier_name",
  "tax_id",
  "invoice_no",
  "issue_date",
  "buyer_name",
  "subtotal",
  "vat_rate",
  "vat_amount",
  "total_amount",
];

const DOCUMENT_TYPES: Record<string, string> = {
  invoice_vn: "Hoá đơn GTGT",
  receipt_vn: "Biên lai / phiếu thanh toán",
};

const PROVIDERS: Record<string, string> = {
  ollama: "GPU Modal (local model)",
  openai_compatible: "Model API",
};

function show(key: string, value: unknown, currency: unknown): string {
  if (value === null || value === undefined || value === "") return "—";
  const code = typeof currency === "string" ? currency : null;
  if (key === "issue_date") return formatDate(String(value));
  if (key === "total_amount" || key === "subtotal" || key === "vat_amount") {
    return formatAmount(value as number | string, code);
  }
  if (key === "vat_rate") return `${String(value).replace(/%$/, "")}%`;
  return String(value);
}

const ITEM_COLUMNS: [string, string][] = [
  ["name", "Tên hàng"],
  ["description", "Mô tả"],
  ["quantity", "SL"],
  ["unit", "ĐVT"],
  ["unit_price", "Đơn giá"],
  ["amount", "Thành tiền"],
];
const MONEY_COLUMNS = new Set(["unit_price", "amount"]);

function cell(column: string, value: unknown): string {
  if (value === null || value === undefined || value === "") return "—";
  if (MONEY_COLUMNS.has(column) && typeof value === "number") return formatAmount(value, null);
  return String(value);
}

function Items({ items }: { items: unknown[] }) {
  const rows = items.filter((row): row is Record<string, unknown> => typeof row === "object" && row !== null);
  if (rows.length === 0) return null;
  const present = new Set(rows.flatMap((row) => Object.keys(row)));
  // Known columns first, in reading order, then anything else the model returned.
  const columns = [
    ...ITEM_COLUMNS.map(([key]) => key).filter((key) => present.has(key)),
    ...Array.from(present).filter((key) => !ITEM_COLUMNS.some(([known]) => known === key)),
  ];
  const label = (column: string) => ITEM_COLUMNS.find(([key]) => key === column)?.[1] ?? column;
  return (
    <div className="items">
      <table>
        <caption className="sr-only">Dòng hàng</caption>
        <thead>
          <tr>
            {columns.map((column) => (
              <th key={column}>{label(column)}</th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map((row, index) => (
            <tr key={index}>
              {columns.map((column) => (
                <td key={column}>{cell(column, row[column])}</td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

export function ResultPanel({
  result,
  previewUrl,
  error,
  busy,
  elapsed,
  waitHint,
}: {
  result: ResultView | null;
  previewUrl: string | null;
  error: string | null;
  busy: boolean;
  elapsed: number;
  waitHint: string | null;
}) {
  const [view, setView] = useState<"fields" | "json">("fields");
  const [copied, setCopied] = useState(false);

  if (busy) {
    return (
      <section className="card" aria-label="Kết quả" aria-busy="true">
        <div className="verdict info" role="status" aria-live="polite">
          <Spinner />
          Đang phân tích… {elapsed} giây
        </div>
        <div className="progress" aria-hidden="true" />
        <p className="hint">{waitHint ?? "Thường mất 5–15 giây."}</p>
      </section>
    );
  }

  if (error) {
    return (
      <section className="card" aria-label="Kết quả">
        <p className="notice error" role="alert">
          {error}
        </p>
      </section>
    );
  }

  if (!result) {
    return (
      <section className="card" aria-label="Kết quả">
        <div className="empty">
          <DocIcon />
          <strong>Kết quả sẽ hiện ở đây</strong>
          <p>Chọn một tài liệu, chọn model rồi bấm “Trích xuất”. Bạn sẽ nhận các trường đã chuẩn hoá và cờ cần kiểm tra.</p>
        </div>
      </section>
    );
  }

  const fields = result.structured ?? {};
  const flagged = flaggedFields(result.warnings);
  const badge = reviewBadge(result.needs_review, result.warnings, result.verification);
  const rows = FIELD_ORDER.filter((key) => fields[key] !== null && fields[key] !== undefined && fields[key] !== "");
  const documentType = typeof fields.document_type === "string" ? DOCUMENT_TYPES[fields.document_type] : null;
  const items = Array.isArray(fields.line_items) ? (fields.line_items as unknown[]) : [];
  const json = JSON.stringify(result.structured, null, 2);

  async function copy() {
    try {
      await navigator.clipboard.writeText(json);
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
    } catch {
      /* clipboard can be blocked; the JSON tab still shows the text */
    }
  }

  function download() {
    const url = URL.createObjectURL(new Blob([json], { type: "application/json" }));
    const link = document.createElement("a");
    link.href = url;
    link.download = "ket-qua.json";
    link.click();
    URL.revokeObjectURL(url);
  }

  return (
    <section className="card" aria-label="Kết quả">
      <div className={`verdict ${badge.tone}`} role="status">
        {badge.tone === "ok" ? <CheckIcon /> : badge.tone === "warn" ? <AlertIcon /> : <InfoIcon />}
        {badge.label}
      </div>

      <div className="facts">
        <span className="fact">
          Model <b>{result.model}</b>
        </span>
        <span className="fact">
          Thời gian <b>{formatSeconds(result.latency_ms)}</b>
        </span>
        {result.provider ? (
          <span className="fact">
            Nguồn <b>{PROVIDERS[result.provider] ?? result.provider}</b>
          </span>
        ) : null}
        {result.vlm_passes > 1 ? <span className="fact">Đã đọc lại kỹ do phát hiện sai lệch</span> : null}
        {result.source_pages ? (
          <span className="fact">
            PDF <b>{result.source_pages} trang</b>
          </span>
        ) : null}
        {documentType ? (
          <span className="fact">
            Loại <b>{documentType}</b>
          </span>
        ) : null}
      </div>

      {result.warnings.length > 0 ? (
        <ul className="warnings">
          {result.warnings.map((warning) => (
            <li key={warning}>{describeWarning(warning)}</li>
          ))}
        </ul>
      ) : null}

      <div className="segmented" role="tablist" aria-label="Kiểu hiển thị">
        <button type="button" role="tab" aria-selected={view === "fields"} onClick={() => setView("fields")}>
          Các trường
        </button>
        <button type="button" role="tab" aria-selected={view === "json"} onClick={() => setView("json")}>
          JSON
        </button>
      </div>

      {view === "fields" ? (
        <div className={`result-grid${previewUrl ? " with-preview" : ""}`}>
          {previewUrl ? <img className="preview" src={previewUrl} alt="Tài liệu đã gửi" /> : null}
          <div>
            {rows.length > 0 ? (
              <table className="table">
                <tbody>
                  {rows.map((key) => (
                    <tr key={key} className={flagged.has(key) ? "flag" : undefined}>
                      <th scope="row">{FIELD_LABELS[key] ?? key}</th>
                      <td>
                        {show(key, fields[key], fields.currency)}
                        {flagged.has(key) ? <span className="flag-mark">⚠ cần kiểm tra</span> : null}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            ) : (
              <p className="notice warn">Không đọc được trường nào. Thử ảnh rõ hơn hoặc model khác.</p>
            )}
          </div>
        </div>
      ) : (
        <pre className="code" aria-label="Kết quả JSON">{json}</pre>
      )}

      {view === "fields" && items.length > 0 ? <Items items={items} /> : null}

      <div className="result-actions">
        <button type="button" className="btn small" onClick={copy}>
          {copied ? "Đã sao chép" : "Sao chép JSON"}
        </button>
        <button type="button" className="btn small" onClick={download}>
          Tải JSON
        </button>
      </div>
    </section>
  );
}
