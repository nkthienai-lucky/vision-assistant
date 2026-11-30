"""Generate the synthetic Vietnamese invoice/receipt smoke set.

Every image is rendered from fictional data, so its ground truth is exact and
the files carry no third-party license or privacy burden. The set is
**synthetic smoke evidence only**: clean renders are easier than real photos,
so scores here must never be reported as real-document quality.

Run (from the repo root):

    uvx --with pillow==13.0.0 python eval/synth/generate.py

The output is deterministic for a given seed and Pillow version. It rewrites
`eval/fixtures/*.png` and the `entries`/`dataset` blocks of `eval/manifest.json`.
"""

from __future__ import annotations

import hashlib
import json
import random
from dataclasses import dataclass
from datetime import date, timedelta
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageFilter, ImageFont

SEED = 20261130
GENERATOR_VERSION = "synth-vn-v1"
EVAL_DIR = Path(__file__).resolve().parent.parent
FIXTURES = EVAL_DIR / "fixtures"
MANIFEST = EVAL_DIR / "manifest.json"
FONT_DIR = Path("/usr/share/fonts/truetype/dejavu")
DISCLAIMER = "Chứng từ tổng hợp dùng để kiểm thử – không có giá trị pháp lý"

# Fictional names and places. Tax ids start with 99, which is not a
# Vietnamese province code, so they cannot collide with a real enterprise.
COMPANY_PREFIX = [
    "Công ty TNHH",
    "Công ty Cổ phần",
    "Công ty TNHH MTV",
    "Doanh nghiệp Tư nhân",
]
COMPANY_CORE = [
    "Thương mại Dịch vụ Ánh Dương Xanh",
    "Kỹ thuật Hưng Thịnh Phát",
    "Thực phẩm Sạch Đồng Quê",
    "Vật liệu Xây dựng Tường Vân",
    "Giải pháp Phần mềm Lạc Hồng",
    "In ấn Bao bì Thiên Ân",
    "Nội thất Gỗ Mộc Lâm",
    "Điện máy Quang Huy",
    "Văn phòng phẩm Trúc Xanh",
    "Dược phẩm An Khang Thịnh",
]
STORES = [
    "Cửa hàng Tạp hoá Bà Tư",
    "Quán Cà phê Gió Chiều",
    "Nhà sách Hoa Sữa",
    "Siêu thị Mini Phú Quý",
    "Tiệm Bánh mì Ông Bảy",
    "Nhà hàng Cơm Niêu Đất Việt",
    "Cửa hàng Trái cây Vườn Nhà",
    "Quán Phở Gánh Hàng Rong",
]
STREETS = [
    "Nguyễn Trãi",
    "Lê Lợi",
    "Trần Hưng Đạo",
    "Hai Bà Trưng",
    "Phạm Ngũ Lão",
    "Lý Thường Kiệt",
    "Điện Biên Phủ",
]
DISTRICTS = [
    "Phường Bến Nghé, Quận 1, TP. Hồ Chí Minh",
    "Phường Tràng Tiền, Quận Hoàn Kiếm, Hà Nội",
    "Phường Thạch Thang, Quận Hải Châu, Đà Nẵng",
    "Phường Tân Định, Quận 1, TP. Hồ Chí Minh",
    "Phường Cửa Nam, Quận Hoàn Kiếm, Hà Nội",
]
INVOICE_ITEMS = [
    ("Giấy in A4 Định lượng 80gsm", "Ram", 65_000),
    ("Mực in laser đen", "Hộp", 420_000),
    ("Bàn làm việc gỗ sồi", "Cái", 2_350_000),
    ("Ghế xoay văn phòng", "Cái", 1_180_000),
    ("Dịch vụ bảo trì máy lạnh", "Lần", 350_000),
    ("Cáp mạng Cat6 (cuộn 305m)", "Cuộn", 1_950_000),
    ("Bút bi xanh", "Hộp", 48_000),
    ("Phí vận chuyển nội thành", "Chuyến", 150_000),
    ("Phần mềm kế toán (gói năm)", "Gói", 4_500_000),
    ("Thùng carton 5 lớp", "Cái", 18_500),
    ("Nước uống đóng chai 500ml", "Thùng", 96_000),
    ("Đèn LED âm trần 12W", "Bộ", 135_000),
]
RECEIPT_ITEMS = [
    ("Cà phê sữa đá", 29_000),
    ("Bạc xỉu", 32_000),
    ("Trà đào cam sả", 39_000),
    ("Bánh mì thịt nướng", 25_000),
    ("Phở bò tái chín", 55_000),
    ("Cơm niêu cá kho tộ", 89_000),
    ("Sữa tươi không đường 1L", 36_500),
    ("Mì gói hảo hạng (thùng)", 112_000),
    ("Táo Mỹ (kg)", 79_000),
    ("Sổ tay bìa da", 68_000),
    ("Nước suối 1.5L", 12_000),
    ("Dầu ăn đậu nành 2L", 98_000),
    ("Kẹo dừa Bến Tre", 45_000),
    ("Chuối già Nam Mỹ (nải)", 42_000),
]

