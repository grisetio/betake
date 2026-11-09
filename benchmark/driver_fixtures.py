from __future__ import annotations

import json
from dataclasses import dataclass
from html import escape

from benchmark.studio_fixtures import png_image

ARCHIVE_PATH = "/projects/tidewater"
ARCHIVE_PROJECT = "Tidewater Survey"
ARCHIVE_PROJECT_ID = "tidewater-survey"
ARCHIVE_UNDO_CODE = "UNDO-58K2"

SIGNUP_PATH = "/signup"
TERMS_PATH = "/signup/terms"
TERMS_CODE = "TRM-4471"
SIGNUP_WORKSPACE = "Harbor Atlas"

CHECKOUT_PATH = "/checkout"
VOUCHER_PATH = "/checkout/voucher"
VOUCHER_CODE = "GIFT-2210-KESTREL"
VOUCHER_HOST = "localhost"

ACCOUNT_PATH = "/orbit/account"
PLANS_PATH = "/orbit/plans"
SESSION_COOKIE = "orbit_session"
SESSION_SET_COOKIE = f"{SESSION_COOKIE}=member; Path=/orbit; SameSite=Lax; HttpOnly"
MEMBER_PLAN = "Pro"
MEMBER_PRICE = "9.00"
VISITOR_PRICE = "14.00"

EDITOR_POST_PATH = "/blog/editor"
EDITOR_DRAFT_PATH = "/blog/editor/draft.json"
EDITOR_DRAFT_DELAY_SECONDS = 1.0
EDITOR_SHIFT_DELAY_MS = 500
EDITOR_DRAFT_ACTION = "draft"
EDITOR_PUBLISH_ACTION = "publish"

BOOKING_PATH = "/hotel/booking"
BOOKING = {
    "room": "garden-double",
    "arrival": "2027-03-14",
    "departure": "2027-03-17",
    "check_in": "15:30",
    "wake_up": "2027-03-15T07:15",
}

NOTIFICATIONS_PATH = "/settings/notifications"
NOTIFICATIONS_START = {
    "weekly_digest": "off",
    "marketing": "on",
    "digest_email": "",
}
NOTIFICATIONS = {
    "weekly_digest": "on",
    "marketing": "off",
    "digest_email": "ops@example.test",
}

MAP_PATH = "/map"
MAP_SIZE = (600, 400)
MAP_PIN_START = (80, 330)
MAP_ZONE_SIZE = 60


@dataclass(frozen=True)
class Zone:
    label: str
    colour: str
    left: int
    top: int


MAP_ZONES = (
    Zone("A", "#2f6fdf", 120, 60),
    Zone("B", "#d33c2f", 440, 120),
    Zone("C", "#2f9f5a", 300, 280),
)
MAP_TARGET = MAP_ZONES[1]

TRAILER_PATH = "/trailer"
POSTER_PATH = "/trailer/poster.png"
POSTER_SIZE = (1344, 756)
POSTER = png_image(*POSTER_SIZE, (30, 60, 90))

LAMP_PATH = "/lamp"
LAMP_STOCK_PATH = "/lamp/stock.json"
LAMP_NAME = "Fennel Desk Lamp"
LAMP_GTIN = "4006381333931"
LAMP_SKU = "FDL-220"
LAMP_UNITS = 37

DRIVER_FORM_PATHS = (
    ARCHIVE_PATH,
    SIGNUP_PATH,
    VOUCHER_PATH,
    EDITOR_POST_PATH,
    BOOKING_PATH,
    NOTIFICATIONS_PATH,
    MAP_PATH,
)

STYLE = """
body{font-family:sans-serif;margin:2rem;max-width:40rem}
label{display:block;margin:.6rem 0}
button{font-size:1rem;padding:.4rem .9rem}
"""


def _document(title: str, body: str, script: str = "") -> str:
    return (
        '<!doctype html><html lang="en"><head><meta charset="utf-8">'
        f"<title>{escape(title)}</title><style>{STYLE}</style></head>"
        f"<body>{body}<script>{script}</script></body></html>"
    )


