# Vision Assistant — VLM trích xuất hoá đơn tiếng Việt

Single-user portfolio project: nhận **ảnh** hoá đơn, trích xuất JSON có schema,
kiểm chứng bằng luật deterministic, và so sánh chất lượng giữa các provider.
PDF: đọc từng trang hoặc đọc toàn bộ tài liệu (lớp chữ trước, chỉ OCR trang quét).

Trạng thái hiện tại: [STATUS.md](STATUS.md). Nhật ký bài học: [LESSONS.md](LESSONS.md).

**Demo công khai:** https://vision-assistant-demo.khackho01125.workers.dev
(ảnh mẫu tổng hợp hoặc tải tệp lên; GPU khởi động khi có người mở trang, lần đầu sau
khi nghỉ mất khoảng 1–2 phút).

- **Control plane:** Rust + Axum (private, mặc định loopback, chỉ ra ngoài qua Tunnel).
- **Public edge:** Cloudflare Worker + D1 + Queue + R2 presigned upload.
- **Inference:** Ollama / llama-server (local); demo công khai chạy **cùng gateway
  Rust + Ollama + gemma4:e4b** trong container Modal GPU (`modal/gateway_app.py`).
- **Pipeline v3:** VLM (`gemma4:e4b`) đọc thẳng ảnh đã chuẩn hoá → JSON theo schema
  (grammar ép đủ khoá) → validator. `verify` (mặc định trong UI): lượt đọc nhanh không
  suy luận, OCR (`glm-ocr`) đối chiếu tổng tiền / tiền hàng / thuế / MST / ngày / tên,
  chỉ đọc lại có suy luận khi có cờ. Response có `vlm_passes` (1 hoặc 2).
- **Validation:** JSON Schema v1 + business rules, mọi output có `needs_review`
  và `verification` (`not_verified` / `ocr_corroborated`).

## Kiến trúc

```text
Browser (ui/) ──► Worker (edge/) ──► D1 (job state) ──► Queue (id only)
                       │                      │
                       ├─► R2 presigned PUT ──┘
                       └─► private Axum gateway (Rust)
                              preprocess (EXIF xoay, thu về cạnh dài 2048 px)
                                 ├─► verify=false: VLM gemma4 (có suy luận) → validator
                                 └─► verify=true:  VLM gemma4 (không suy luận)
                                        └─► OCR glm-ocr (1536 px) → validator + đối chiếu
                                               └─► có cờ? VLM có suy luận → đối chiếu lại
                                  (gemma4 + glm-ocr cùng thường trú: 7.8 GB / 8 GB)
Demo công khai (ảnh mẫu, tải lên, đọc toàn bộ PDF):
Browser ──► Worker vision-assistant-demo (UI tĩnh + /v1/demo/*)
               └─► Modal GPU container: gateway Rust + Ollama (gemma4 + glm-ocr)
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

Terminal 1 — start Ollama in the foreground. gemma4 (4.7 GB) and glm-ocr (3.1 GB)
fit together on an 8 GB card (7.8 GB measured), so verify mode never swaps models.
Use `1` instead of `2` only when another program needs the GPU (verify then swaps
models and gets slower, see "Đánh giá"):

```bash
export OLLAMA_MAX_LOADED_MODELS=2
export OLLAMA_NUM_PARALLEL=1   # parallel requests on one GPU were 5x slower per token
ollama serve
```

Terminal 2 — select installed models and start the gateway (in a new shell):

```bash
export PATH="$HOME/.cargo/bin:$PATH"
# Optional: set one local-only token here and in Terminal 3 to enable gateway auth.
# Uncomment this line and the matching line in Terminal 3, using the same token.
# export GATEWAY_AUTH_TOKEN='your-local-development-token'
ollama list  # cần gemma4:e4b và glm-ocr:latest
# Chọn theo benchmark 2026-11-30 (xem "Đánh giá"): gemma4 đọc thẳng ảnh đúng 95.7%
# trường; verify (mặc định trong UI) p50 7.2 s nhờ đọc nhanh + OCR đối chiếu.
# Tuỳ chọn: VLM_KEEP_ALIVE (mặc định 30m), VLM_THINK=true|false (ép chế độ suy
# luận), VLM_STRATEGY=single (tắt adaptive), GATEWAY_WARMUP=0 (không nạp sẵn model).
export VLM_MODEL=gemma4:e4b
export OCR_MODEL=glm-ocr:latest
# Rust does not automatically load .env; keep both model IDs explicit here.
cargo run --release        # gateway at http://127.0.0.1:8080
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

