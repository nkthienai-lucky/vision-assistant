export interface ReviewBadge {
  label: string;
  tone: "ok" | "warn" | "info";
}

/** Format a currency amount; VND is rounded to whole dong with dot grouping. */
export function formatAmount(
  value: number | string | null | undefined,
  currency: string | null | undefined,
): string {
  if (typeof value === "string") {
    const trimmed = value.trim();
    if (trimmed === "") {
      return "—";
    }
    value = Number(trimmed);
  }
  if (typeof value !== "number" || !Number.isFinite(value)) {
    return "—";
  }
  const code = typeof currency === "string" ? currency.toUpperCase() : "";
  if (code === "VND") {
    const rounded = value === 0 ? 0 : Math.round(Math.abs(value)) * Math.sign(value);
    const grouped = new Intl.NumberFormat("de-DE", {
      maximumFractionDigits: 0,
      useGrouping: true,
    }).format(rounded);
    return `${grouped} VND`;
  }
  const formatted = new Intl.NumberFormat("en-US", {
    maximumFractionDigits: 2,
    useGrouping: true,
  }).format(value);
  return code ? `${formatted} ${code}` : formatted;
}

/** Format an ISO date/timestamp as dd/mm/yyyy; already-VN dates pass through. */
export function formatDate(value: string | null | undefined): string {
  if (!value) {
    return "—";
  }
  if (/^\d{2}\/\d{2}\/\d{4}$/.test(value)) {
    return value;
  }
  const match = /^(\d{4})-(\d{2})-(\d{2})/.exec(value);
  if (!match) {
    return "—";
  }
  const [, year, month, day] = match;
  return `${day}/${month}/${year}`;
}

export function reviewBadge(
  needsReview: boolean,
  warnings: string[],
  verification: "not_verified" | "ocr_corroborated" = "not_verified",
): ReviewBadge {
  if (needsReview || warnings.length > 0) {
    return { label: "Cần kiểm tra", tone: "warn" };
  }
  if (verification === "ocr_corroborated") {
    return { label: "Đã đối chiếu OCR", tone: "ok" };
  }
  // Schema-valid but not checked against the document text: say so.
  return { label: "Chưa đối chiếu OCR", tone: "info" };
}

export const FIELD_LABELS: Record<string, string> = {
  buyer_name: "Người mua",
  supplier_name: "Nhà cung cấp",
  issue_date: "Ngày",
  total_amount: "Tổng tiền",
  currency: "Tiền tệ",
  tax_id: "Mã số thuế",
  invoice_no: "Số hoá đơn",
  subtotal: "Cộng tiền hàng",
  vat_rate: "Thuế suất",
  vat_amount: "Tiền thuế",
  document_type: "Loại chứng từ",
};

/** Fields a warning mentions, so the result table can mark exactly those rows. */
export function flaggedFields(warnings: string[]): Set<string> {
  const flagged = new Set<string>();
  for (const warning of warnings) {
    for (const key of Object.keys(FIELD_LABELS)) {
      if (new RegExp(`\\b${key}\\b`).test(warning)) flagged.add(key);
    }
    if (/total/i.test(warning) && /mismatch|differs|sum/i.test(warning)) {
      flagged.add("total_amount");
    }
  }
  return flagged;
}

/** Gateway warnings name a field only; render them in Vietnamese. */
export function describeWarning(warning: string): string {
  const corroborated = /^(\w+) not corroborated by OCR text$/.exec(warning);
  if (corroborated) {
    return `${FIELD_LABELS[corroborated[1]] ?? corroborated[1]}: không khớp với OCR`;
  }
  const diacritics = /^(\w+) diacritics differ from OCR text$/.exec(warning);
  if (diacritics) {
    return `${FIELD_LABELS[diacritics[1]] ?? diacritics[1]}: dấu khác với OCR, hãy đối chiếu với tài liệu`;
  }
  const invalid = /^invalid (\w+)$/.exec(warning);
  if (invalid) {
    return `${FIELD_LABELS[invalid[1]] ?? invalid[1]}: giá trị không hợp lệ`;
  }
  if (/total/i.test(warning) && /mismatch|differs|sum/i.test(warning)) {
    return "Tổng tiền không khớp cộng tiền hàng + thuế";
  }
  if (/^schema \S+ version \S+ (validation failed|unavailable)/.test(warning)) {
    return "Kết quả thiếu trường bắt buộc hoặc sai kiểu dữ liệu";
  }
  if (warning.startsWith("structured output not validated")) {
    return "Kết quả chưa được kiểm tra theo schema";
  }
  return warning;
}

