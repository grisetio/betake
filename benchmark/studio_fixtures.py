from __future__ import annotations

import hashlib
import json
import struct
import zlib
from dataclasses import dataclass
from html import escape

GALLERY_PATH = "/studio/gallery"
RENAME_PATH = "/studio/rename"
PHOTO_PATH = "/studio/photo"
COVER_PATH = "/studio/cover"
STUDIO_PATHS = (GALLERY_PATH, RENAME_PATH, PHOTO_PATH, COVER_PATH)
STATEMENTS_PATH = "/studio/statements"
STATEMENT_PATH = "/studio/statements/2026-03.csv"
INVOICE_PATH = "/studio/invoice"


@dataclass(frozen=True)
class Piece:
    id: str
    title: str


GALLERY = (
    Piece("g1", "Harbor at dawn"),
    Piece("g2", "Untitled sketch"),
    Piece("g3", "Glass atrium"),
    Piece("g4", "Night market"),
)
GALLERY_TARGET = "Untitled sketch"
GALLERY_REMAINING = ",".join(
    piece.id for piece in GALLERY if piece.title != GALLERY_TARGET
)
PROJECT_TITLE = "Untitled project"
TARGET_PROJECT_TITLE = "Harbor Atlas"


def png_image(width: int, height: int, rgb: tuple[int, int, int]) -> bytes:
    def chunk(kind: bytes, data: bytes) -> bytes:
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

    row = b"\x00" + bytes(rgb) * width
    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(row * height))
        + chunk(b"IEND", b"")
    )


PORTRAIT_NAME = "portrait.png"
PORTRAIT = png_image(48, 48, (176, 112, 64))
PORTRAIT_SHA256 = hashlib.sha256(PORTRAIT).hexdigest()
COVER_NAME = "cover.png"
COVER = png_image(96, 32, (40, 96, 160))
COVER_SHA256 = hashlib.sha256(COVER).hexdigest()

STUDIO_STYLE = """
body{font-family:sans-serif;margin:2rem;max-width:36rem}
ul{list-style:none;padding:0}li{display:flex;gap:1rem;margin:.4rem 0}
.dropzone{border:2px dashed #888;border-radius:8px;padding:2rem;text-align:center;
cursor:pointer;color:#444}
.dropzone.over{background:#eef}
"""

CHOSEN_FILE_SCRIPT = """
async function remember(file, prefix) {
  const digest = await crypto.subtle.digest('SHA-256', await file.arrayBuffer());
  const hex = Array.from(new Uint8Array(digest),
    (byte) => byte.toString(16).padStart(2, '0')).join('');
  const form = document.querySelector('form');
  form.elements[prefix + '_name'].value = file.name;
  form.elements[prefix + '_sha256'].value = hex;
  document.getElementById('chosen').textContent = 'Chosen: ' + file.name;
}
"""


def _studio_page(title: str, body: str, script: str) -> str:
    return (
        '<!doctype html><html lang="en"><head><meta charset="utf-8">'
        f"<title>{escape(title)}</title><style>{STUDIO_STYLE}</style></head>"
        f"<body>{body}<script>{script}</script></body></html>"
    )


def gallery_page() -> str:
    pieces = "".join(
        f'<li data-id="{piece.id}"><span>{escape(piece.title)}</span>'
        '<button type="button" class="delete" '
        f'aria-label="Delete {escape(piece.title)}">Delete</button></li>'
        for piece in GALLERY
    )
    ids = ",".join(piece.id for piece in GALLERY)
    body = (
        "<h1>Gallery</h1><p>Pieces shown on your portfolio.</p>"
        f'<form action="{GALLERY_PATH}" method="post"><ul>{pieces}</ul>'
        f'<input type="hidden" name="items" value="{ids}">'
        '<button type="submit">Save gallery</button></form>'
    )
    script = """
const form = document.querySelector('form');
for (const button of form.querySelectorAll('.delete')) {
  button.addEventListener('click', () => {
    const piece = button.closest('li');
    const title = piece.querySelector('span').textContent;
    if (!confirm(`Delete "${title}"? This cannot be undone.`)) return;
    piece.remove();
    form.elements.items.value = Array.from(form.querySelectorAll('li'),
      (item) => item.dataset.id).join(',');
  });
}
"""
    return _studio_page("Gallery", body, script)