def archive_page() -> str:
    body = (
        f"<h1>{escape(ARCHIVE_PROJECT)}</h1>"
        "<p>Shared with 4 collaborators. Last edited 2 days ago.</p>"
        '<button type="button" id="archive">Archive project</button>'
        '<p id="status" role="status"></p>'
        f'<form action="{ARCHIVE_PATH}" method="post">'
        f'<input type="hidden" name="project" value="{ARCHIVE_PROJECT_ID}">'
        '<input type="hidden" name="confirmed_name"></form>'
    )
    question = f"Archive {ARCHIVE_PROJECT}? Collaborators lose edit access."
    notice = f"Archive scheduled. Undo code: {ARCHIVE_UNDO_CODE}"
    script = f"""
const form = document.querySelector('form');
const status = document.getElementById('status');
document.getElementById('archive').addEventListener('click', () => {{
  if (!confirm({json.dumps(question)})) {{
    status.textContent = 'Nothing was archived.';
    return;
  }}
  const typed = prompt('Type the project name to confirm', '');
  if (typed === null || typed.trim() !== {json.dumps(ARCHIVE_PROJECT)}) {{
    status.textContent = 'The name did not match; nothing was archived.';
    return;
  }}
  alert({json.dumps(notice)});
  form.elements.confirmed_name.value = typed.trim();
  form.submit();
}});
"""
    return _document(ARCHIVE_PROJECT, body, script)


def signup_page() -> str:
    body = (
        "<h1>Create a workspace</h1>"
        f'<form action="{SIGNUP_PATH}" method="post">'
        '<label>Workspace name <input name="workspace" required></label>'
        "<p>Enter the acceptance code shown at the end of the terms.</p>"
        '<button type="button" id="terms">Read the terms</button>'
        '<label>Acceptance code <input name="terms_code" required></label>'
        '<button type="submit">Create workspace</button></form>'
    )
    script = f"""
document.getElementById('terms').addEventListener('click', () => {{
  window.open({json.dumps(TERMS_PATH)}, 'terms', 'popup,width=520,height=640');
}});
"""
    return _document("Create a workspace", body, script)


def terms_page() -> str:
    body = (
        "<h1>Terms of service</h1>"
        "<p>Workspaces are private to their members. Content you upload remains "
        "yours. We keep backups for 30 days.</p>"
        f"<p>Acceptance code: <strong>{TERMS_CODE}</strong></p>"
        '<button type="button" id="close">Close</button>'
    )
    script = (
        "document.getElementById('close').addEventListener('click', () => close());"
    )
    return _document("Terms of service", body, script)


def checkout_page() -> str:
    body = (
        "<h1>Checkout</h1>"
        "<p>Order HA-3307: Trailhead 40L Backpack, $129.00.</p>"
        "<h2>Gift voucher</h2>"
        '<iframe id="voucher" title="Gift voucher" width="440" height="240">'
        "</iframe>"
    )
    script = (
        "document.getElementById('voucher').src = "
        f"'http://{VOUCHER_HOST}:' + location.port + {json.dumps(VOUCHER_PATH)};"
    )
    return _document("Checkout", body, script)


def voucher_page() -> str:
    body = (
        f'<form action="{VOUCHER_PATH}" method="post">'
        '<label>Voucher code <input name="code" autocomplete="off"></label>'
        '<input type="hidden" name="embedded" value="no">'
        '<button type="submit">Redeem voucher</button></form>'
    )
    script = (
        "document.querySelector('form').elements.embedded.value = "
        "window.top === window ? 'no' : 'yes';"
    )
    return _document("Gift voucher", body, script)


def account_page() -> str:
    body = (
        "<h1>Your Orbit Cloud account</h1>"
        "<p>Signed in as Ada Lovelace.</p>"
        f"<p>Plan: <strong>{MEMBER_PLAN}</strong>, billed monthly.</p>"
        f'<p><a href="{PLANS_PATH}">See plans and pricing</a></p>'
    )
    return _document("Account", body)


def plans_page(signed_in: bool) -> str:
    rows = (
        ("Starter", "0.00", "0.00"),
        (MEMBER_PLAN, VISITOR_PRICE, MEMBER_PRICE),
        ("Team", "39.00", "29.00"),
    )
    heading = "Your plans" if signed_in else "Plans and pricing"
    items = "".join(
        f"<tr><td>{escape(name)}</td><td>€{member if signed_in else visitor}"
        " per month</td></tr>"
        for name, visitor, member in rows
    )
    note = (
        "<p>Prices include your member discount.</p>"
        if signed_in
        else '<p><a href="#">Sign in</a> to see member prices.</p>'
    )
    body = (
        f"<h1>{heading}</h1><table><tr><th>Plan</th><th>Price</th></tr>"
        f"{items}</table>{note}"
    )
    return _document("Orbit Cloud plans", body)


