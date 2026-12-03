# Bài học (append-only)

Chỉ thêm vào cuối từng nhóm; không sửa hay xoá mục cũ (nếu sai, thêm mục mới đính chính).
Mỗi mục: ngày, chuyện gì xảy ra, vì sao, lần sau làm gì.

## SUCCESS

- 2026-11-30 — Đo từng bước trước khi tối ưu. Gửi đúng request tới Ollama, đọc `load_duration`/`prompt_eval_*`/`eval_*`: decode chiếm phần lớn, prefill nhỏ. Lần sau: đo rồi mới sửa; muốn nhanh hơn thì sinh ít token hơn.
- 2026-11-30 — Adaptive verify: đọc nhanh (`think:false`) -> OCR đối chiếu -> chỉ đọc lại có suy luận khi có cờ. p50 13.4 s -> 7.3 s, độ chính xác giữ nguyên. Lần sau: tắt suy luận chỉ khi có lưới an toàn.
- 2026-11-30 — Cold start Modal: đọc tuần tự weights vào page cache, chạy thử một ảnh nhỏ trước khi mở cổng, lưu `CUDA_CACHE_PATH` trên Volume. 162 s -> 29 s các lần sau. Lần sau: kiểm tra lại cả hai bẫy (filesystem tải lười, JIT trên GPU cũ).
- 2026-11-30 — Prompt `extract-v3` (chứng từ Việt Nam không in đơn vị là VND) sửa mâu thuẫn spec thay vì sửa ground truth; chạy lại cả model cũ để chắc không kém đi.
- 2026-12-01 — Đọc lớp chữ trước + dựng trước trang kế: PDF số gần như miễn phí (40 trang 5.3 s), PDF quét 3.1 s/trang. Lần sau: dùng lại cách này cho tài liệu dài.
- 2026-12-01 — Model từ xa theo request dùng lại cùng pipeline; guard SSRF được viết trước khi mở tính năng. Lần sau: viết guard và test trước tính năng nhận URL của người lạ.
- 2026-12-01 — Script giả (biến môi trường) cho helper PDF cho phép test code PDF khi chưa có PyMuPDF.
- 2026-12-01 — Điều khiển Chromium thật qua CDP chạy 11/11 bước, 0 lỗi console. Lần sau: kiểm UI bằng đường người dùng thật.
- 2026-12-01 — Điều phối subagent song song theo model (sonnet viết docs, haiku rà chữ cũ, opus rà lỗi/bảo mật code mới): opus tìm ra 12 vấn đề thật, gồm 2 lỗi mức cao (kho job đầy chặn tính năng 30 phút; job tài liệu chiếm GPU của request tương tác) mà test của mình không bắt. Lần sau: luôn cho một lượt review đối kháng chạy sau khi tính năng xong và trước khi deploy.

- 2026-12-01 — Cờ lỗi dấu tên (`supplier_name diacritics differ from OCR text`, cảnh báo nhẹ, không ép đọc lại): trên bản công khai receipt-06 giờ hiện cờ cho "BÃY" mà trước đó im lặng. Lần sau: lỗi im lặng biết trước thì thêm tín hiệu cảnh báo rẻ thay vì chờ model tốt hơn.
- 2026-12-01 — Phân công subagent theo model lần hai (sonnet vá Worker, sonnet sửa PDF/cancel, opus thiết kế cờ dấu, sonnet chạy Python/PDF thật bằng uv, sonnet khảo sát OCR): cả 5 xong, tôi tích hợp và kiểm lại; subagent PDF thật tìm ra một lỗi helper (trang một ký tự lặp bị coi là có chữ).
- 2026-12-03 — Thêm endpoint nội bộ `POST /v1/internal/analyze` cho service binding từ `knowledge-assistant` (dùng `X-Internal-Token` so sánh hằng thời gian + ngân sách ngày riêng `INTERNAL_DAILY_LIMIT=50`, giữ nguyên hành vi demo công khai).

## FAILURE