DIGITS = ["không", "một", "hai", "ba", "bốn", "năm", "sáu", "bảy", "tám", "chín"]


def vnd(amount: int) -> str:
    return f"{amount:,}".replace(",", ".")


def _three_digits(number: int, full: bool) -> str:
    hundreds, rest = divmod(number, 100)
    tens, units = divmod(rest, 10)
    words: list[str] = []
    if full or hundreds:
        words += [DIGITS[hundreds], "trăm"]
    if tens > 1:
        words += [DIGITS[tens], "mươi"]
        if units == 1:
            words.append("mốt")
        elif units == 5:
            words.append("lăm")
        elif units:
            words.append(DIGITS[units])
    elif tens == 1:
        words.append("mười")
        if units == 5:
            words.append("lăm")
        elif units:
            words.append(DIGITS[units])
    elif units:
        if words:
            words.append("lẻ")
        words.append(DIGITS[units])
    return " ".join(words)


def amount_in_words(amount: int) -> str:
    units = ["", "nghìn", "triệu", "tỷ"]
    groups: list[int] = []
    while amount:
        amount, group = divmod(amount, 1000)
        groups.append(group)
    words: list[str] = []
    for index in range(len(groups) - 1, -1, -1):
        group = groups[index]
        if group == 0:
            continue
        words.append(_three_digits(group, full=index < len(groups) - 1))
        if units[index]:
            words.append(units[index])
    text = " ".join(words).strip()
    return text[:1].upper() + text[1:] + " đồng chẵn."


def font(name: str, size: int) -> ImageFont.FreeTypeFont:
    return ImageFont.truetype(str(FONT_DIR / name), size)


@dataclass
class Doc:
    image: Image.Image
    truth: dict


def make_tax_id(rng: random.Random) -> str:
    return "99" + "".join(str(rng.randint(0, 9)) for _ in range(8))


def make_date(rng: random.Random) -> date:
    return date(2026, 1, 1) + timedelta(days=rng.randint(0, 300))