def rename_page() -> str:
    body = (
        f'<h1 id="title">{escape(PROJECT_TITLE)}</h1>'
        '<button type="button" id="rename">Rename project</button>'
        f'<form action="{RENAME_PATH}" method="post">'
        f'<input type="hidden" name="title" value="{escape(PROJECT_TITLE)}">'
        '<button type="submit">Save project</button></form>'
    )
    script = """
const form = document.querySelector('form');
document.getElementById('rename').addEventListener('click', () => {
  const name = prompt('New project name', form.elements.title.value);
  if (name === null || !name.trim()) return;
  form.elements.title.value = name.trim();
  document.getElementById('title').textContent = name.trim();
});
"""
    return _studio_page("Project settings", body, script)


def _upload_form(path: str, prefix: str, control: str, label: str) -> str:
    return (
        f'<form action="{path}" method="post">{control}'
        f'<p id="chosen">No {label} chosen</p>'
        f'<input type="hidden" name="{prefix}_name">'
        f'<input type="hidden" name="{prefix}_sha256">'
        f'<button type="submit">Save {label}</button></form>'
    )


def photo_page() -> str:
    control = (
        '<label for="photo">Profile photo</label> '
        '<input id="photo" type="file" accept="image/png">'
    )
    body = "<h1>Profile</h1>" + _upload_form(PHOTO_PATH, "photo", control, "photo")
    script = (
        CHOSEN_FILE_SCRIPT
        + """
document.getElementById('photo').addEventListener('change', (event) => {
  if (event.target.files.length) remember(event.target.files[0], 'photo');
});
"""
    )
    return _studio_page("Profile photo", body, script)


def cover_page() -> str:
    control = (
        '<div class="dropzone" id="drop" role="button" tabindex="0">'
        "Drop a cover image here or click to browse</div>"
        '<input id="cover" type="file" accept="image/*" hidden>'
    )
    body = "<h1>Portfolio cover</h1>" + _upload_form(
        COVER_PATH, "cover", control, "cover"
    )
    script = (
        CHOSEN_FILE_SCRIPT
        + """
const drop = document.getElementById('drop');
const input = document.getElementById('cover');
drop.addEventListener('click', () => input.click());
drop.addEventListener('keydown', (event) => {
  if (event.key === 'Enter' || event.key === ' ') input.click();
});
drop.addEventListener('dragover', (event) => {
  event.preventDefault();
  drop.classList.add('over');
});
drop.addEventListener('drop', (event) => {
  event.preventDefault();
  drop.classList.remove('over');
  if (event.dataTransfer.files.length) remember(event.dataTransfer.files[0], 'cover');
});
input.addEventListener('change', () => {
  if (input.files.length) remember(input.files[0], 'cover');
});
"""
    )
    return _studio_page("Portfolio cover", body, script)


STATEMENT_NAME = "statement-2026-03.csv"
STATEMENT_DISPOSITION = f'attachment; filename="{STATEMENT_NAME}"'
STATEMENT_CONTENT_TYPE = "text/csv; charset=utf-8"
STATEMENT_BALANCE = "4812.37"
STATEMENT = (
    "date,description,amount,balance\n"
    "2026-03-01,Opening balance,,3920.12\n"
    "2026-03-09,Client payment Harbor Atlas,1250.00,5170.12\n"
    "2026-03-21,Studio rent,-357.75,4812.37\n"
    f"2026-03-31,Closing balance,,{STATEMENT_BALANCE}\n"
)
INVOICE_NAME = "invoice-INV-1042.txt"
INVOICE_REFERENCE = "PAY-7Q4K-2291"
INVOICE = (
    "Invoice INV-1042\n"
    f"Payment reference: {INVOICE_REFERENCE}\n"
    "Total due: 1250.00 EUR\n"
)


def statements_page() -> str:
    body = (
        "<h1>Statements</h1><p>Monthly account statements for your studio.</p>"
        f'<ul><li><a href="{STATEMENT_PATH}">Download March 2026 statement (CSV)'
        "</a></li></ul>"
    )
    return _studio_page("Statements", body, "")


def invoice_page() -> str:
    body = (
        "<h1>Invoice INV-1042</h1><p>Issued to Harbor Atlas.</p>"
        '<button type="button" id="export">Export invoice</button>'
    )
    script = f"""
document.getElementById('export').addEventListener('click', () => {{
  const text = {json.dumps(INVOICE)};
  const url = URL.createObjectURL(new Blob([text], {{type: 'text/plain'}}));
  const link = document.createElement('a');
  link.href = url;
  link.download = {json.dumps(INVOICE_NAME)};
  document.body.append(link);
  link.click();
  link.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}});
"""
    return _studio_page("Invoice INV-1042", body, script)