Mở http://127.0.0.1:5173 → tab "Tài liệu riêng tư" → chọn loại chứng từ (hoá đơn /
biên lai), tuỳ chọn "Đối chiếu OCR", chọn ảnh → "Phân tích local". Gateway vẫn
**bắt buộc** `OCR_MODEL` và `VLM_MODEL` (không có default ngầm trong code).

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

## Chạy qua model API (OpenAI-compatible)

Gateway có thể dùng một model ở cloud thay cho Ollama local, qua bất kỳ endpoint
`/chat/completions` tương thích OpenAI nào: OpenAI, Gemini (endpoint OpenAI),
OpenRouter, vLLM, LM Studio, hoặc chính Ollama `/v1`. Pipeline giữ nguyên: cùng
prompt `extract-v3`, cùng schema (gửi qua `response_format: json_schema`), validator,
đối chiếu OCR và adaptive verify.

```bash
export VLM_PROVIDER=openai
export VLM_API_BASE_URL=https://api.openai.com/v1   # gồm cả /v1
export VLM_API_KEY=...                              # chỉ gửi qua header, không bao giờ ghi log
export VLM_MODEL=<model có nhận ảnh>
export OCR_MODEL=glm-ocr:latest                     # OCR verify vẫn chạy local bằng Ollama
cargo run --release
```

| Biến | Mặc định | Dùng khi |
|---|---|---|
| `VLM_API_JSON_MODE` | `json_schema` | `json_schema_strict` (OpenAI strict), `json_object`, `off` (host không hỗ trợ) |
| `VLM_API_MAX_TOKENS` / `VLM_API_MAX_TOKENS_FIELD` | `4096` / `max_tokens` | model reasoning của OpenAI cần `max_completion_tokens` |
| `VLM_API_TEMPERATURE` | `0` | `none` nếu model từ chối tham số này |
| `VLM_API_REASONING_FAST` / `VLM_API_REASONING_DEEP` | không gửi | `reasoning_effort` cho lượt đọc nhanh / lượt đọc lại (vd. Ollama `none`/`high`, OpenAI `minimal`/`high`). Thiếu `..._DEEP` thì adaptive tắt, vì đọc lại không có ý nghĩa |
| `VLM_API_MAX_RETRIES` | `2` | retry có backoff cho 429/5xx và lỗi kết nối, tôn trọng `Retry-After` (tối đa 20 s); 400/401 không retry |
| `GATEWAY_MAX_CONCURRENT` | `4` ở chế độ API, `1` với Ollama | số request xử lý cùng lúc |

**Bảo mật:** model ở xa chỉ nhận ảnh khi request mang `privacy_mode` đã đồng ý
(`cloud_assisted` / `explicit_consent`); `local_strict` bị trả `403 policy_denied` trước
khi có byte nào rời máy, và mỗi request gửi ra ngoài phát một audit event không chứa nội
dung. Tab riêng tư của UI mặc định là `local_strict`; phải tick “Cho phép gửi ảnh tới
model API bên ngoài” thì mới gửi `cloud_assisted`. Endpoint loopback (vd. Ollama `/v1`)
được coi là local.

Ở chế độ API, preflight VRAM local tắt (GPU, nếu có, chỉ chạy glm-ocr), nên gateway
chạy được trên máy không có GPU khi không dùng `verify`.

**So sánh với model API thật** (2026-11-30, 20 ảnh tổng hợp, prompt `extract-v3`):

| Cấu hình | Trường đúng | p50 | p95 | Cờ | CER tên |
|---|---|---|---|---|---|
| `gpt-5.6-luna` qua Vilao (`https://api.vilao.ai/v1`), không verify | **140/140 = 100%** | 9.2 s | 13.2 s | 0 | 0.000 |
| `gpt-5.6-luna` qua Vilao, verify (OCR local) | **100%** | 12.3 s | 22.8 s | 0 | 0.000 |
| gemma4:e4b local, verify adaptive | 96.4% | 8.2 s | 26.1 s | 0 | 0.002 |
| gemma4:e4b local, một lượt có suy luận | 95.7% | 10.8 s | 15.9 s | 1 | — |