def render_invoice(rng: random.Random, serif: bool) -> Doc:
    width, height = 1654, 2339  # A4 at 200 dpi
    image = Image.new("RGB", (width, height), "white")
    draw = ImageDraw.Draw(image)
    regular = "DejaVuSerif.ttf" if serif else "DejaVuSans.ttf"
    bold = "DejaVuSerif-Bold.ttf" if serif else "DejaVuSans-Bold.ttf"
    f_title, f_bold, f_text, f_small = font(bold, 52), font(bold, 30), font(regular, 30), font(regular, 24)

    seller_core, buyer_core = rng.sample(COMPANY_CORE, 2)
    supplier = f"{rng.choice(COMPANY_PREFIX)} {seller_core}"
    tax_id = make_tax_id(rng)
    invoice_no = f"{rng.randint(1, 9_999_999):07d}"
    issued = make_date(rng)
    address = f"Số {rng.randint(1, 450)} đường {rng.choice(STREETS)}, {rng.choice(DISTRICTS)}"
    buyer = f"{rng.choice(COMPANY_PREFIX)} {buyer_core}"

    x, y = 110, 100
    draw.text((width // 2, y), "HÓA ĐƠN GIÁ TRỊ GIA TĂNG", font=f_title, fill="black", anchor="mt")
    y += 80
    draw.text((width // 2, y), "(Bản thể hiện của hóa đơn điện tử)", font=f_small, fill="black", anchor="mt")
    y += 50
    draw.text(
        (width // 2, y),
        f"Ngày {issued.day:02d} tháng {issued.month:02d} năm {issued.year}",
        font=f_text,
        fill="black",
        anchor="mt",
    )
    draw.text((width - 110, 110), f"Ký hiệu: 1C{issued.year % 100}TAA", font=f_small, fill="black", anchor="ra")
    draw.text((width - 110, 150), f"Số: {invoice_no}", font=f_bold, fill="#b00000", anchor="ra")
    y += 90
    draw.line((x, y, width - x, y), fill="black", width=2)
    y += 30
    for label, value, face in [
        ("Đơn vị bán hàng: ", supplier.upper(), f_bold),
        ("Mã số thuế: ", tax_id, f_bold),
        ("Địa chỉ: ", address, f_text),
        ("Điện thoại: ", f"028 {rng.randint(3000, 3999)} {rng.randint(1000, 9999)}", f_text),
    ]:
        draw.text((x, y), label, font=f_text, fill="black")
        draw.text((x + draw.textlength(label, font=f_text), y), value, font=face, fill="black")
        y += 50
    y += 10
    draw.line((x, y, width - x, y), fill="black", width=2)
    y += 30
    for label, value in [
        ("Tên đơn vị mua hàng: ", buyer),
        ("Hình thức thanh toán: ", rng.choice(["TM/CK", "Chuyển khoản", "Tiền mặt"])),
    ]:
        draw.text((x, y), label + value, font=f_text, fill="black")
        y += 50
    y += 30

    columns = [x, x + 90, x + 760, x + 900, x + 1010, x + 1230, width - x]
    headers = ["STT", "Tên hàng hóa, dịch vụ", "ĐVT", "SL", "Đơn giá", "Thành tiền"]
    row_h = 62
    draw.rectangle((columns[0], y, columns[-1], y + row_h), outline="black", width=2, fill="#eeeeee")
    for index, header in enumerate(headers):
        draw.text(((columns[index] + columns[index + 1]) // 2, y + row_h // 2), header, font=f_bold, fill="black", anchor="mm")
    y += row_h
    items = rng.sample(INVOICE_ITEMS, rng.randint(3, 6))
    subtotal = 0
    for number, (name, unit, price) in enumerate(items, start=1):
        quantity = rng.randint(1, 12)
        line_total = quantity * price
        subtotal += line_total
        cells = [str(number), name, unit, str(quantity), vnd(price), vnd(line_total)]
        draw.rectangle((columns[0], y, columns[-1], y + row_h), outline="black", width=1)
        for index, cell in enumerate(cells):
            if index == 1:
                draw.text((columns[1] + 12, y + row_h // 2), cell, font=f_text, fill="black", anchor="lm")
            elif index >= 4:
                draw.text((columns[index + 1] - 12, y + row_h // 2), cell, font=f_text, fill="black", anchor="rm")
            else:
                draw.text(((columns[index] + columns[index + 1]) // 2, y + row_h // 2), cell, font=f_text, fill="black", anchor="mm")
        y += row_h
    for col in columns:
        draw.line((col, y - row_h * (len(items) + 1), col, y), fill="black", width=1)

    vat_rate = rng.choice([8, 10])
    vat_amount = subtotal * vat_rate // 100
    total = subtotal + vat_amount
    y += 30
    for label, value, face in [
        ("Cộng tiền hàng:", vnd(subtotal), f_text),
        (f"Thuế suất GTGT: {vat_rate}%      Tiền thuế GTGT:", vnd(vat_amount), f_text),
        ("Tổng cộng tiền thanh toán:", vnd(total), f_bold),
    ]:
        draw.text((columns[4] - 20, y), label, font=face, fill="black", anchor="ra")
        draw.text((columns[-1] - 12, y), value, font=face, fill="black", anchor="ra")
        y += 54
    y += 10
    line = ""
    for word in f"Số tiền viết bằng chữ: {amount_in_words(total)}".split():
        candidate = f"{line} {word}".strip()
        if draw.textlength(candidate, font=f_text) > width - 2 * x:
            draw.text((x, y), line, font=f_text, fill="black")
            y += 46
            line = word
        else:
            line = candidate
    draw.text((x, y), line, font=f_text, fill="black")
    y += 110
    draw.text((x + 200, y), "Người mua hàng", font=f_bold, fill="black", anchor="mt")
    draw.text((width - x - 260, y), "Người bán hàng", font=f_bold, fill="black", anchor="mt")
    draw.text((width - x - 260, y + 50), "(Ký, ghi rõ họ tên)", font=f_small, fill="black", anchor="mt")
    draw.text((width // 2, height - 90), DISCLAIMER, font=f_small, fill="#555555", anchor="mt")

    truth = {
        "document_type": "invoice_vn",
        "supplier_name": supplier,
        "issue_date": issued.isoformat(),
        "total_amount": total,
        "currency": "VND",
        "tax_id": tax_id,
        "invoice_no": invoice_no,
    }
    return Doc(image, truth)


def render_receipt(rng: random.Random, small: bool) -> Doc:
    width = 640
    f_size = 19 if small else 26
    # DejaVu Sans Mono lacks precomposed Vietnamese glyphs (e.g. U+1ED5) and
    # stacks marks badly, so receipts use the proportional face.
    f_text, f_bold, f_head = font("DejaVuSans.ttf", f_size), font("DejaVuSans-Bold.ttf", f_size), font("DejaVuSans-Bold.ttf", f_size + 8)
    line_h = f_size + 12
    store = rng.choice(STORES)
    issued = make_date(rng)
    print_tax = rng.random() < 0.5
    tax_id = make_tax_id(rng) if print_tax else None
    count = rng.randint(9, 14) if small else rng.randint(3, 6)
    items = [(name, price, rng.randint(1, 4)) for name, price in rng.sample(RECEIPT_ITEMS, count)]
    total = sum(price * qty for _, price, qty in items)
    paid = ((total // 50_000) + 1) * 50_000

    height = 420 + line_h * (len(items) * (2 if small else 1) + 14)
    image = Image.new("RGB", (width, height), "#fbfaf6")
    draw = ImageDraw.Draw(image)
    margin, y = 30, 30
    draw.text((width // 2, y), store.upper(), font=f_head, fill="black", anchor="mt")
    y += line_h + 16
    draw.text((width // 2, y), f"{rng.randint(1, 300)} {rng.choice(STREETS)}", font=f_text, fill="black", anchor="mt")
    y += line_h
    if tax_id:
        draw.text((width // 2, y), f"MST: {tax_id}", font=f_text, fill="black", anchor="mt")
        y += line_h
    draw.text((width // 2, y), "PHIẾU THANH TOÁN", font=f_bold, fill="black", anchor="mt")
    y += line_h + 6
    draw.text(
        (margin, y),
        f"Ngày: {issued.day:02d}/{issued.month:02d}/{issued.year}  {rng.randint(7, 21):02d}:{rng.randint(0, 59):02d}",
        font=f_text,
        fill="black",
    )
    y += line_h
    draw.text((margin, y), f"Thu ngân: NV{rng.randint(1, 30):02d}", font=f_text, fill="black")
    y += line_h
    dash = "-" * int((width - 2 * margin) / draw.textlength("-", font=f_text))
    draw.text((margin, y), dash, font=f_text, fill="black")
    y += line_h
    if small:
        draw.text((margin, y), "Tên hàng", font=f_bold, fill="black")
        draw.text((width - margin - 330, y), "SL", font=f_bold, fill="black", anchor="ra")
        draw.text((width - margin - 170, y), "Đ.giá", font=f_bold, fill="black", anchor="ra")
        draw.text((width - margin, y), "T.tiền", font=f_bold, fill="black", anchor="ra")
        y += line_h
    for name, price, qty in items:
        if small:
            draw.text((margin, y), name, font=f_text, fill="black")
            y += line_h
            draw.text((width - margin - 330, y), str(qty), font=f_text, fill="black", anchor="ra")
            draw.text((width - margin - 170, y), vnd(price), font=f_text, fill="black", anchor="ra")
        else:
            draw.text((margin, y), f"{qty} x {name}", font=f_text, fill="black")
        draw.text((width - margin, y), vnd(price * qty), font=f_text, fill="black", anchor="ra")
        y += line_h
    draw.text((margin, y), dash, font=f_text, fill="black")
    y += line_h
    for label, value, face in [
        ("TỔNG CỘNG:", vnd(total), f_bold),
        ("Tiền khách đưa:", vnd(paid), f_text),
        ("Tiền thối lại:", vnd(paid - total), f_text),
    ]:
        draw.text((margin, y), label, font=face, fill="black")
        draw.text((width - margin, y), value, font=face, fill="black", anchor="ra")
        y += line_h
    y += 10
    draw.text((width // 2, y), "Cảm ơn quý khách. Hẹn gặp lại!", font=f_text, fill="black", anchor="mt")
    y += line_h + 10
    disclaimer_font = font("DejaVuSans.ttf", 15)
    draw.text((width // 2, y), DISCLAIMER, font=disclaimer_font, fill="#666666", anchor="mt")
    image = image.crop((0, 0, width, y + 50))

    truth = {
        "document_type": "receipt_vn",
        "supplier_name": store,
        "issue_date": issued.isoformat(),
        "total_amount": total,
        "currency": "VND",
        "tax_id": tax_id,
        "invoice_no": None,
    }
    return Doc(image, truth)


def phone_capture(rng: random.Random, page: Image.Image) -> Image.Image:
    """Simulate a hand-held phone photo: table background, tilt, perspective, blur, uneven light, noise."""
    page = page.convert("RGB")
    angle = rng.uniform(3, 7) * rng.choice([-1, 1])
    tilted = page.rotate(angle, resample=Image.Resampling.BICUBIC, expand=True, fillcolor=(0, 0, 0))
    mask = Image.new("L", page.size, 255).rotate(angle, resample=Image.Resampling.BICUBIC, expand=True)

    pad = 140
    canvas = Image.new("RGB", (tilted.width + 2 * pad, tilted.height + 2 * pad), (118, 96, 74))
    grain = Image.effect_noise(canvas.size, 30).convert("RGB")
    canvas = Image.blend(canvas, grain, 0.18)
    canvas.paste(tilted, (pad + rng.randint(-40, 40), pad + rng.randint(-40, 40)), mask)

    w, h = canvas.size
    k = 0.04
    quad = (
        rng.uniform(0, k) * w, rng.uniform(0, k) * h,
        rng.uniform(0, k) * w, h - rng.uniform(0, k) * h,
        w - rng.uniform(0, k) * w, h - rng.uniform(0, k) * h,
        w - rng.uniform(0, k) * w, rng.uniform(0, k) * h,
    )
    warped = canvas.transform(canvas.size, Image.Transform.QUAD, quad, resample=Image.Resampling.BICUBIC)

    # Oversize the gradient before rotating so no hard-edged corner fill
    # remains after cropping back to the photo size.
    side = int((w * w + h * h) ** 0.5) + 2
    light = Image.linear_gradient("L").resize((side, side)).rotate(rng.uniform(0, 360), resample=Image.Resampling.BICUBIC)
    left, top = (side - w) // 2, (side - h) // 2
    light = light.crop((left, top, left + w, top + h))
    shade = Image.merge("RGB", [light.point(lambda v: 165 + v * 90 // 255)] * 3)
    warped = ImageChops.multiply(warped, shade)
    warped = warped.filter(ImageFilter.GaussianBlur(rng.uniform(0.8, 1.4)))
    noise = Image.effect_noise(warped.size, 18).convert("RGB")
    warped = Image.blend(warped, noise, 0.06)
    scale = 0.75
    return warped.resize((int(w * scale), int(h * scale)), Image.Resampling.LANCZOS)


PLAN = (
    [("invoice", "clean", f"invoice-{i:02d}") for i in range(1, 9)]
    + [("invoice", "phone_skew", f"invoice-{i:02d}") for i in range(9, 13)]
    + [("receipt", "small_text_table", f"receipt-{i:02d}") for i in range(1, 5)]
    + [("receipt", "public_sample", f"receipt-{i:02d}") for i in range(5, 9)]
)


def main() -> None:
    rng = random.Random(SEED)
    FIXTURES.mkdir(parents=True, exist_ok=True)
    manifest = json.loads(MANIFEST.read_text(encoding="utf-8"))
    by_id = {entry["id"]: entry for entry in manifest["entries"]}
    entries = []
    for index, (kind, slice_name, doc_id) in enumerate(PLAN):
        if kind == "invoice":
            doc = render_invoice(rng, serif=index % 2 == 1)
        else:
            doc = render_receipt(rng, small=slice_name == "small_text_table")
        image = phone_capture(rng, doc.image) if slice_name == "phone_skew" else doc.image
        if slice_name == "phone_skew":
            # Phone cameras emit JPEG; it also keeps the noisy photos small.
            path = FIXTURES / f"{doc_id}.jpg"
            image.save(path, format="JPEG", quality=85)
        else:
            path = FIXTURES / f"{doc_id}.png"
            image.save(path, format="PNG", optimize=True)
        previous = by_id.get(doc_id, {})
        if previous and previous.get("slice") != slice_name:
            raise SystemExit(f"slice mismatch for {doc_id}")
        entries.append(
            {
                "id": doc_id,
                "path": f"fixtures/{path.name}",
                "document_type": doc.truth["document_type"],
                "slice": slice_name,
                "status": "ready",
                "provenance": "synthetic",
                "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
                "ground_truth": doc.truth,
            }
        )
    manifest["notes"] = (
        "Synthetic smoke set: every image is rendered from fictional data by "
        "eval/synth/generate.py, so ground truth is exact. Results are pipeline "
        "smoke evidence only and must not be reported as real-document quality."
    )
    manifest["dataset"] = {
        "kind": "synthetic",
        "generator": "eval/synth/generate.py",
        "generator_version": GENERATOR_VERSION,
        "seed": SEED,
        "license": "Generated for this repository; no third-party content.",
    }
    manifest["entries"] = entries
    MANIFEST.write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(f"wrote {len(entries)} fixtures to {FIXTURES}")


if __name__ == "__main__":
    main()
