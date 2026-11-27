# Smoke fixtures — assets required

This directory must hold the 20 frozen images named in `../manifest.json`
(`invoice-01.png` … `receipt-08.png`). None are committed, because the
smoke set has to be either privacy-safe public samples or documents the
owner is allowed to test with.

Rules for filling this directory:

1. Add the file at the exact path from the manifest.
2. Fill `ground_truth` for that entry from the real document — every field,
   including explicit `null` for values that are genuinely absent.
3. Flip `status` from `needs_asset` to `ready`.
4. Never substitute a generated or renamed image and call it a real sample;
   the harness scores against the ground truth you write here.

Until every entry is `ready`, `python eval/run_eval.py …` exits with code 2
and reports the skipped entries. That exit code is the honest answer: there
is no quality claim to make yet.
