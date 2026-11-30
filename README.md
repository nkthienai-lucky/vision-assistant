# Vision Assistant — VLM trích xuất hoá đơn tiếng Việt

Single-user portfolio project: nhận **ảnh** hoá đơn, trích xuất JSON có schema,
kiểm chứng bằng luật deterministic, và so sánh chất lượng giữa các provider.
PDF chưa được nối vào pipeline (xem Hạn chế).

- **Control plane:** Rust + Axum (private, mặc định loopback, chỉ ra ngoài qua Tunnel).
- **Public edge:** Cloudflare Worker + D1 + Queue + R2 presigned upload.
- **Inference:** Ollama / llama-server (local), Modal GPU (demo công khai).
- **Validation:** JSON Schema v1 + business rules, mọi output có `needs_review`.

## Kiến trúc

```text
Browser (ui/) ──► Worker (edge/) ──► D1 (job state) ──► Queue (id only)
                       │                      │
                       ├─► R2 presigned PUT ──┘
                       └─► private Axum gateway (Rust) ──► OCR ──► VLM ──► schema v1
                                                                        │
                                              Modal GPU (demo mẫu) ◄────┘
```

Hai control plane không được cùng public: Worker là entrypoint duy nhất. Axum
nghe **127.0.0.1** theo mặc định; chỉ bind ra địa chỉ khác khi đặt rõ
`ALLOW_NON_LOOPBACK_BIND=1`, `BIND_HOST` và `GATEWAY_AUTH_TOKEN` (không có
xác thực người dùng trong gateway, nên Traffic công khai vẫn phải đi qua
Cloudflare Tunnel). Không có config nào mở cổng ra `0.0.0.0` ngầm.

## Cài đặt

Yêu cầu: Rust stable (edition 2024), Node 22+, Python 3.11+; Ollama cho
inference local.

```bash
git clone <repo> vision-assistant
cd vision-assistant

# Rust gateway (include the standard rustup shim location)
export PATH="$HOME/.cargo/bin:$PATH"
cargo build

# Edge Worker + UI
cd edge && npm install && cd ..
cd ui && npm install && cd ..

# Python eval
uvx --from pytest --with pydantic pytest -q modal eval
```

Không có secret nào nằm trong source. Xem `.env.example` cho biến môi trường;
với Cloudflare dùng `wrangler secret put` (xem `edge/wrangler.jsonc`).

## Chạy local

Terminal 1 — start Ollama in the foreground with the one-model-at-a-time settings
(these must be set in this shell before startup):

```bash
export OLLAMA_MAX_LOADED_MODELS=1
export OLLAMA_NUM_PARALLEL=1
ollama serve
```

Terminal 2 — select installed models and start the gateway (in a new shell):

```bash
export PATH="$HOME/.cargo/bin:$PATH"
# Optional: set one local-only token here and in Terminal 3 to enable gateway auth.
# Uncomment this line and the matching line in Terminal 3, using the same token.
# export GATEWAY_AUTH_TOKEN='your-local-development-token'
ollama list  # confirm glm-ocr:latest is installed; no pull if already present
# Runtime smoke 2026-11-29: same model returned non-empty responses through
# /api/generate (OCR) and /api/chat (VLM); this is not an accuracy ranking.
export OCR_MODEL=glm-ocr:latest
export VLM_MODEL=glm-ocr:latest
# Rust does not automatically load .env; keep both model IDs explicit here.
cargo run                  # gateway at http://127.0.0.1:8080
```

Terminal 3 — run the UI dev proxy (token is server-side, never exposed to JS):

```bash
# If gateway auth is configured, uncomment and use the identical local-only token
# configured in Terminal 2; it is injected by the server and never exposed to JS.
# export GATEWAY_AUTH_TOKEN='your-local-development-token'
# Optional when gateway uses another loopback port (loopback targets only):
# export GATEWAY_PROXY_TARGET=http://127.0.0.1:8080
cd ui && npm run dev
```

