/** Largest file the demo accepts, measured after any downscaling. */
export const MAX_UPLOAD_BYTES = 8 * 1024 * 1024;
export const ACCEPT_ATTR = "image/png,image/jpeg,image/webp,application/pdf";
/** Photos above this are shrunk in the browser: faster upload, same legibility. */
const DOWNSCALE_OVER_BYTES = 1_500_000;
const MAX_LONG_EDGE = 2048;

export type UploadKind = "image" | "pdf";

export interface PreparedUpload {
  base64: string;
  mime: string;
  bytes: number;
  kind: UploadKind;
  /** True when the browser re-encoded the photo to a smaller JPEG. */
  downscaled: boolean;
}

const IMAGE_TYPES = ["image/png", "image/jpeg", "image/webp"];
const EXTENSIONS: Record<string, string> = {
  png: "image/png",
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  webp: "image/webp",
  pdf: "application/pdf",
};

/** The file's MIME type, falling back to its extension (some browsers leave type empty). */
export function fileMime(file: { type: string; name: string }): string | null {
  if (file.type) return IMAGE_TYPES.includes(file.type) || file.type === "application/pdf" ? file.type : null;
  const extension = file.name.split(".").pop()?.toLowerCase() ?? "";
  return EXTENSIONS[extension] ?? null;
}

export function kindOf(mime: string): UploadKind {
  return mime === "application/pdf" ? "pdf" : "image";
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(0)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1).replace(".", ",")} MB`;
}

export class UploadError extends Error {
  constructor(readonly code: "unsupported_file" | "file_too_large" | "unreadable_file") {
    super(code);
  }
}

function readAsBase64(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(new UploadError("unreadable_file"));
    reader.onload = () => {
      const text = String(reader.result);
      resolve(text.slice(text.indexOf(",") + 1));
    };
    reader.readAsDataURL(blob);
  });
}

/** Re-encode a large photo as JPEG at most 2048 px on the long side; null if the browser cannot. */
async function downscale(file: File): Promise<Blob | null> {
  if (typeof createImageBitmap !== "function" || typeof document === "undefined") return null;
  try {
    const bitmap = await createImageBitmap(file);
    const scale = Math.min(1, MAX_LONG_EDGE / Math.max(bitmap.width, bitmap.height));
    if (scale === 1 && file.size <= DOWNSCALE_OVER_BYTES * 2) {
      bitmap.close();
      return null;
    }
    const canvas = document.createElement("canvas");
    canvas.width = Math.max(1, Math.round(bitmap.width * scale));
    canvas.height = Math.max(1, Math.round(bitmap.height * scale));
    const context = canvas.getContext("2d");
    if (!context) {
      bitmap.close();
      return null;
    }
    context.fillStyle = "#ffffff";
    context.fillRect(0, 0, canvas.width, canvas.height);
    context.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
    bitmap.close();
    return await new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, "image/jpeg", 0.9));
  } catch {
    return null;
  }
}

/** Validate a picked file and turn it into the base64 the API takes. */
export async function prepareUpload(file: File): Promise<PreparedUpload> {
  const mime = fileMime(file);
  if (!mime) throw new UploadError("unsupported_file");
  const kind = kindOf(mime);
  let blob: Blob = file;
  let outMime = mime;
  let downscaled = false;
  if (kind === "image" && file.size > DOWNSCALE_OVER_BYTES) {
    const smaller = await downscale(file);
    if (smaller && smaller.size < file.size) {
      blob = smaller;
      outMime = "image/jpeg";
      downscaled = true;
    }
  }
  if (blob.size > MAX_UPLOAD_BYTES) throw new UploadError("file_too_large");
  return { base64: await readAsBase64(blob), mime: outMime, bytes: blob.size, kind, downscaled };
}
