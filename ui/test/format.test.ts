import { describe, expect, it } from "vitest";
import { describeWarning, flaggedFields, formatAmount, formatDate, reviewBadge } from "../src/format";

describe("formatAmount", () => {
  it("formats VND amount", () => {
    expect(formatAmount(1250000, "VND")).toBe("1.250.000 VND");
  });

  it("rounds VND to the nearest dong", () => {
    expect(formatAmount(1250000.6, "VND")).toBe("1.250.001 VND");
  });

  it("keeps non-VND fractions", () => {
    expect(formatAmount(1234.5, "USD")).toBe("1,234.5 USD");
  });

  it("coerces numeric strings before formatting", () => {
    expect(formatAmount("1250000", "VND")).toBe("1.250.000 VND");
    expect(formatAmount("12.5", "USD")).toBe("12.5 USD");
    expect(formatAmount("not-a-number", "USD")).toBe("—");
  });

  it("renders a dash for missing amounts", () => {
    expect(formatAmount(null, "VND")).toBe("—");
    expect(formatAmount(undefined, "VND")).toBe("—");
    expect(formatAmount(Number.NaN, "VND")).toBe("—");
  });
});

describe("formatDate", () => {
  it("formats an ISO date as day-first", () => {
    expect(formatDate("2026-11-26")).toBe("26/11/2026");
  });

  it("formats an ISO timestamp as day-first", () => {
    expect(formatDate("2026-11-26T10:30:00Z")).toBe("26/11/2026");
  });

  it("passes through an already normalized date", () => {
    expect(formatDate("26/11/2026")).toBe("26/11/2026");
  });

  it("renders a dash for missing or invalid dates", () => {
    expect(formatDate(null)).toBe("—");
    expect(formatDate("not-a-date")).toBe("—");
  });
});

describe("reviewBadge", () => {
  it("marks needs-review results", () => {
    expect(reviewBadge(true, ["total_amount missing"])).toEqual({
      label: "Cần kiểm tra",
      tone: "warn",
    });
  });

  it("does not claim an OCR check that did not run", () => {
    expect(reviewBadge(false, [])).toEqual({ label: "Chưa đối chiếu OCR", tone: "info" });
  });

  it("marks OCR-corroborated clean results", () => {
    expect(reviewBadge(false, [], "ocr_corroborated")).toEqual({
      label: "Đã đối chiếu OCR",
      tone: "ok",
    });
  });
});

describe("diacritics warning", () => {
  it("is shown in Vietnamese and marks the supplier row", () => {
    const warning = "supplier_name diacritics differ from OCR text";
    expect(describeWarning(warning)).toBe("Nhà cung cấp: dấu khác với OCR, hãy đối chiếu với tài liệu");
    expect(flaggedFields([warning]).has("supplier_name")).toBe(true);
  });
});