- Model API đọc đúng toàn bộ tên có dấu; gemma4 sai một dấu ở 5–6 tên.
- Với prompt `extract-v2`, model API trả `currency: null` cho 6/8 biên lai không in đơn vị
  tiền tệ (làm đúng quy tắc "không in thì null") → 95.0% và 7 cờ. `extract-v3` thêm quy
  tắc "chứng từ Việt Nam không in đơn vị là VND"; gemma4 không đổi kết quả.
- Endpoint nhận `json_schema` (cả strict), `max_completion_tokens`, `temperature`,
  `reasoning_effort`, nhưng `reasoning_effort` không đổi số token hay kết quả, nên
  adaptive (đọc lại có suy luận) không bật cho host này.
- Thời gian một request dao động mạnh (2–17 s khi thăm dò cùng một ảnh).
- Ảnh gửi đi là ảnh tổng hợp; chứng từ thật chỉ nên gửi khi đã đồng ý (`cloud_assisted`).

Cấu hình đã dùng:

```bash
export VLM_PROVIDER=openai VLM_API_BASE_URL=https://api.vilao.ai/v1 VLM_API_KEY=...
export VLM_MODEL=gpt-5.6-luna VLM_API_MAX_TOKENS_FIELD=max_completion_tokens
```

**Đã kiểm thử end-to-end** bằng Ollama `/v1` (`VLM_API_BASE_URL=http://127.0.0.1:11434/v1`,
`VLM_API_REASONING_FAST=none`, `VLM_API_REASONING_DEEP=high`, `--verify`): 20/20 ảnh,
**96.4%** trường đúng, p50 8.8 s, gateway báo `provider: openai_compatible`. Chưa đo với
một nhà cung cấp cloud thật (cần API key của bạn); khi có key, chạy:

```bash
VISION_ASSISTANT_GATEWAY=http://127.0.0.1:8080 python3 eval/run_eval.py \
  --provider openai_compatible --manifest eval/manifest.json --verify \
  --output eval/results/api.json
```

## Demo công khai (Cloudflare Worker + Modal GPU)

URL: https://vision-assistant-demo.khackho01125.workers.dev

- **Ảnh mẫu hoặc tải tệp lên:** chọn một trong 6 ảnh tổng hợp (`ui/public/samples/`,
  Worker tự đọc từ static assets) hoặc tải lên PNG/JPEG/WEBP/PDF tới 8 MB (kéo thả,
  dán Ctrl+V, chụp bằng camera trên điện thoại). Ảnh lớn được thu nhỏ trong trình
  duyệt (cạnh dài 2048 px). Tệp gửi dạng base64; Worker nhận dạng định dạng từ byte
  đầu, không tin MIME của client. PDF được gateway render từng trang bằng PyMuPDF
  (`scripts/render_pdf.py`), chọn trang bằng `pdf_page`. Tải lên cần tick đồng ý
  gửi tài liệu tới GPU demo; tệp không được lưu.
- **Chọn model:** (1) `local`: Gemma 4 E4B + GLM-OCR trên GPU Modal; (2) `api`: preset
  model API của chủ demo, chỉ hiện khi Worker có đủ `DEMO_API_BASE_URL`,
  `DEMO_API_KEY`, `DEMO_API_MODEL` (khoá nằm trong secret, không bao giờ trả về
  trình duyệt; cap riêng `DEMO_API_DAILY_LIMIT`, mặc định 100/ngày); (3) `custom`:
  khách tự nhập base URL, tên model và khoá API OpenAI-compatible. Khoá chỉ đi qua
  Worker và gateway cho đúng một request, không lưu, không log, không trả lại.
  Gateway chỉ nhận `options.remote` khi `GATEWAY_ALLOW_REMOTE_MODEL=1` (Modal bật),
  và chặn SSRF: chỉ https cổng 443, không userinfo/query, từ chối localhost, tên
  nội bộ (`.local`, `.internal`…) và mọi địa chỉ riêng/loopback/link-local/CGNAT,
  kiểm tra cả IP literal lẫn từng địa chỉ DNS trả về, không theo redirect. Với model
  tự chọn, pipeline đọc một lượt rồi đối chiếu OCR local; không có lượt đọc lại
  (không biết núm suy luận của endpoint lạ).
- **Cùng pipeline với local:** container Modal chạy đúng binary gateway Rust
  (build từ `src/`) và Ollama 0.40.14 với `gemma4:e4b` + `glm-ocr:latest` nằm sẵn
  trong image. Gateway bắt buộc bearer token; chỉ Worker giữ token (secret
  `DEMO_GATEWAY_TOKEN`), trình duyệt không bao giờ thấy.
