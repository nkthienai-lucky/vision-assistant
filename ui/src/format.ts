export interface ReviewBadge {
  label: string;
  tone: "ok" | "warn";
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

export function reviewBadge(needsReview: boolean, warnings: string[]): ReviewBadge {
  if (needsReview || warnings.length > 0) {
    return { label: "Cần kiểm tra", tone: "warn" };
  }
  return { label: "Đã kiểm tra", tone: "ok" };
}