def post_editor_page() -> str:
    body = (
        "<h1>Edit post</h1>"
        '<p id="draft">Loading draft…</p>'
        f'<form action="{EDITOR_POST_PATH}" method="post">'
        '<input type="hidden" name="action">'
        '<div id="actions" style="display:flex;flex-direction:column;gap:8px;'
        'width:12rem">'
        f'<button type="button" data-action="{EDITOR_DRAFT_ACTION}">Save draft'
        "</button></div></form>"
    )
    script = f"""
const form = document.querySelector('form');
const actions = document.getElementById('actions');
const choose = (button) => button.addEventListener('click', () => {{
  form.elements.action.value = button.dataset.action;
  form.submit();
}});
choose(actions.querySelector('button'));
fetch({json.dumps(EDITOR_DRAFT_PATH)}).then((response) => response.json())
  .then((draft) => {{
    document.getElementById('draft').textContent = draft.title;
    setTimeout(() => {{
      const publish = document.createElement('button');
      publish.type = 'button';
      publish.dataset.action = {json.dumps(EDITOR_PUBLISH_ACTION)};
      publish.textContent = 'Publish now';
      choose(publish);
      actions.prepend(publish);
    }}, {EDITOR_SHIFT_DELAY_MS});
  }});
"""
    return _document("Edit post", body, script)


def post_editor_draft() -> str:
    return json.dumps({"title": "Notes from the harbour walk"})


def booking_page() -> str:
    body = (
        "<h1>Book a room</h1>"
        f'<form action="{BOOKING_PATH}" method="post">'
        '<label>Room <select name="room" required>'
        '<option value="">Choose a room</option>'
        '<optgroup label="Harbor wing">'
        '<option value="harbor-studio">Studio</option>'
        '<option value="harbor-double">Double</option></optgroup>'
        '<optgroup label="Garden wing">'
        '<option value="garden-double">Double</option>'
        '<option value="garden-suite">Suite</option></optgroup>'
        "</select></label>"
        '<label>Arrival <input type="date" name="arrival" required></label>'
        '<label>Departure <input type="date" name="departure" required></label>'
        '<label>Check-in time <input type="time" name="check_in" required>'
        "</label>"
        '<label>Wake-up call <input type="datetime-local" name="wake_up">'
        "</label>"
        '<button type="submit">Book room</button></form>'
    )
    return _document("Book a room", body)


NOTIFICATIONS_SCRIPT = """
class SettingSwitch extends HTMLElement {
  connectedCallback() {
    if (this.shadowRoot) return;
    const root = this.attachShadow({mode: 'open'});
    root.innerHTML = '<label><input type="checkbox" role="switch"> <span></span></label>';
    root.querySelector('span').textContent = this.getAttribute('label');
    root.querySelector('input').checked = this.hasAttribute('checked');
  }
  get value() { return this.shadowRoot.querySelector('input').checked ? 'on' : 'off'; }
}
class SettingText extends HTMLElement {
  connectedCallback() {
    if (this.shadowRoot) return;
    const root = this.attachShadow({mode: 'open'});
    root.innerHTML = '<label><span></span> <input type="email"></label>';
    root.querySelector('span').textContent = this.getAttribute('label');
  }
  get value() { return this.shadowRoot.querySelector('input').value.trim(); }
}
class NotificationSettings extends HTMLElement {
  connectedCallback() {
    if (this.shadowRoot) return;
    const root = this.attachShadow({mode: 'open'});
    root.innerHTML = '<section><h2>Email notifications</h2>'
      + '<setting-switch name="weekly_digest" label="Weekly digest"></setting-switch>'
      + '<setting-switch name="marketing" label="Marketing emails" checked></setting-switch>'
      + '<setting-text name="digest_email" label="Digest address"></setting-text>'
      + '<button type="button">Save settings</button></section>';
    root.querySelector('button').addEventListener('click', () => {
      const form = document.querySelector('form');
      for (const setting of root.querySelectorAll('[name]')) {
        form.elements[setting.getAttribute('name')].value = setting.value;
      }
      form.submit();
    });
  }
}
customElements.define('setting-switch', SettingSwitch);
customElements.define('setting-text', SettingText);
customElements.define('notification-settings', NotificationSettings);
"""


def notifications_page() -> str:
    hidden = "".join(
        f'<input type="hidden" name="{name}">' for name in NOTIFICATIONS_START
    )
    body = (
        "<h1>Settings</h1><notification-settings></notification-settings>"
        f'<form action="{NOTIFICATIONS_PATH}" method="post">{hidden}</form>'
    )
    return _document("Notification settings", body, NOTIFICATIONS_SCRIPT)


