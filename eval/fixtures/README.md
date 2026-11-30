# Smoke fixtures — synthetic set

The 20 images named in `../manifest.json` are **synthetic**. They were rendered
from fictional data by `../synth/generate.py`. The tax ids start with `99`, which
is not a Vietnamese province code, so they cannot belong to a real company. Each
image carries the footer "Chứng từ tổng hợp dùng để kiểm thử – không có giá trị
pháp lý" ("synthetic test document, not legally valid").

| Slice | Entries | What it exercises |
|---|---|---|
| `clean` | `invoice-01`…`08` | A4 VAT invoice at 200 dpi, alternating sans/serif fonts |
| `phone_skew` | `invoice-09`…`12` (JPEG) | Tilt, perspective, uneven light, blur, noise |
| `small_text_table` | `receipt-01`…`04` | Narrow receipt, 19 px text, 4-column item table |
| `public_sample` | `receipt-05`…`08` | Simple receipts, safe to show in a public demo |

To regenerate (deterministic for the same seed and Pillow version):

```bash
uvx --with pillow==13.0.0 python eval/synth/generate.py
```

`eval/test_metrics.py` checks each file against the `sha256` in the manifest.

## Limits

- Results on this set are **pipeline smoke evidence only**. Clean renders are much
  easier than real photos, so do not report these scores as real-document quality.
- The set covers only DejaVu fonts, one invoice layout and one receipt layout.
- Real or private documents belong in a separate manifest outside Git, with
  ground truth taken from the actual document.