`README` trước đây gợi `ollama pull gemma4:e4b` nhưng code mặc định
`qwen2.5vl:7b` — hai lựa chọn không khớp. `glm-ocr:latest` ở trên chỉ được
kiểm tra tương thích endpoint và response khác rỗng bằng ảnh tổng hợp; **chưa có
đánh giá độ chính xác** trên ảnh hóa đơn/biên nhận có nhãn. Vì vậy gateway hiện
**bắt buộc** `OCR_MODEL` và `VLM_MODEL`; thiếu sẽ thoát với lỗi cấu hình. Không
model nào được phong làm default về chất lượng trước khi có eval report.

Gọi thử:

```bash
curl --silent http://localhost:8080/health

curl --silent --request POST http://localhost:8080/v1/analyze \
  --header 'Content-Type: application/json' \
  --header 'x-trace-id: demo-1' \
  --data @request.json      # AnalyzeRequest với image.bytes là mảng byte
```

Streaming (SSE, event chuẩn `started` → `delta` → `completed`):

```bash
curl --no-buffer --request POST http://localhost:8080/v1/analyze/stream \
  --header 'Content-Type: application/json' --data @request.json
```

Smoke local (cần Ollama và gateway đang chạy; dùng 3 ảnh tổng hợp trong
`eval/fixtures/`). Nếu gateway bật auth, export cùng `GATEWAY_AUTH_TOKEN` vào shell
chạy smoke; script truyền bearer token qua stdin của curl (không nằm trong argv) và
không in token.

```bash
VLM_MODEL=gemma4:e4b bash scripts/smoke_local.sh
```

`VLM_MODEL` là bắt buộc để smoke kiểm tra model trong response đúng với model
gateway đang cấu hình; thiếu hoặc rỗng sẽ dừng trước khi gửi request.

Script chỉ in metadata (provider, model, latency, needs_review, số warning,
trạng thái schema lấy từ cảnh báo validation của gateway, và peak VRAM theo MiB):
không in nội dung ảnh, OCR text hay giá trị trích xuất. Thiếu `nvidia-smi` thì VRAM
báo `unavailable`, không phải 0. Kiểm tra hợp đồng HTTP/parser không cần model:

```bash
python3 -I scripts/tests/test_smoke_local.py
bash -n scripts/smoke_local.sh
```

## Chạy demo Modal (GPU online) — CHƯA SẴN SÀNG

**Không dùng được làm demo công khai:** chưa có Queue consumer gọi Modal, job
demo dừng ở `created` và `/v1/providers` báo `demo_ready: false`. Các lệnh dưới
đây chỉ để deploy thử nghiệm inference endpoint, không phải luồng demo end-to-end.

Demo công khai **chỉ dùng ảnh mẫu không nhạy cảm**; UI hiển thị badge
“Sample demo — no private uploads”. Mỗi lần nội dung đi tới provider từ xa
dưới chế độ đồng ý (`cloud_assisted` / `explicit_consent`) phát một audit event
**không chứa nội dung**: provider, model, timestamp, privacy_mode, consent=true
— không có ảnh, text, prompt hay URL.

```bash
export MODAL_TOKEN_ID=...          # từ Modal dashboard
export MODAL_TOKEN_SECRET=...
export MODAL_VLM_MODEL=<model id>  # bắt buộc, không có default trong code
export MODAL_DEMO_TOKEN=<bearer>   # token cho endpoint demo

modal deploy modal/modal_app.py
# hoặc chạy trọn gói: deploy + secret + gọi thử
bash scripts/smoke_modal.sh
```

Gateway trỏ tới endpoint đã deploy:

```bash
export MODAL_BASE_URL=https://<workspace>--vision-assistant-vlm-analyze.modal.run
export MODAL_VLM_MODEL=<model id>
```

## Privacy modes

| Mode | Nội dung gửi cloud | Dùng ở đâu |
|---|---|---|
| `local_strict` | Không | Tab “Tài liệu riêng tư”; toàn bộ pipeline local |
| `metadata_only_cloud` | Chỉ metadata (id, hash, latency, model…) | Job state/log ở edge |
| `cloud_assisted` | Ảnh + prompt khi người dùng chọn | Thử nghiệm có chủ đích |
| `explicit_consent` | Ảnh + prompt sau khi đồng ý | Demo mẫu qua Modal |

