import { useMemo, useState } from "react";
import type { DocPage, DocProgress, DocStart } from "../api";
import { formatSeconds } from "../format";
import { AlertIcon, CheckIcon, Spinner } from "./common";

const SOURCE_LABEL: Record<DocPage["source"], string> = {
  text_layer: "lớp chữ có sẵn",
  ocr: "OCR",
  failed: "lỗi",
};

function allText(pages: DocPage[]): string {
  return pages.map((page) => `--- Trang ${page.page} ---\n${page.text}`).join("\n\n");
}

function save(name: string, type: string, content: string) {
  const url = URL.createObjectURL(new Blob([content], { type }));
  const link = document.createElement("a");
  link.href = url;
  link.download = name;
  link.click();
  URL.revokeObjectURL(url);
}

export function DocumentPanel({
  start,
  progress,
  pages,
  onCancel,
}: {
  start: DocStart;
  progress: DocProgress | null;
  pages: DocPage[] | null;
  onCancel: () => void;
}) {
  const [filter, setFilter] = useState("");
  const [copied, setCopied] = useState(false);
  const shown = useMemo(() => {
    const needle = filter.trim().toLowerCase();
    return (pages ?? []).filter((page) => needle === "" || page.text.toLowerCase().includes(needle));
  }, [pages, filter]);

  const running = !progress || progress.status === "running";
  const done = progress?.pages_done ?? 0;
  const percent = start.pages_total > 0 ? Math.round((done / start.pages_total) * 100) : 100;
  const ocrLeft = Math.max(0, start.ocr_pages - (progress?.ocr_done ?? 0));

  async function copy() {
    try {
      await navigator.clipboard.writeText(allText(pages ?? []));
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
    } catch {
      /* clipboard can be blocked */
    }
  }

  return (
    <section className="card" aria-label="Kết quả">
      <div className={`verdict ${running ? "info" : progress?.status === "done" ? "ok" : "warn"}`} role="status" aria-live="polite">
        {running ? <Spinner /> : progress?.status === "done" ? <CheckIcon /> : <AlertIcon />}
        {running
          ? `Đang đọc… ${done}/${start.pages_total} trang`
          : progress?.status === "done"
            ? `Đã đọc ${start.pages_total} trang`
            : progress?.status === "cancelled"
              ? "Đã dừng"
              : "Dừng giữa chừng"}
      </div>
      <div
        className="meter"
        role="progressbar"
        aria-valuemin={0}
        aria-valuemax={start.pages_total}
        aria-valuenow={done}
        aria-label="Tiến độ đọc"
      >
        <span style={{ width: `${percent}%` }} />
      </div>

      <div className="facts">
        <span className="fact">
          Có lớp chữ <b>{start.text_layer_pages} trang</b> (không cần OCR)
        </span>
        <span className="fact">
          Trang quét <b>{start.ocr_pages}</b>
        </span>
        {progress ? (
          <span className="fact">
            Thời gian <b>{formatSeconds(progress.elapsed_ms)}</b>
          </span>
        ) : null}
        {running && ocrLeft > 0 ? (
          <span className="fact">
            Còn khoảng <b>{Math.ceil((ocrLeft * Math.max(1, start.estimated_seconds / Math.max(1, start.ocr_pages))) / 5) * 5} giây</b>
          </span>
        ) : null}
        {progress && progress.failed_pages > 0 ? (
          <span className="fact">
            Lỗi <b>{progress.failed_pages} trang</b>
          </span>
        ) : null}
      </div>

      {progress?.error ? <p className="notice error">Dừng vì lỗi: {progress.error}</p> : null}

      {running ? (
        <div className="result-actions">
          <button type="button" className="btn small" onClick={onCancel}>
            Dừng
          </button>
        </div>
      ) : null}

      {pages && pages.length > 0 ? (
        <>
          <label className="field">
            <span className="sr-only">Tìm trong văn bản</span>
            <input
              className="input"
              type="search"
              placeholder="Tìm trong văn bản…"
              value={filter}
              onChange={(event) => setFilter(event.target.value)}
            />
          </label>
          <div className="pages">
            {shown.map((page) => (
              <details key={page.page} open={shown.length <= 3}>
                <summary>
                  Trang {page.page}
                  <span className={`tag${page.source === "failed" ? " bad" : ""}`}>{SOURCE_LABEL[page.source]}</span>
                </summary>
                {page.source === "failed" ? (
                  <p className="notice error">Không đọc được trang này ({page.error}).</p>
                ) : (
                  <pre className="code">{page.text || "(trang trống)"}</pre>
                )}
              </details>
            ))}
            {shown.length === 0 ? <p className="hint">Không trang nào chứa “{filter}”.</p> : null}
          </div>
          <div className="result-actions">
            <button type="button" className="btn small" onClick={copy}>
              {copied ? "Đã sao chép" : "Sao chép toàn bộ"}
            </button>
            <button type="button" className="btn small" onClick={() => save("van-ban.txt", "text/plain", allText(pages))}>
              Tải .txt
            </button>
            <button
              type="button"
              className="btn small"
              onClick={() => save("van-ban.json", "application/json", JSON.stringify(pages, null, 2))}
            >
              Tải .json
            </button>
          </div>
        </>
      ) : null}
    </section>
  );
}