- **Giới hạn chi phí:** tối đa 1 container GPU (`max_containers=1`), tự tắt sau
  2 phút rảnh; 6 lượt/phút mỗi IP và 120 lần theo dõi job/phút mỗi IP (bộ đếm D1; binding Rate Limiting của Cloudflare không chặn trong phép đo nên không dựa vào nó); 300 lượt/ngày toàn cục
  (bảng `demo_usage` trong D1). GPU: L4 → A10G → T4, cái nào còn chỗ.
- **Khởi động:** mở tab demo gọi `GET /v1/demo/status` để đánh thức GPU; UI báo
  “GPU đang khởi động” và hỏi lại mỗi 5 s.

Test thật qua URL công khai (2026-12-01): 6 ảnh mẫu × 3 model (GPU Modal / preset API /
API tự nhập), có verify, so với nhãn chuẩn: Gemma 5/6 ảnh đúng hoàn toàn (4–12 s), preset
API 6/6 (5–19 s), API tự nhập 6/6 (5–19 s). Tải lên 2 ảnh × 3 model cho kết quả giống ảnh
mẫu; PDF một trang render và đọc đúng. Sai duy nhất: gemma4 sai một dấu tên cửa hàng ở
`receipt-06`, không bị gắn cờ. Gọi API thẳng lúc GPU nguội trả `gateway_error` sau ~128 s
và các lượt kế tiếp báo `gpu_saturated` cho tới khi lượt đó xong; UI tránh được vì gọi
`/v1/demo/status` đánh thức GPU trước.

**Đọc toàn bộ PDF qua demo:** nút "Đọc toàn bộ chữ" gọi `POST /v1/demo/document`, UI hỏi
tiến độ rồi lấy kết quả (thanh tiến độ, tìm kiếm, xuất). Chi tiết giới hạn ở mục
"Hạn chế đã biết".

Đo thật PDF quét 20 trang (2026-12-01, qua URL công khai): ghép từ 20 ảnh `eval/fixtures`
thành một PDF 2.9 MB, cả 20 trang cần OCR. Gateway 61 s (3.1 s/trang), 71 s tính cả upload,
0 trang lỗi. So với nhãn chuẩn (so khớp bỏ dấu): `tax_id` 14/14, `total` 20/20, ngày 20/20,
tên nhà cung cấp 17/20 (sai ở invoice-02, invoice-08, receipt-07).

UI end-to-end (2026-12-01, Chromium headless chạy với URL công khai): 11/11 bước (tải
trang, danh sách model, chạy ảnh mẫu bằng preset API 15–18 s, tab JSON, vùng tải lên, tải
jpg lên Gemma 8–15 s, đọc toàn bộ PDF 20 trang 34 s, tìm kiếm, mobile 390 px không cuộn
ngang, dark mode), 0 lỗi console. Mobile chỉ được giả lập, chưa thử trên điện thoại thật.

Đo thời gian (2026-11-30, pipeline v3, GPU T4):

| Trường hợp | Thời gian người dùng chờ |
|---|---|
| Container lạnh lần đầu → sẵn sàng (đọc weights vào page cache, nạp 2 model, chạy thử để CUDA biên dịch kernel) | 162 s |
| Container lạnh các lần sau (cache JIT đã có trên Volume) | 29 s |
| Lượt phân tích đầu tiên sau khi sẵn sàng | 19–25 s (trước tối ưu: 88–110 s) |
| GPU nóng, biên lai, verify | 3.3–4.7 s (trước: 4–6 s) |
| GPU nóng, hoá đơn, verify | 8.1–11.7 s (trước: 15–19 s) |
| GPU nóng, hoá đơn, không verify (một lượt có suy luận) | 11.4 s |

Container mở cổng chỉ sau khi hai model đã nóng, nên “GPU sẵn sàng” trên UI nghĩa là
request sẽ nhanh. Cache JIT của CUDA nằm trên Modal Volume
`vision-assistant-cuda-cache`, nên các lần khởi động sau không phải biên dịch lại
(Modal tự chọn L4/A10G/T4; chưa kiểm tra hai lần đo trên có cùng loại GPU không).

Thỉnh thoảng một request bị giữ ở proxy Modal lâu hơn (đã gặp 24 s, và
100–145 s ngay sau khi deploy lại); Worker trả lỗi rõ ràng, không treo vô hạn
(timeout 280 s).

