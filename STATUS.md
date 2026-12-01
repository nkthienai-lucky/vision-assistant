# Trạng thái hiện tại — vision-assistant

Last updated: 2026-12-01, after commit 4356f51 (review fixes and docs in the next commit; see `git log`)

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
| Secret Worker | `DEMO_GATEWAY_URL`, `DEMO_GATEWAY_TOKEN`, `DEMO_API_KEY`, `DEMO_API_BASE_URL`, `DEMO_API_MODEL` |
| Biến tuỳ chọn | `DEMO_API_DAILY_LIMIT` (mặc định 100/ngày), `DEMO_MAX_OCR_PAGES` (mặc định 30) |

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
- Test: `cargo test` xanh (gồm `tests/remote_model.rs`, `pdf_input.rs`, `documents.rs`), clippy/fmt sạch, edge vitest 46 pass, ui vitest 60 pass.

## Chưa xác minh / còn mở

- Chưa có bộ chứng từ thật có nhãn; mọi số đo là dữ liệu tổng hợp.
- PDF có lớp chữ số thật (dấu tiếng Việt, bảng) chưa thử; chỉ có PDF ASCII tạo tay.
- PyMuPDF chưa cài local, render PDF local chưa thử (code được test bằng script giả qua biến môi trường).
- Chưa thử trên điện thoại thật (mới giả lập 390 px).
- Khoá API preset từng bị dán vào chat hai lần: chủ dự án cần xoay khoá rồi `wrangler secret put DEMO_API_KEY --env demo`.
- Hai lỗ hổng chi phí chưa vá ở Worker (opus review 2026-12-01): `GET/DELETE /v1/demo/document/{id}` không bị rate limit (chỉ khó đoán id), và hạn mức ngày có thể vượt tối đa `DEMO_MAX_OCR_PAGES` mỗi job vì trang quét được tính sau khi job được nhận.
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
7. Vá hai lỗ hổng chi phí ở Worker (rate limit cho tuyến job, giữ trước `max_ocr_pages` trong hạn mức).