const ERROR_MESSAGES: Record<string, string> = {
  gpu_saturated: "GPU đang bận xử lý yêu cầu khác. Thử lại sau vài giây.",
  gpu_preflight: "GPU không đủ bộ nhớ trống. Đóng ứng dụng khác đang dùng GPU rồi thử lại.",
  gateway_unreachable: "Không kết nối được gateway. Kiểm tra gateway và Ollama đang chạy.",
  gateway_timeout: "Gateway xử lý quá lâu và đã hết thời gian chờ.",
  ocr_timeout: "OCR quá thời gian chờ.",
  ocr_failed: "Bước OCR thất bại. Kiểm tra model OCR trong Ollama.",
  vlm_timeout: "Model đọc ảnh quá thời gian chờ.",
  vlm_failed: "Model đọc ảnh thất bại. Kiểm tra Ollama và VLM_MODEL.",
  output_truncated: "Model trả lời quá dài và bị cắt. Thử lại hoặc dùng model khác.",
  invalid_model_output: "Model trả về dữ liệu không đọc được. Thử lại.",
  invalid_request: "Ảnh hoặc yêu cầu không hợp lệ (định dạng, kích thước hoặc chế độ bảo mật).",
  internal_error: "Lỗi nội bộ của gateway.",
  invalid_gateway_response: "Gateway trả về dữ liệu không đúng định dạng.",
  gateway_error: "GPU cloud gặp lỗi khi xử lý. Thử lại sau ít phút.",
  policy_denied:
    "Gateway đang dùng model API bên ngoài. Tick ô “Cho phép gửi ảnh tới model API bên ngoài” nếu bạn đồng ý gửi ảnh này lên cloud.",
  rate_limited: "Bạn chạy demo quá nhanh. Đợi khoảng 1 phút rồi thử lại.",
  daily_limit_reached: "Demo đã hết lượt chạy GPU của hôm nay. Quay lại vào ngày mai.",
  demo_unavailable: "Demo GPU chưa được cấu hình trên máy chủ này.",
  unknown_sample: "Ảnh mẫu không hợp lệ.",
  too_many_pages:
    "PDF có quá nhiều trang quét cần OCR cho demo (tối đa 30 trang quét mỗi lần). Chọn khoảng trang nhỏ hơn; trang đã có lớp chữ không tính.",
  documents_busy: "Demo đang đọc tài liệu khác. Thử lại sau ít phút.",
  job_not_found: "Công việc đã hết hạn hoặc máy chủ đã khởi động lại. Chạy lại tài liệu.",
  ocr_unavailable: "OCR liên tiếp thất bại nên dừng. Thử lại sau.",
  file_too_large: "Tệp quá lớn. Giới hạn 8 MB mỗi tệp.",
  unsupported_file: "Chỉ nhận ảnh PNG, JPEG, WEBP hoặc tệp PDF.",
  unreadable_file: "Không đọc được tệp này. Thử chọn lại.",
  invalid_pdf: "Không đọc được trang PDF này. Kiểm tra số trang, hoặc tệp có đặt mật khẩu không.",
  invalid_image: "Không đọc được ảnh. Thử ảnh khác hoặc chụp lại rõ hơn.",
  invalid_model: "Thông tin model API chưa đúng. Cần địa chỉ https, tên model và (thường) khoá API.",
  model_unavailable: "Model API này chưa được cấu hình trên demo.",
  api_daily_limit_reached: "Model API của demo đã hết lượt hôm nay. Dùng model GPU hoặc tự nhập khoá API của bạn.",
  remote_model_rejected:
    "Địa chỉ model API bị từ chối. Chỉ nhận địa chỉ https công khai (không phải địa chỉ nội bộ).",
  remote_auth_failed: "Nhà cung cấp từ chối khoá API. Kiểm tra lại khoá và quyền truy cập model.",
  remote_rate_limited: "Nhà cung cấp API đang giới hạn tốc độ. Đợi một lát rồi thử lại.",
  request_failed: "Yêu cầu thất bại.",
};

export function errorMessage(code: string): string {
  return ERROR_MESSAGES[code] ?? code;
}

/** Milliseconds as Vietnamese seconds with one decimal, e.g. 8292 -> "8,3 giây". */
export function formatSeconds(ms: number): string {
  return `${(ms / 1000).toFixed(1).replace(".", ",")} giây`;
}
