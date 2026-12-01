// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { MAX_UPLOAD_BYTES, UploadError, fileMime, formatBytes, kindOf, prepareUpload } from "../src/upload";

describe("upload helpers", () => {
  it("trusts a known type and falls back to the extension", () => {
    expect(fileMime({ type: "image/png", name: "a" })).toBe("image/png");
    expect(fileMime({ type: "", name: "scan.PDF" })).toBe("application/pdf");
    expect(fileMime({ type: "", name: "photo.jpeg" })).toBe("image/jpeg");
    expect(fileMime({ type: "text/plain", name: "a.txt" })).toBeNull();
    expect(fileMime({ type: "", name: "noext" })).toBeNull();
  });

  it("classifies PDFs apart from images", () => {
    expect(kindOf("application/pdf")).toBe("pdf");
    expect(kindOf("image/webp")).toBe("image");
  });

  it("formats sizes", () => {
    expect(formatBytes(500)).toBe("500 B");
    expect(formatBytes(2048)).toBe("2 KB");
    expect(formatBytes(3 * 1024 * 1024)).toBe("3,0 MB");
  });

  it("reads a small file as base64 without re-encoding it", async () => {
    const prepared = await prepareUpload(new File([new Uint8Array([1, 2, 3])], "a.png", { type: "image/png" }));
    expect(prepared).toMatchObject({ base64: "AQID", mime: "image/png", bytes: 3, kind: "image", downscaled: false });
  });

  it("refuses unsupported and oversized files", async () => {
    await expect(prepareUpload(new File(["x"], "a.txt", { type: "text/plain" }))).rejects.toMatchObject({
      code: "unsupported_file",
    });
    const big = new File([new Uint8Array(MAX_UPLOAD_BYTES + 1)], "big.pdf", { type: "application/pdf" });
    await expect(prepareUpload(big)).rejects.toBeInstanceOf(UploadError);
  });
});
