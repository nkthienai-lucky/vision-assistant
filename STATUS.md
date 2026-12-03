# Trạng thái hiện tại — vision-assistant

Last updated: 2026-12-03 (added internal service-binding endpoint `/v1/internal/analyze`; see `git log -1`)

Khi đổi code, cập nhật: README.md, STATUS.md, LESSONS.md, .env.example, comment trong wrangler/modal, roadmap docs
(`AI-Engineer-Roadmap/docs/cores/04-VLM/06-project-vision-assistant.md`, `07-resources-and-common-pitfalls.md`).

## Đang chạy (deploy)

| Thành phần | Giá trị |
|---|---|
| Demo công khai | https://vision-assistant-demo.khackho01125.workers.dev |
| Worker | `vision-assistant-demo` (`wrangler deploy --env demo`, cấu hình `edge/wrangler.jsonc`) |
| D1 | `vision-assistant-demo-db` (bảng `demo_usage`) |
| GPU gateway | Modal app `vision-assistant-gateway` (`modal/gateway_app.py`), `max_containers=1`, tắt sau 120 s rảnh |
| Modal Volume | `vision-assistant-cuda-cache` (cache JIT CUDA) |
| Secret Modal | `vision-gateway-demo` (khoá `GATEWAY_AUTH_TOKEN`) |
| Secret Worker | `DEMO_GATEWAY_URL`, `DEMO_GATEWAY_TOKEN`, `DEMO_API_KEY`, `DEMO_API_BASE_URL`, `DEMO_API_MODEL`, `INTERNAL_SERVICE_TOKEN` |
| Biến tuỳ chọn | `DEMO_API_DAILY_LIMIT` (mặc định 100/ngày), `DEMO_MAX_OCR_PAGES` (mặc định 30), `INTERNAL_DAILY_LIMIT` (mặc định 50/ngày) |

Trạng thái git: xem `git status -sb`; nhật ký thay đổi ở `git log --oneline`.

## Chạy được (đã đo, 2026-12-01, qua URL công khai)

- 6 ảnh mẫu x 3 model, có verify, so với nhãn: Gemma local 5/6 đúng hoàn toàn (4–12 s); preset API 6/6 (5–19 s);
  API tự nhập 6/6 (5–19 s). Lỗi duy nhất: một dấu ở `supplier_name` của receipt-06, không bị gắn cờ.
- Tải lên 2 ảnh x 3 model khớp kết quả ảnh mẫu.
- Đọc toàn bộ PDF quét 20 trang (ghép từ 20 fixture, 2.9 MB): gateway 61 s, 3.1 s/trang, 71 s tổng, 0 trang lỗi.
  Theo nhãn: `tax_id` 14/14, total 20/20, ngày 20/20, tên 17/20 (invoice-02, invoice-08, receipt-07; so khớp bỏ dấu).
- PDF quét 29 trang (sát trần 30; 20 fixture + 9 lặp, 4.5 MB): gateway 85 s, 2.9 s/trang, 101 s tổng, 0 trang lỗi; tax_id 23/23, total 29/29, ngày 29/29, tên 24/29.
- PDF 40 trang có lớp chữ: 5.3 s, 0 OCR. PDF 6 trang (2 quét): 12.9 s lần đầu, 5.5 s khi ấm. 31 trang quét: `too_many_pages` (413). Trang 3–5 chạy đúng. Job id lạ: `job_not_found`.
- Gateway local (RTX 5060): model từ xa chạy khi có đồng ý; `local_strict` -> 403 `policy_denied`; khoá sai -> 502 `remote_auth_failed`; base_url 127.0.0.1 -> 400 `remote_model_rejected`; khoá không có trong log. Request local đầu tiên 67 s (nạp model nguội).
- UI end-to-end bằng Chromium headless: 11/11 bước, 0 lỗi console (chi tiết ở README).
- Test: `cargo test` xanh (gồm `tests/remote_model.rs`, `pdf_input.rs`, `documents.rs`), clippy/fmt sạch, edge vitest 51 pass (bao gồm `/v1/internal/analyze` auth + daily quota), ui vitest 60 pass.

## Chưa xác minh / còn mở