MAP_SCRIPT = """
const canvas = document.getElementById('map');
const context = canvas.getContext('2d');
const zones = __ZONES__;
const size = __SIZE__;
let pin = {x: __PIN_X__, y: __PIN_Y__};
let dragging = false;
const point = (event) => {
  const box = canvas.getBoundingClientRect();
  return {
    x: (event.clientX - box.left) * canvas.width / box.width,
    y: (event.clientY - box.top) * canvas.height / box.height,
  };
};
const draw = () => {
  context.fillStyle = '#f3efe6';
  context.fillRect(0, 0, canvas.width, canvas.height);
  context.strokeStyle = '#d8d2c4';
  for (let x = 0; x < canvas.width; x += 40) {
    context.beginPath(); context.moveTo(x, 0); context.lineTo(x, canvas.height); context.stroke();
  }
  for (let y = 0; y < canvas.height; y += 40) {
    context.beginPath(); context.moveTo(0, y); context.lineTo(canvas.width, y); context.stroke();
  }
  context.font = 'bold 28px sans-serif';
  context.textAlign = 'center';
  context.textBaseline = 'middle';
  for (const zone of zones) {
    context.fillStyle = zone.colour;
    context.fillRect(zone.left, zone.top, size, size);
    context.fillStyle = '#ffffff';
    context.fillText(zone.label, zone.left + size / 2, zone.top + size / 2);
  }
  context.fillStyle = '#222222';
  context.beginPath();
  context.arc(pin.x, pin.y, 12, 0, Math.PI * 2);
  context.fill();
};
canvas.addEventListener('pointerdown', (event) => {
  const at = point(event);
  if (Math.hypot(at.x - pin.x, at.y - pin.y) > 20) return;
  dragging = true;
  canvas.setPointerCapture(event.pointerId);
});
canvas.addEventListener('pointermove', (event) => {
  if (!dragging) return;
  pin = point(event);
  draw();
});
canvas.addEventListener('pointerup', () => { dragging = false; });
document.getElementById('save').addEventListener('click', () => {
  const form = document.querySelector('form');
  form.elements.x.value = Math.round(pin.x);
  form.elements.y.value = Math.round(pin.y);
  form.submit();
});
draw();
"""


def map_page() -> str:
    width, height = MAP_SIZE
    zones = [
        {"label": zone.label, "colour": zone.colour, "left": zone.left, "top": zone.top}
        for zone in MAP_ZONES
    ]
    script = (
        MAP_SCRIPT.replace("__ZONES__", json.dumps(zones))
        .replace("__SIZE__", str(MAP_ZONE_SIZE))
        .replace("__PIN_X__", str(MAP_PIN_START[0]))
        .replace("__PIN_Y__", str(MAP_PIN_START[1]))
    )
    body = (
        "<h1>Delivery drop-off</h1>"
        "<p>Drag the pin to where the courier should leave the parcel.</p>"
        f'<canvas id="map" width="{width}" height="{height}" '
        'style="touch-action:none;border:1px solid #999"></canvas>'
        f'<form action="{MAP_PATH}" method="post">'
        '<input type="hidden" name="x"><input type="hidden" name="y">'
        '<button type="button" id="save">Save location</button></form>'
    )
    return _document("Delivery drop-off", body, script)


def trailer_page() -> str:
    body = (
        "<h1>Harbor Atlas</h1><p>Watch the trailer for our new series.</p>"
        f'<video controls width="320" height="180" poster="{POSTER_PATH}" '
        'preload="none" aria-label="Harbor Atlas trailer"></video>'
    )
    return _document("Harbor Atlas trailer", body)


def lamp_page() -> str:
    structured = {
        "@context": "https://schema.org",
        "@type": "Product",
        "name": LAMP_NAME,
        "sku": LAMP_SKU,
        "gtin13": LAMP_GTIN,
        "offers": {"@type": "Offer", "price": "64.00", "priceCurrency": "EUR"},
    }
    body = (
        f'<script type="application/ld+json">{json.dumps(structured)}</script>'
        f"<h1>{escape(LAMP_NAME)}</h1><p>Brushed brass, warm white LED.</p>"
        "<p>€64.00</p>"
        '<p id="stock">Checking stock…</p>'
    )
    script = f"""
fetch({json.dumps(LAMP_STOCK_PATH)}).then((response) => response.json())
  .then((stock) => {{
    document.getElementById('stock').textContent =
      stock.warehouse_units < 50 ? 'Limited stock, order soon' : 'In stock';
  }});
"""
    return _document(LAMP_NAME, body, script)


def lamp_stock() -> str:
    return json.dumps({"sku": LAMP_SKU, "warehouse_units": LAMP_UNITS})
