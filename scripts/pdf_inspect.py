#!/usr/bin/env python3
"""Per-page text-layer report for a PDF (PyMuPDF).

Output (stdout, JSON):
    {"pages": [{"page": 1, "chars": 812, "usable": true, "text": "..."}, ...]}

A page is `usable` when its text layer has enough real characters and little
garbage (replacement or private-use glyphs from broken font encodings). Usable
pages need no OCR. Exit codes: 0 ok, 2 unusable input, 3 PyMuPDF missing.
"""

import argparse
import json
import sys

MAX_PAGES = 300
MIN_CHARS = 40
MAX_GARBAGE_RATIO = 0.2
# A real text layer uses many different characters; one repeated glyph (a missing-glyph
# placeholder) is not text.
MIN_DISTINCT_CHARS = 5


def fail(message: str, code: int = 2) -> None:
    print(message, file=sys.stderr)
    raise SystemExit(code)


def garbage(char: str) -> bool:
    code = ord(char)
    return code == 0xFFFD or 0xE000 <= code <= 0xF8FF or (code < 32 and char not in "\n\t\r")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pdf", required=True)
    args = parser.parse_args()
    try:
        import fitz  # PyMuPDF
    except ImportError:
        fail("PyMuPDF (import fitz) is required by this helper", 3)
    try:
        document = fitz.open(args.pdf)
    except Exception:  # noqa: BLE001
        fail("not a readable PDF")
    with document:
        if document.needs_pass:
            fail("PDF is password protected")
        if not 1 <= document.page_count <= MAX_PAGES:
            fail(f"PDF must have between 1 and {MAX_PAGES} pages")
        pages = []
        for index in range(document.page_count):
            text = document[index].get_text("text", sort=True).strip()
            real = [char for char in text if not char.isspace()]
            bad = sum(1 for char in real if garbage(char))
            usable = (
                len(real) >= MIN_CHARS
                and bad / max(len(real), 1) <= MAX_GARBAGE_RATIO
                and len(set(real)) >= MIN_DISTINCT_CHARS
            )
            pages.append({"page": index + 1, "chars": len(real), "usable": usable, "text": text if usable else ""})
    json.dump({"pages": pages}, sys.stdout)


if __name__ == "__main__":
    main()