- Chưa có bộ chứng từ thật có nhãn; mọi số đo là dữ liệu tổng hợp.
- PDF có lớp chữ số thật (dấu tiếng Việt, bảng) chưa thử; chỉ có PDF ASCII tạo tay.
- PyMuPDF chưa cài local, render PDF local chưa thử (code được test bằng script giả qua biến môi trường).
- Chưa thử trên điện thoại thật (mới giả lập 390 px).
- Khoá API preset từng bị dán vào chat hai lần: chủ dự án cần xoay khoá rồi `wrangler secret put DEMO_API_KEY --env demo`.
- Đã vá 2026-12-01: rate limit tuyến job (D1, 120/phút/IP), giới hạn 6 lượt/phút/IP bằng bộ đếm D1 (binding Rate Limiting của Cloudflare KHÔNG chặn trong phép đo burst 12 request nên không dựa vào nó), hạn mức ngày giữ chặt (huỷ job và hoàn khi vượt). Còn hở: Worker timeout sau khi gateway đã nhận job thì chỉ tính một lượt.
- Luồng job riêng tư R2 + Queue không có consumer, không deploy (R2 chưa bật).

## Deploy lại

```bash
modal secret create vision-gateway-demo --from-json <file có GATEWAY_AUTH_TOKEN>   # lần đầu
modal deploy modal/gateway_app.py
cd ui && npm run build && cd ../edge
npx wrangler d1 migrations apply vision-assistant-demo-db --env demo --remote
npx wrangler deploy --env demo
```

Secret Worker đặt bằng `npx wrangler secret put <TÊN> --env demo` (chi tiết ở README, mục "Demo công khai").
Không ghi giá trị secret vào repo, log hay chat.

## Chạy lại test thật

```bash
bash scripts/validate_all.sh                       # SKIPPED không phải PASS
VLM_MODEL=gemma4:e4b bash scripts/smoke_local.sh   # cần Ollama + gateway local
bash scripts/smoke_modal.sh                        # smoke qua gateway Modal (xem đầu script để biết biến cần)
VISION_ASSISTANT_GATEWAY=http://127.0.0.1:8080 python3 eval/run_eval.py \
  --provider ollama --manifest eval/manifest.json --verify --output eval/results/x.json
```

Test live: gọi `GET /v1/demo/status` trước để đánh thức GPU, rồi `POST /v1/demo/analyze` hoặc
`POST /v1/demo/document`. Gọi thẳng vào GPU đang ngủ sẽ lỗi. Để chạy UI headless dùng Chromium snap
(tệp nằm dưới `~/snap/chromium/common`); Chromium của Playwright thiếu thư viện hệ thống.

## Giới hạn đã biết

- Ưu tiên GPU: request tương tác chờ tối đa 20 s khi có job tài liệu và job nhường giữa các trang (đã đo 2026-12-01: job 29 trang quét + request chen ngang giữa chừng -> request chạy được sau 14.8 s gồm thời gian chờ, job vẫn xong 29/29 trong 84.4 s). Nhiều request tương tác cùng lúc vẫn xếp hàng một-một.

- OCR trang quét ~3 s/trang; 200 trang quét 10+ phút, vượt trần demo 30 trang.
- Job đọc tài liệu nằm trong bộ nhớ gateway, mất khi container khởi động lại (giữ 30 phút, tối đa 2 chạy, 16 giữ lại).
- Gateway chạy một job GPU tại một thời điểm: lúc đang OCR, lượt tương tác nhận `gpu_saturated`.
- Gemma vẫn sai dấu tên nhà cung cấp mà không gắn cờ; verify OCR không bắt loại lỗi này.
- Cold start Modal 29–162 s; GPU L4/A10G/T4 tuỳ chỗ trống.

## Việc tiếp theo (xếp hạng)

1. Xoay khoá API preset (an toàn, việc của chủ dự án).
2. Thu thập bộ chứng từ thật có nhãn (có sự đồng ý) và đo lại; chưa có nó thì mọi tuyên bố chất lượng đều là smoke.
3. Thử PDF số thật có dấu tiếng Việt và bảng; cài PyMuPDF local để test render.
4. Gắn cờ nghi ngờ cho tên có dấu (ví dụ chạy lại bằng model API khi cần) để giảm lỗi dấu im lặng.
5. Lưu job đọc tài liệu ngoài bộ nhớ nếu cần tài liệu dài hoặc chịu khởi động lại.
6. Thử trên điện thoại thật.
7. (Tuỳ chọn) Đo thật engine OCR nhanh hơn trên GPU/CPU rẻ nếu cần tránh Ollama: xem 'Khảo sát engine OCR' bên dưới.

