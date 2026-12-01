#!/usr/bin/env python3
"""Render one PDF page to PNG with PyMuPDF.

Output protocol (stdout, JSON):
    {"pages": <page count>, "page": <rendered page, 1-based>, "png_base64": "..."}

Exit codes: 0 ok, 2 unusable input (bad page, encrypted or broken PDF),
3 PyMuPDF missing (a deployment problem, not the caller's).
"""

import argparse
import base64
import json
import sys

MAX_PAGES = 300
# Text stays legible at a 2048 px long edge; never rasterise past 300 dpi.
MAX_DPI = 300
POINTS_PER_INCH = 72


def fail(message: str, code: int = 2) -> None:
    print(message, file=sys.stderr)
    raise SystemExit(code)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pdf", required=True)
    parser.add_argument("--page", type=int, default=1)
    parser.add_argument("--max-long-edge", type=int, default=2048)
    args = parser.parse_args()
    if not 256 <= args.max_long_edge <= 4096:
        fail("--max-long-edge must be between 256 and 4096")

    try:
        import fitz  # PyMuPDF
    except ImportError:
        fail("PyMuPDF (import fitz) is required by this helper", 3)

    try:
        document = fitz.open(args.pdf)
    except Exception:  # noqa: BLE001 - any parse failure is unusable input
        fail("not a readable PDF")
    with document:
        if document.needs_pass:
            fail("PDF is password protected")
        pages = document.page_count
        if pages < 1 or pages > MAX_PAGES:
            fail(f"PDF must have between 1 and {MAX_PAGES} pages")
        if not 1 <= args.page <= pages:
            fail(f"page {args.page} is outside 1..{pages}")
        page = document[args.page - 1]
        width, height = page.rect.width, page.rect.height
        if width <= 0 or height <= 0:
            fail("page has no area")
        zoom = min(args.max_long_edge / max(width, height), MAX_DPI / POINTS_PER_INCH)
        pixmap = page.get_pixmap(matrix=fitz.Matrix(zoom, zoom), alpha=False)
        png = pixmap.tobytes("png")
    json.dump(
        {"pages": pages, "page": args.page, "png_base64": base64.b64encode(png).decode()},
        sys.stdout,
    )


if __name__ == "__main__":
    main()