`metadata_only_cloud` không bao giờ gửi image bytes, base64, OCR text, prompt
chứa OCR text, giá trị field, bbox, raw model output, tên file hay signed URL.
Không có fallback cloud ngầm: thiếu VRAM → `503 gpu_preflight`, hết slot →
`503 gpu_saturated`, đều có `retry_after`.

Worker chặn ở tầng API: upload chỉ mở cho `cloud_assisted`/`explicit_consent`;
job `local_strict` kèm `artifact_uri` bị trả `403`.

## Schema v1

| Trường | Bắt buộc | Ghi chú |
|---|---|---|
| `document_type` | ✓ | `invoice_vn` hoặc `receipt_vn` |
| `supplier_name` | ✓ | Không đoán khi mờ |
| `issue_date` | ✓ | Chuẩn hoá `dd/mm/yyyy` |
| `total_amount` | ✓ | Số, so sánh số học chứ không so chuỗi |
| `currency` | ✓ | ISO 4217 (`VND`) |
| `tax_id`, `invoice_no` | invoice | Chỉ có ở `invoice_vn` |
| `subtotal`, `vat_rate`, `vat_amount`, `line_items`, `buyer_name` | — | Mở rộng |

Thiếu field ⇒ `null`, không suy diễn. Output của model chỉ là candidate; JSON
Schema + luật nghiệp vụ quyết định `needs_review`.

Hợp lệ về schema **không** có nghĩa là đúng: các field quan trọng
(`total_amount`, `tax_id`, `issue_date`, `currency`, `supplier_name`) còn phải
được OCR text xác nhận (số tiền khớp chuỗi số hoặc dạng nhóm `1.250.000`, ngày
khớp `dd/mm/yyyy`, tên khớp chuỗi). Không xác nhận được ⇒ `needs_review = true`.
Warning chỉ nêu tên field, không chứa giá trị. File schema:
`schemas/invoice_v1.json`, `schemas/receipt_v1.json`.

## Edge API

| Endpoint | Việc |
|---|---|
| `POST /v1/uploads` | Trả presigned PUT (TTL ≤ 15 phút, ký `Content-Type`, key do server sinh `tenant/owner/<job>/upload`) |
| `POST /v1/jobs` | Tạo job, idempotent theo `Idempotency-Key`; chỉ job có `artifact_uri` mới được đánh `queued` và gửi queue message (chỉ id) |
| `GET /v1/jobs/:id` | Trạng thái + version (CAS) |
| `GET /v1/providers` | Danh sách provider cho phép; `demo_provider: modal`, `demo_ready: false` cho tới khi có consumer |
| `GET /v1/health` | Public health check |

```bash
cd edge
npx wrangler d1 migrations apply vision-assistant-db --local   # hoặc --remote
npx wrangler secret put EDGE_API_TOKEN
npm test
```

Chuyển trạng thái job dùng compare-and-set trên `version`, nên delivery lặp từ
Queue không ghi đè trạng thái mới hơn. Job không có artifact (ví dụ demo) ở trạng
thái `created`, không phải `queued` — không có ai sẽ xử lý nó, và API không được
nói dối về điều đó. Nếu Queue từ chối message, row bị xoá để lần retry cùng
`Idempotency-Key` có thể tạo lại thay vì trả về job chết.

## Đánh giá (evaluation)

```bash
python eval/run_eval.py --provider mock \
  --manifest eval/manifest.json --output eval/results/mock.json
```

**Bộ smoke hiện là dữ liệu tổng hợp.** `eval/manifest.json` có 20 entry (8 clean,
4 phone/skew, 4 small-text/table, 4 public sample). Ảnh được render từ dữ liệu giả
bằng `eval/synth/generate.py` nên ground truth chính xác tuyệt đối, và manifest ghi
`dataset.kind = "synthetic"` (báo cáo eval cũng chép lại trường này). Kết quả trên
bộ này chỉ là **smoke test cho pipeline**, không phải chất lượng trên chứng từ thật.
Chưa chạy model thật nào trên bộ này. Chi tiết nằm trong `eval/fixtures/README.md`.