- 2026-11-30 — `keep_alive: "-1"` bị Ollama từ chối (HTTP 400). Lần sau: dùng số hoặc chuỗi có đơn vị (`"-1m"`); gateway có `normalize_keep_alive`.
- 2026-11-30 — Model "suy nghĩ" ăn hết `max_tokens` nên JSON bị cắt. Lần sau: ngân sách đủ lớn và kiểm tra `done_reason == "length"` để trả `output_truncated`.
- 2026-11-30 — Prompt `extract-v2` khiến model API trả `currency: null` cho 6/8 biên lai (95.0%, 7 cờ). Lần sau: viết quy tắc rõ ràng ở prompt; model "ngoan" làm lộ mâu thuẫn spec.
- 2026-11-30 — Số trong JSON để gửi byte phình ~4 lần. Lần sau: dùng base64; vẫn chấp nhận mảng số để tương thích.
- 2026-12-01 — Gọi thẳng API vào container Modal đang ngủ: proxy bỏ cuộc sau ~128 s trong khi việc vẫn chạy, các lượt sau báo `gpu_saturated`. Lần sau: Worker gọi `/health` đánh thức GPU trước khi gửi phân tích.
- 2026-12-01 — File test tên `inspect.py` che mất `inspect` của stdlib, mọi lệnh helper lỗi với thông báo sai "invalid_pdf". Lần sau: không đặt tên file trùng stdlib; chạy Python với `-I`.
- 2026-12-01 — `pkill -f` khớp luôn lệnh shell của chính mình (exit 144). Lần sau: dùng `pgrep -x` hoặc PID.
- 2026-12-01 — Truyền base64 lớn làm đối số curl: "Argument list too long". Lần sau: đưa qua stdin.
- 2026-12-01 — Script UI click nhầm nút vì `startsWith` khớp cả nút chuyển chế độ, tắt mất đồng ý. Lần sau: khớp chính xác và kiểm tra idempotent.
- 2026-12-01 — File khoá trong scratchpad bị xoá giữa phiên. Lần sau: không dựa vào scratchpad cho secret; hỏi lại người dùng.
- 2026-12-01 — Kho job giữ job đã xong 30 phút nhưng đếm chung với giới hạn 16: 16 PDF chữ rẻ tiền chặn mọi người; job tài liệu xin slot GPU liên tục nên request tương tác bị `gpu_saturated`. Đã sửa (dọn job xong cũ nhất khi đầy; nghỉ 400 ms giữa các trang; supervisor đánh dấu job lỗi khi panic; huỷ ở trang cuối ra `cancelled`). Lần sau: với bộ nhớ có giới hạn, đặt chính sách loại bỏ ngay từ đầu; với tài nguyên dùng chung, thiết kế nhường chỗ.

- 2026-12-01 — Tưởng đã nhường GPU cho request tương tác bằng cách nghỉ 400 ms giữa các trang, nhưng đo thật (job 29 trang + một request chen vào) vẫn `gpu_saturated`: admission không chờ nên khoảng nghỉ ngắn gần như không trúng. Lần sau: kiểm bằng phép đo có request cạnh tranh, và thiết kế ưu tiên thật (hàng chờ/cờ "đang có người chờ") thay vì khe thời gian.

- 2026-12-01 — Sửa thật cho vụ nhường GPU: cờ "có request đang chờ" (job nghỉ trước mỗi trang) + request chờ tối đa 20 s khi có job đang chạy. Đo lại trên bản công khai: request chen ngang giữa job 29 trang giờ chạy được (14.8 s gồm chờ), job vẫn xong đủ 29 trang trong 84.4 s. Lần sau: sửa theo phép đo có cạnh tranh, rồi đo lại đúng kịch bản đó.

- 2026-12-01 — Binding Rate Limiting của Cloudflare KHÔNG chặn: burst 12 request song song tới `/v1/demo/analyze` (giới hạn 6/phút) không có cái nào bị 429, và 300 request song song tới tuyến job (giới hạn 120/phút) cũng không. Giới hạn đó đã "hoạt động" trên giấy từ đầu mà không ai đo. Đã thay bằng bộ đếm D1 theo IP-theo-phút (đo lại: 12 burst -> 6 qua, 6 bị 429; 300 poll -> 118 qua, 180 bị 429). Lần sau: mọi giới hạn phải được kiểm bằng burst thật trước khi tin.
- 2026-12-01 — Thư mục scratchpad bị dọn lần thứ hai giữa phiên (mất script test, PDF thử, file key). Lần sau: script/test đáng giữ phải nằm trong repo (hoặc thư mục bền), không để scratchpad.

## WARNING

- Hai model cùng thường trú phụ thuộc thứ tự nạp (VLM trước, rồi OCR) và `OLLAMA_MAX_LOADED_MODELS=2`; preflight VRAM phải biết model của mình đã nằm sẵn (2026-11-30).
- Chạy song song VLM + OCR trên một GPU chậm hơn tuần tự (decode 182 -> 34 token/s) (2026-11-30).
- Cloud GPU rẻ có thể hết chỗ: khai báo dự phòng L4 -> A10G -> T4; proxy web Modal cắt ở ~150 s (2026-11-30).
- Bộ ảnh tổng hợp chỉ là smoke; không báo 95.7% như chất lượng thật (2026-11-30).
- "Mang API của bạn" trên server công khai là SSRF cho tới khi có guard (https:443, chặn IP riêng gồm NAT64/6to4, kiểm DNS, không redirect); khoá đi một chiều, không log, và phải đổi khoá nếu từng dán vào chat (2026-12-01).
- Job lưu trong bộ nhớ biến mất khi container khởi động lại (2026-12-01).
- Chrome extension miễn phí có thể mất kết nối; giữ đường chạy headless dự phòng. Chromium của Playwright thiếu thư viện hệ thống (libnspr4); dùng Chromium snap (2026-12-01).
- Trạng thái đồng ý trong UI được giữ giữa các lần chạy (chủ ý) (2026-12-01).
- (Đã vá 2026-12-01: rate limit tuyến job và hạn mức ngày; xem mục FAILURE về binding Rate Limiting.)
- Gateway nên `.no_proxy()` cho client gọi model từ xa: biến proxy trong môi trường sẽ làm guard IP kiểm tra proxy thay vì đích (đã vá 2026-12-01).