Deploy lại:

```bash
# 1. GPU backend (cần `modal token` đã đăng nhập). Secret chứa GATEWAY_AUTH_TOKEN.
modal secret create vision-gateway-demo --from-json <file chứa {"GATEWAY_AUTH_TOKEN": "..."}>
modal deploy modal/gateway_app.py

# 2. UI + Worker (cần `wrangler login`)
cd ui && npm run build && cd ../edge
npx wrangler d1 migrations apply vision-assistant-demo-db --env demo --remote
npx wrangler secret put DEMO_GATEWAY_URL --env demo     # URL Modal in ra ở bước 1
npx wrangler secret put DEMO_GATEWAY_TOKEN --env demo   # cùng token với bước 1
# Tuỳ chọn: preset model API (hiện thành lựa chọn "api" trong UI)
npx wrangler secret put DEMO_API_KEY --env demo
npx wrangler secret put DEMO_API_BASE_URL --env demo    # ví dụ https://api.openai.com/v1
npx wrangler secret put DEMO_API_MODEL --env demo
npx wrangler deploy --env demo
```

Mỗi lần nội dung đi tới provider từ xa dưới chế độ đồng ý (`cloud_assisted` /
`explicit_consent`) phát một audit event **không chứa nội dung**: provider,
model, timestamp, privacy_mode, consent=true — không có ảnh, text, prompt hay URL.

`modal/modal_app.py` (endpoint transformers cũ) vẫn còn để thử nghiệm, nhưng
demo công khai không dùng nó.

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
| `GET /v1/providers` | Danh sách provider cho phép; `demo_ready` = demo đã cấu hình gateway |
| `GET /v1/demo/status` | Public: `{configured, ready}`; đồng thời đánh thức GPU |
| `GET /v1/demo/models` | Public: danh sách model (`local`, `api` nếu có preset, `custom`) |
| `POST /v1/demo/analyze` | Public: `{sample_id, verify}` hoặc tệp tải lên (+ `options.remote` cho model tự chọn) → kết quả gateway; rate limit theo IP + trần theo ngày |
| `POST /v1/demo/document` | Public: bắt đầu đọc toàn bộ PDF (job trong bộ nhớ gateway) |
| `GET` / `DELETE /v1/demo/document/{id}`, `GET /v1/demo/document/{id}/result` | Public: tiến độ / huỷ / kết quả |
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
# Gateway + Ollama đang chạy (xem "Chạy local"); --verify bật đối chiếu OCR.
VISION_ASSISTANT_GATEWAY=http://127.0.0.1:8080 python3 eval/run_eval.py \
  --provider ollama --manifest eval/manifest.json --output eval/results/gemma4.json