Metrics: `score_extraction` (đúng/sai từng field, so sánh số cho tiền),
`cer` (character error rate, NFC), `diacritic_error_rate` (chỉ tính dấu tiếng
Việt — bắt lỗi mất dấu kiểu “hoa don” cho “hóa đơn”).

Mock provider trả kết quả rỗng: nó kiểm tra đường ống, không phải baseline chất
lượng.

## Kiểm chứng toàn bộ

```bash
bash scripts/validate_all.sh
```

Chạy `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test --all`,
`pytest -q modal eval`, edge tests + dry-run bundle, UI tests + build. Bước
nào không chạy được sẽ in `SKIPPED` kèm lý do. **SKIPPED không phải PASS**:
script thoát mã `1` nếu có bước bị bỏ qua, kèm thông báo
`skipped is not a pass`; chỉ thoát `0` khi mọi bước đều chạy và pass.

## VLM khác gì LLM + OCR?

LLM + OCR là hai bước rời: OCR đọc ký tự, LLM ghép text thành JSON. Nó rất tốt
khi ảnh phẳng, chữ rõ, và tệ khi layout phức tạp, chữ nghiêng, bảng trộn cột —
vì OCR đã mất cấu trúc trước khi LLM nhìn thấy.

VLM nhìn ảnh trực tiếp, nên giữ được quan hệ không gian: ô “Tổng cộng” nằm cạnh
con số nào, dấu chấm phân cách nghìn nằm ở đâu. Đổi lại VLM dễ “đọc” ra con số
hợp lý nhưng sai ký tự, và tốn VRAM hơn nhiều.

Vì vậy pipeline ở đây không chọn phe: **OCR trước** để lấy text/box deterministic,
**VLM sau** để escalate khi layout hoặc ngữ nghĩa mơ hồ, và **validator** quyết
định cuối cùng. Câu hỏi chất lượng trả lời bằng số đo (CER, field accuracy), không
bằng cảm nhận — hiện bộ đo đã sẵn sàng, dữ liệu nhãn thì chưa.

## Hạn chế đã biết

- **Chỉ có smoke dataset tổng hợp:** chưa có bộ chứng từ thật có nhãn, nên chưa tuyên bố chất lượng trên dữ liệu thật.
- **PDF chưa nối:** `pipeline/pdf.rs` có helper text-layer nhưng `validate_and_decode`
  trả lỗi rõ ràng `PdfNotWired`; UI chỉ nhận ảnh.
- **Demo chưa chạy inference:** chưa có Queue consumer gọi Modal; job demo dừng ở
  `created` và `/v1/providers` báo `demo_ready: false`.
- **Không token streaming:** SSE phát một `delta` chứa toàn bộ câu trả lời.
- **JSON bytes contract:** ảnh gửi dạng mảng số trong JSON, nên body limit là
  128 MiB (tương đương ảnh 25 MiB sau giải mã). Base64/multipart sẽ rẻ hơn.
- **Chữ nhỏ / bảng nhiều cột:** DPI phải ≥ 200; dưới ngưỡng đó dấu tiếng Việt
  mất trước khi model thấy.
- **Đếm và suy luận số học:** VLM đếm kém; không dùng cho bài toán đếm.
- **VRAM:** RTX 5060 8GB, một request GPU tại một thời điểm; model 6–7GB không
  coexist với model khác. Admission fail-closed. Đặt `OLLAMA_MAX_LOADED_MODELS=1`
  và `OLLAMA_NUM_PARALLEL=1` để Ollama không giữ nhiều model/request cùng lúc (xem
  `.env.example`).
- **Modal cold start:** vài chục giây cho lần gọi đầu; timeout 600s.
- **Dấu tiếng Việt:** rủi ro cao nhất ở tiền và ngày; `diacritic_error_rate`
  tồn tại để đo đúng lỗi này.
- **Không token streaming:** SSE hiện phát một `delta` chứa toàn bộ câu trả lời.
- **Edge chưa deploy:** Worker có test + dry-run bundle, nhưng Static Assets
  chưa được nối vào `wrangler.jsonc` (build UI trước khi thêm binding `ASSETS`).
- **Queue consumer chưa có:** message mang id, consumer sẽ gọi gateway qua Tunnel.
- **Clippy có thể bị skip** nếu toolchain chưa cài component.