## Kiểm tra Python và PDF thật (uv)

Ngày 2026-12-01 (dùng `uv`, venv nằm ngoài repo).

- Test Python: `uv run --no-project --with pytest --with pydantic --with jsonschema -- pytest -q -p no:cacheprovider eval modal scripts tests` -> 71 passed (eval/modal/scripts 60, tests/*.py 11). `scripts/validate_all.sh` tự dùng lệnh này khi `python3` không import được pytest/pydantic/jsonschema; không có cả hai thì SKIPPED (không tính là PASS).
- Lỗi test đã sửa: `scripts/smoke_local.sh` kill subshell lấy mẫu VRAM nhưng để mồ côi tiến trình `sleep 1` con (tối đa 1 s), làm `test_multi_gpu_sampler_reports_peak_and_child_exits_after_request` fail lúc có lúc không. Đã thêm `stop_sampler` kill cả con; 5 lần chạy liên tiếp đều qua.
- PDF thật (PyMuPDF trong venv uv, font DejaVuSans): PDF 5 trang gồm hoá đơn tiếng Việt có dấu + bảng kẻ, trang số thường, trang text rác, trang chỉ ảnh (invoice-01.png), trang U+FFFD. `pdf_inspect.py`: trang 1-2 `usable=true`, giữ nguyên văn có dấu (tên NCC, MST, dòng hàng, tổng `3.932.500 đồng`); trang rác/ảnh `usable=false`. `render_pdf.py` ra PNG 1448x2048 (cạnh dài 2048); trang 9 hoặc 0 -> exit 2 "page N is outside 1..5"; file không phải PDF -> exit 2.
- Gateway thật (release, PORT=18080, VLM_MODEL=x OCR_MODEL=x GATEWAY_WARMUP=0, `python3` = venv): POST /v1/documents với PDF 2 trang số -> 202, 0 trang OCR, progress `done`, result `source=text_layer` khớp từng ký tự với `pdf_inspect`. Với PDF trộn, `max_ocr_pages=1` -> 413 `too_many_pages`. Chưa chạy OCR thật (không dùng GPU/Ollama).
- Đã sửa sau đó: trang có text layer chỉ là một ký tự lặp lại (glyph thiếu, ví dụ U+14FC) giờ bị loại (`MIN_DISTINCT_CHARS = 5`); kiểm lại bằng PyMuPDF thật: trang 5 của PDF thử (49 ký tự cùng một glyph) -> `usable=false`, hai trang chữ thật vẫn đúng. Còn lại: `import fitz` in FutureWarning ra stderr (vô hại).

## Khảo sát engine OCR (2026-12-01, chỉ đo, không tích hợp)

20 ảnh test, CPU 16 nhân, so với glm-ocr (GPU, 3.1 s/trang; mã số thuế 14/14, tổng 20/20, ngày 20/20, tên 17/20 bỏ dấu):

| Engine | s/trang | MST | Tổng | Ngày | Tên ≥80% bỏ dấu | Tên ≥80% giữ dấu |
|---|---|---|---|---|---|---|
| rapidocr-onnxruntime (model zh/en có sẵn) | 2.8 | 14/14 | 20/20 | 20/20 | 18/20 | 0/20 |
| rapidocr 3.10 + rec latin PP-OCRv5 | 2.7 | 14/14 | 20/20 | 8/20 (20/20 nếu nới regex) | 17/20 | 2/20 |
| easyocr `vi` | 11.8 | 14/14 | 19/20 | 16/20 | 20/20 | 19/20 |
| paddleocr `vi` | 19.9 | 14/14 | 20/20 | 20/20 | 13/20 | 2/20 |

Kết luận: không engine nào thay được glm-ocr cho chữ có dấu; chỉ easyocr giữ dấu (19/20) nhưng chậm gấp ~4 và sai ngày/tổng. rapidocr đọc số tốt (MST, tổng, ngày) trong 2.7 s CPU nên chỉ đáng làm vòng sàng nhanh (đủ MST/tổng/ngày thì khỏi gọi glm-ocr), nhưng tiết kiệm thời gian nhỏ vì glm-ocr đã ~3 s/trang trên GPU. Dữ liệu sạch và tổng hợp, ảnh nhiễu có thể kém hơn. Tesseract không có trên máy (chưa đo); VietOCR chưa thử. Số liệu thô: scratchpad của phiên (có thể đã bị dọn).
