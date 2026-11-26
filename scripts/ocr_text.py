#!/usr/bin/env python3
"""Extract a PDF text layer with PyMuPDF.

Output protocol (stdout, JSON):
    {"text": "...", "confidence_hint": 0.0..1.0}

confidence_hint is the fraction of pages with at least one non-blank text line.
It is a hint about the existing text layer, not OCR recognition confidence.
"""

import argparse
import json
import sys
from pathlib import Path

MIN_DPI = 200
MAX_DPI = 250


def build_command(path: str, dpi: int) -> list[str]:
    """Return a wrapper command whose rasterization DPI stays in 200..300."""
    bounded_dpi = min(max(int(dpi), MIN_DPI), MAX_DPI)
    return [
        sys.executable,
        str(Path(__file__).resolve()),
        "--pdf",
        path,
        "--max-dpi",
        str(bounded_dpi),
    ]


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pdf", required=True, help="path to the PDF to inspect")
    parser.add_argument(
        "--max-dpi",
        type=int,
        default=MAX_DPI,
        help=f"upper bound for any page rasterization (1..{MAX_DPI})",
    )
    return parser.parse_args()


def fail(message: str) -> None:
    print(message, file=sys.stderr)
    raise SystemExit(2)


def main() -> None:
    args = parse_args()
    if not 1 <= args.max_dpi <= MAX_DPI:
        fail(f"--max-dpi must be between 1 and {MAX_DPI}")

    try:
        import fitz  # PyMuPDF
    except ImportError:
        fail("PyMuPDF (import fitz) is required by this helper")

    try:
        document = fitz.open(args.pdf)
    except Exception as exc:
        fail(f"could not open PDF: {exc}")

    page_text = []
    try:
        for page in document:
            page_text.append(page.get_text("text").strip())
    except Exception as exc:
        fail(f"could not extract text layer: {exc}")
    finally:
        document.close()

    pages_with_text = sum(1 for text in page_text if text)
    confidence = pages_with_text / len(page_text) if page_text else 0.0
    print(json.dumps({"text": "\n\n".join(page_text), "confidence_hint": confidence}))


if __name__ == "__main__":
    main()