```

**Bộ smoke là dữ liệu tổng hợp** (`eval/synth/generate.py`, 20 ảnh: 8 hoá đơn sạch,
4 ảnh chụp nghiêng, 4 biên lai chữ nhỏ, 4 biên lai mẫu). Ground truth chính xác tuyệt
đối, nhưng ảnh render sạch dễ hơn chứng từ thật: số dưới đây là **smoke evidence cho
pipeline, không phải chất lượng trên chứng từ thật**. Đo ngày 2026-11-30 trên RTX 5060
8 GB (WSL2), Ollama 0.40.14, 3 request khởi động không tính, không có tiến trình khác
dùng GPU trong lúc đo (script kiểm tra model lạ được nạp).

| Cấu hình | Trường đúng | p50 | p95 | Mean | Ghi chú |
|---|---|---|---|---|---|
| **v3 `verify` adaptive (mặc định UI)** | **95.7%** | **7.3 s** | 21.0 s | 9.2 s | đọc nhanh + OCR; 4/20 ảnh đọc lại có suy luận; 1 cờ, 0 cờ sai |
| v3 một lượt có suy luận (`verify=false`) | 95.7% | 8.4 s | 16.9 s | 8.5 s | = v2 mặc định |
| v3 `verify` adaptive, `OLLAMA_MAX_LOADED_MODELS=1` | 95.7% | 14.5 s | 34.8 s | 17.9 s | phải đổi model mỗi ảnh |
| v2 `verify` (đổi model mỗi ảnh) | 95.7% | 20.9 s | 24.2 s | — | trước tối ưu |
| chỉ đọc nhanh, không OCR (`VLM_THINK=false`) | 94.3% | 3.4 s | 4.5 s | 2.7 s | **không an toàn**: 2 lỗi số không bị gắn cờ |
| v1: glm-ocr text → gemma4 | 81.4% | 19.7 s (TB) | — | — | pipeline cũ |
| glm-ocr tự trích JSON | 45% | 2.9 s | 3.2 s | — | sai dấu, chép tiêu đề làm tên |
| qwen3.5:9b (OCR text → VLM) | — | ~100 s | — | — | 12% chạy CPU; dừng đo vì quá chậm |

VRAM: gemma4 4.7 GB, cả hai model thường trú 7.8 GB / 8.15 GB.

### Tối ưu pipeline v3 (đo 2026-11-30)

Đo từng bước bằng cách gửi đúng request của gateway tới Ollama (`load_duration`,
`prompt_eval_*`, `eval_*`) trên RTX 5060:

| Bước (invoice-01, 1448×2048) | Thời gian | Kết luận |
|---|---|---|
| Nạp model khi nguội | 46 s | bottleneck lớn nhất với người dùng → nạp sẵn khi khởi động, `keep_alive` 30 phút |
| Prefill (1564 token ảnh + prompt) | 0.24–1.4 s | không đáng tối ưu |
| Decode | 8.0 s / 1193 token | ~60% là phần "suy nghĩ" ẩn |
| Overhead gateway (decode, resize, JSON) | 0.04–0.31 s | ~3%, giữ nguyên |
| OCR (glm-ocr) ở 2048 px | ~10 s, 4048 token ảnh | giảm còn 1536 px: nhanh hơn 39%, vẫn đọc đủ 11/11 tổng tiền/MST |

Tốc độ decode 150–185 token/s đã gần trần băng thông bộ nhớ của card (Ollama tự dùng
flash attention và speculative decoding MTP), nên cách duy nhất để nhanh hơn là
**sinh ít token hơn**. Thiết kế v3:

1. `verify=true`: lượt đầu **tắt suy luận** (`think:false`, nhanh ~2.5 lần), sau đó
   OCR 1536 px đối chiếu tổng tiền, MST, ngày, tên, tiền tệ. Chỉ khi có cờ mới đọc lại
   **có suy luận** và đối chiếu lại với cùng văn bản OCR (không chạy OCR lần hai).
2. `verify=false`: một lượt có suy luận. Tắt suy luận mà không có OCR là không an toàn:
   model đọc sai tổng tiền (invoice-11) và bỏ trống MST (invoice-09) mà validator
   không phát hiện được.
3. Cả hai model thường trú (`OLLAMA_MAX_LOADED_MODELS=2`); preflight VRAM không còn gỡ
   model của chính gateway khi cả hai đã nằm sẵn trên GPU (trước đây sẽ gỡ và nạp lại
   mỗi request).
4. Đối chiếu chặt hơn và ít cờ sai hơn: tổng tiền, cộng tiền hàng và tiền thuế đều phải
   có trong văn bản OCR; MST bị bỏ trống mà OCR thấy thì gắn cờ; tên chấp nhận từ lệch
   1 ký tự do OCR ("Kờ THUẾT" cho "KỸ THUẬT").
5. Chạy song song VLM + OCR trên cùng GPU đã thử và bỏ: decode tụt từ 182 xuống
   34 token/s, tổng thời gian dài hơn chạy tuần tự.

Theo slice (adaptive verify): clean 94.6%, phone_skew 96.4%, small_text_table 100%,
public_sample 92.9%. CER trung bình các trường chữ 0.007, lỗi dấu 0.012.

**Ví dụ đúng / sai (gemma4, mặc định):**
- Đúng: invoice-01 — cả 7 trường, kể cả MST `9954124031`, số HĐ `3938761`, tổng
  `7.974.720` đọc từ hoá đơn A4.
- Đúng trên ảnh chụp nghiêng: invoice-10 (xoay 3–7°, méo phối cảnh, mờ) — đủ 7 trường.
- Sai dấu: invoice-06 "Kỹ thuật **Hưng** Thịnh Phát" → "**HUNG**"; invoice-02 "Tường
  **Vân**" → "**VĂN**"; receipt-07 "Bà **Tư**" → "**TU**". 6/140 trường sai, tất cả là
  `supplier_name` sai một dấu.
- Luật nghiệp vụ bắt lỗi: invoice-11 (ảnh nghiêng) tổng đúng nhưng cộng tiền hàng +
  thuế lệch > 100.000 → `needs_review` (lỗi đọc ở trường không có trong ground truth).

**Chế độ `verify` (đối chiếu OCR):** gắn cờ 1/20 (đúng là lỗi thật, ở trên), 0 cờ sai.
Nó **không** bắt được 6 lỗi dấu: glm-ocr sai dấu tiếng Việt nhiều hơn gemma4 (WER ~40%),
nên tên chỉ được đối chiếu ở mức chữ cái (chấp nhận từ lệch 1 ký tự). `verify` bắt số
bị đọc sai (tổng, tiền hàng, thuế, MST, ngày) và từ v3 là chế độ mặc định trong UI vì
nó cho phép lượt đầu bỏ suy luận (xem "Tối ưu pipeline v3").

Những lỗi đã tìm và sửa nhờ chạy thật (mỗi lỗi có test): JSON bị cắt vì model "suy
nghĩ" vượt `max_tokens`; VRAM preflight từ chối mọi request sau request đầu; model đặt
khoá `invoice_no_` do grammar không ép đủ khoá; UI luôn gửi schema hoá đơn cho biên lai;
đối chiếu tiền tệ chỉ nhận chữ "vnd".

Metrics: `score_extraction` (đúng/sai từng field, so sánh số cho tiền), `cer` và
`diacritic_error_rate` (sau NFC + case-fold, giống field accuracy). Mock provider chỉ
kiểm tra đường ống, không phải baseline chất lượng.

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

LLM + OCR là hai bước rời: OCR đọc ký tự, LLM ghép text thành JSON. Mọi lỗi OCR (mất
dấu, đọc sai số, vỡ bảng) đi thẳng vào LLM, và cấu trúc không gian đã mất trước khi
LLM nhìn thấy.

VLM nhìn ảnh trực tiếp nên giữ được quan hệ không gian: ô "Tổng cộng tiền thanh toán"
nằm cạnh con số nào, dòng nào là người bán, dòng nào là người mua. Đo trên dự án này:
gemma4 đọc thẳng ảnh đúng **95.7%** trường, còn đưa text OCR của glm-ocr vào cùng
gemma4 chỉ **81.4%** và chậm gấp đôi; glm-ocr tự trích JSON chỉ **45%** (chép tiêu đề
"HÓA ĐƠN GIÁ TRỊ GIA TĂNG" làm tên công ty, sai dấu, đọc tổng tiền lệch 1000 lần).

Đổi lại VLM có thể "đọc" ra giá trị hợp lý nhưng sai ký tự (ở đây: sai một dấu trong
tên), tốn VRAM hơn, và cần ngân sách token cho phần suy nghĩ. Vì vậy pipeline giữ hai
lớp kiểm chứng: validator + luật nghiệp vụ (luôn chạy) và đối chiếu OCR độc lập (tuỳ
chọn, bắt số bị bịa). Câu hỏi chất lượng trả lời bằng số đo, không bằng cảm nhận.

## Hạn chế đã biết

- **Chỉ có smoke dataset tổng hợp:** chưa có bộ chứng từ thật có nhãn, nên chưa tuyên bố chất lượng trên dữ liệu thật.
- **Dấu tiếng Việt trong tên:** lỗi còn lại duy nhất của gemma4 trên bộ smoke. Nay có
  cảnh báo nhẹ `supplier_name diacritics differ from OCR text` khi tên model đọc và OCR
  chỉ khác nhau ở dấu (không ép đọc lại; đo thật: receipt-06 "BÃY" được gắn cờ). Vẫn
  bỏ sót khi OCR cũng bỏ dấu, và có thể cảnh báo nhầm khi OCR đọc sai dấu của tên đúng.
  Người dùng vẫn cần nhìn lại tên nhà cung cấp.
- **`verify` cần hai model cùng thường trú:** vừa khít 7.8 GB / 8 GB. Nếu GPU dùng chung
  (phải đặt `OLLAMA_MAX_LOADED_MODELS=1`), mỗi request verify đổi model và p50 tăng
  lên 14.5 s. Ảnh bị gắn cờ tốn thêm một lượt suy luận (~19–28 s tổng).
- **Đọc toàn bộ PDF (demo: "Đọc toàn bộ chữ"):** gateway lấy lớp chữ có sẵn của từng trang
  (`scripts/pdf_inspect.py`); chỉ trang không có lớp chữ dùng được (ảnh quét, font hỏng)
  mới dựng ảnh và OCR bằng GLM-OCR, lần lượt từng trang, dựng trước trang kế trong khi
  OCR trang hiện tại. API: `POST /v1/documents`, `GET /v1/documents/{id}` (tiến độ),
  `GET /v1/documents/{id}/result`, `DELETE /v1/documents/{id}`. Demo giới hạn 30 trang
  quét mỗi lần (`DEMO_MAX_OCR_PAGES`), 8 MB, mỗi trang quét tính vào hạn mức ngày. Đo
  thật qua URL công khai (2026-12-01, GPU ấm): PDF 40 trang có lớp chữ xong trong
  5.3 s (gần như chỉ là upload); PDF 6 trang gồm 2 ảnh quét: 5.5 s cho 2 trang OCR
  (~2.8 s/trang; lần đầu 12.9 s vì nạp model); PDF quét 20 trang: 61 s (3.1 s/trang);
  31 trang quét bị từ chối (`too_many_pages`, 413) trước khi chạy; chọn trang 3–5 chạy
  đúng; job id lạ trả `job_not_found`. Job nằm trong bộ nhớ gateway (giữ 30 phút): khởi
  động lại container thì mất.
- **PDF từng trang (trích xuất có schema):** gateway render một trang mỗi lần bằng PyMuPDF
  (cần `pip install pymupdf` khi chạy local; image Modal đã có), chọn trang bằng `pdf_page`.
  Chưa có tổng hợp trường có schema cho nhiều trang; PDF nhiều trang đọc chữ qua chế độ
  đọc toàn bộ ở trên.
- **PDF có lớp chữ thật chưa được thử:** chỉ thử PDF tạo tay (ASCII) và PDF quét; chưa thử
  PDF số thật có dấu tiếng Việt và bảng. PyMuPDF chưa cài ở máy local nên render PDF local
  chưa được thử (code PDF được test bằng script giả).
- **Thông lượng đọc toàn bộ:** OCR ~3 s/trang, nên 200 trang quét mất 10+ phút và vượt
  trần 30 trang của demo. Gateway chạy một job GPU tại một thời điểm (tối đa 2 job chạy,
  giữ 16 job, 30 phút): khi một trang đang OCR, lượt phân tích tương tác nhận `gpu_saturated`.
- **Tải lên ở demo công khai chưa được kiểm thử bằng tài liệu thật có nhãn** (toàn bộ dữ liệu đã đo là tổng hợp). Luồng job
  riêng tư qua R2 + Queue vẫn chưa có consumer và không được deploy (R2 chưa bật
  trên tài khoản); deployment demo trả `503 private_jobs_unavailable` cho các route đó.
- **Không token streaming:** SSE phát một `delta` chứa toàn bộ câu trả lời.
- **JSON bytes contract:** `image.bytes` nhận mảng số (hợp đồng cũ) hoặc chuỗi base64
  (nhỏ hơn ~4 lần); body limit vẫn là 128 MiB cho trường hợp mảng số.
- **Chữ nhỏ / bảng nhiều cột:** DPI phải ≥ 200; dưới ngưỡng đó dấu tiếng Việt
  mất trước khi model thấy.
- **Đếm và suy luận số học:** VLM đếm kém; không dùng cho bài toán đếm.
- **VRAM:** RTX 5060 8GB, một request GPU tại một thời điểm (chạy song song chậm hơn
  tuần tự). Admission fail-closed. Đặt `OLLAMA_MAX_LOADED_MODELS=2` và
  `OLLAMA_NUM_PARALLEL=1` (xem `.env.example`).
- **Khoá API preset từng bị dán vào chat:** cần xoay khoá (lưu ở secret Worker `DEMO_API_KEY`).
- **Modal cold start:** 162 s lần đầu, 29 s các lần sau (cache JIT CUDA) tới khi
  sẵn sàng; lượt đầu 19–25 s, sau đó 3–12 s. GPU tự tắt sau 2 phút rảnh.
- **Dấu tiếng Việt:** rủi ro cao nhất ở tiền và ngày; `diacritic_error_rate`
  tồn tại để đo đúng lỗi này.
- **Queue consumer chưa có:** message mang id; chỉ cần cho luồng upload riêng
  tư, không cần cho demo mẫu.
- **Clippy có thể bị skip** nếu toolchain chưa cài component.
