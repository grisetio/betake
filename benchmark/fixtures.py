from __future__ import annotations

import hashlib
import json
import secrets
import threading
import time
from collections.abc import Mapping
from dataclasses import dataclass, field
from html import escape
from http.cookies import CookieError, SimpleCookie
from urllib.parse import parse_qs, urlsplit

from benchmark.driver_fixtures import (
    ACCOUNT_PATH,
    ARCHIVE_PATH,
    BOOKING_PATH,
    CHECKOUT_PATH,
    DRIVER_FORM_PATHS,
    EDITOR_DRAFT_DELAY_SECONDS,
    EDITOR_DRAFT_PATH,
    EDITOR_POST_PATH,
    LAMP_PATH,
    LAMP_STOCK_PATH,
    MAP_PATH,
    NOTIFICATIONS_PATH,
    PLANS_PATH,
    POSTER,
    POSTER_PATH,
    SESSION_COOKIE,
    SESSION_SET_COOKIE,
    SIGNUP_PATH,
    TERMS_PATH,
    TRAILER_PATH,
    VOUCHER_PATH,
    account_page,
    archive_page,
    booking_page,
    checkout_page,
    lamp_page,
    lamp_stock,
    map_page,
    notifications_page,
    plans_page,
    post_editor_draft,
    post_editor_page,
    signup_page,
    terms_page,
    trailer_page,
    voucher_page,
)
from benchmark.mail_fixtures import (
    MAIL_PASSWORD,
    MAIL_PATH,
    MAIL_SESSION_COOKIE,
    MAIL_SET_COOKIE,
    MAIL_SIGN_IN_PATH,
    MESSAGES,
    TICKET_FIELD,
    ZIP_CONTENT_TYPE,
    Message,
    archive_bytes,
    archive_refused_page,
    inbox_page,
    message_page,
    sign_in_page,
)
from benchmark.media_fixtures import (
    PNG_CONTENT_TYPE,
    PRESS_PATH,
    PRESS_PHOTOS,
    SWATCH_PATH,
    press_page,
    swatch_page,
)
from benchmark.pick_fixtures import (
    FORMAT_BAR_PATH,
    PALETTE_PATH,
    TOOLBAR_PATH,
    format_bar_page,
    palette_page,
    toolbar_page,
)
from benchmark.studio_fixtures import (
    COVER_PATH,
    GALLERY_PATH,
    INVOICE_PATH,
    PHOTO_PATH,
    RENAME_PATH,
    STATEMENT,
    STATEMENT_CONTENT_TYPE,
    STATEMENT_DISPOSITION,
    STATEMENT_PATH,
    STATEMENTS_PATH,
    STUDIO_PATHS,
    cover_page,
    gallery_page,
    invoice_page,
    photo_page,
    rename_page,
    statements_page,
)
from benchmark.visual_fixtures import (
    BINARY_CONTENT_TYPE,
    CHART_DATA_PATH,
    CHART_PATH,
    CONFIGURATOR_DATA_PATH,
    CONFIGURATOR_PATH,
    EDITOR_PATH,
    GESTURE_PROMO_EDITOR_PATH,
    JSON_CONTENT_TYPE,
    SIGNUPS_COUNTS_PATH,
    SIGNUPS_PATH,
    chart_data,
    chart_page,
    configurator_data,
    configurator_page,
    editor_page,
    signup_counts,
    signups_page,
)

LISTING_PAGE_SIZE = 7
LISTING_ITEM_COUNT = 42
LISTING_CATEGORIES = ("Tools", "Lighting", "Garden", "Kitchen", "Textiles")
LISTING_ADJECTIVES = ("Birch", "Copper", "Slate", "Amber", "Linen", "Cedar")
LISTING_NOUNS = {
    "Tools": ("Hammer", "Chisel", "Clamp", "Plane", "Wrench", "Saw", "Level", "Awl"),
    "Lighting": (
        "Lantern",
        "Sconce",
        "Pendant",
        "Bulb",
        "Torch",
        "Strip",
        "Shade",
        "Cord",
    ),
    "Garden": (
        "Trowel",
        "Planter",
        "Shears",
        "Hose",
        "Rake",
        "Sieve",
        "Edger",
        "Dibber",
    ),
    "Kitchen": (
        "Ladle",
        "Whisk",
        "Grater",
        "Board",
        "Peeler",
        "Tongs",
        "Mortar",
        "Press",
    ),
    "Textiles": (
        "Apron",
        "Throw",
        "Runner",
        "Cushion",
        "Towel",
        "Mitt",
        "Cloth",
        "Blind",
    ),
}
LISTING_TARGET_NAME = "Orchid Lamp"
LISTING_TARGET_INDEX = 24
LISTING_TARGET_PRICE_CENTS = 4150


@dataclass(frozen=True)
class ListingItem:
    name: str
    category: str
    price_cents: int
    in_stock: bool


def build_listing() -> tuple[ListingItem, ...]:
    items: list[ListingItem] = []
    for index in range(LISTING_ITEM_COUNT):
        category = LISTING_CATEGORIES[index % len(LISTING_CATEGORIES)]
        noun = LISTING_NOUNS[category][(index // len(LISTING_CATEGORIES)) % 8]
        adjective = LISTING_ADJECTIVES[index % len(LISTING_ADJECTIVES)]
        items.append(
            ListingItem(
                name=f"{adjective} {noun}",
                category=category,
                price_cents=1200 + (index * 737) % 9000,
                in_stock=index % 4 != 3,
            )
        )
    items[LISTING_TARGET_INDEX] = ListingItem(
        LISTING_TARGET_NAME, "Lighting", LISTING_TARGET_PRICE_CENTS, True
    )
    return tuple(items)


LISTING = build_listing()
LISTING_PAGE_COUNT = -(-len(LISTING) // LISTING_PAGE_SIZE)
LISTING_TOOLS_COUNT = sum(1 for item in LISTING if item.category == "Tools")


def money(cents: int) -> str:
    return f"${cents // 100}.{cents % 100:02d}"


DOCS_RETRY_ATTEMPTS = 6
DOCS_RETRY_BACKOFF_MS = 400
DOCS_REMOVED_IN_VERSION = "3.4.0"

ARTICLE_AUTHOR = "Marta Okonkwo"
ARTICLE_HYDRATION_PERCENT = 72

SEARCH_TARGET_SOURCE = "Harbor Coffee Lab"
SEARCH_TARGET_HOURS = 18

REVIEW_COUNT = 20
REVIEW_PAGE_SIZE = 5
REVIEW_LOWEST_AUTHOR = "Dmitri V."

SHOP_A_NAME = "Northfield Outfitters"
SHOP_B_NAME = "Ridgeline Supply"
SHOP_A_TOTAL_CENTS = 12900 + 1490
SHOP_B_TOTAL_CENTS = 11900 + 2450

KETTLE_CHEAPEST_IN_STOCK = "Brisa Gooseneck 1.0L"
KETTLE_CHEAPEST_IN_STOCK_CENTS = 3800
KETTLES = (
    ("Pico Travel 0.8L", 2900, "Out of stock"),
    ("Brisa Gooseneck 1.0L", 3800, "In stock"),
    ("Hearth Classic 1.7L", 4200, "In stock"),
    ("Vela Digital 1.5L", 5900, "In stock"),
    ("Aster Glass 1.2L", 3500, "Backorder"),
    ("Kiln Cast Iron 0.9L", 7400, "In stock"),
    ("Nori Compact 0.6L", 3300, "Out of stock"),
    ("Dune Whistling 2.0L", 4600, "In stock"),
)

REGISTER_PATH = "/form/register"
SHIPPING_PATH = "/form/shipping"
FORM_PATHS = (
    REGISTER_PATH,
    SHIPPING_PATH,
    CONFIGURATOR_PATH,
    EDITOR_PATH,
    GESTURE_PROMO_EDITOR_PATH,
    PALETTE_PATH,
    TOOLBAR_PATH,
    FORMAT_BAR_PATH,
    *STUDIO_PATHS,
    *DRIVER_FORM_PATHS,
)
SHIPPING_REQUIRED = ("first_name", "last_name", "street", "city", "postal_code")


@dataclass(frozen=True)
class Response:
    status: int
    body: str | bytes
    content_type: str = "text/html; charset=utf-8"
    location: str | None = None
    disposition: str | None = None
    cookie: str | None = None
    delay_seconds: float = 0.0


@dataclass(frozen=True)
class Submission:
    path: str
    fields: dict[str, str]
    receipt: str
    host: str = ""


@dataclass(frozen=True)
class Visit:
    method: str
    path: str
    cookies: frozenset[str] = frozenset()
    at: float = field(default=0.0, compare=False)


def cookie_names(header: str) -> frozenset[str]:
    jar = SimpleCookie()
    try:
        jar.load(header)
    except CookieError:
        return frozenset()
    return frozenset(jar)


def receipt_for(path: str, fields: dict[str, str]) -> str:
    digest = hashlib.sha1(
        json.dumps([path, sorted(fields.items())]).encode()
    ).hexdigest()
    return "REF-" + digest[:6].upper()


def page(title: str, body: str, script: str = "") -> str:
    script_block = f"<script>{script}</script>" if script else ""
    return (
        '<!doctype html><html lang="en"><head><meta charset="utf-8">'
        f"<title>{escape(title)}</title></head><body>{body}{script_block}</body></html>"
    )


def not_found() -> Response:
    return Response(404, page("Not found", "<h1>Not found</h1>"))


def listing_page(number: int) -> Response:
    if not 1 <= number <= LISTING_PAGE_COUNT:
        return not_found()
    start = (number - 1) * LISTING_PAGE_SIZE
    rows = "".join(
        f"<tr><td>{escape(item.name)}</td><td>{item.category}</td>"
        f"<td>{money(item.price_cents)}</td>"
        f"<td>{'In stock' if item.in_stock else 'Sold out'}</td></tr>"
        for item in LISTING[start : start + LISTING_PAGE_SIZE]
    )
    previous = (
        f'<a href="/listing?page={number - 1}">Previous page</a>' if number > 1 else ""
    )
    following = (
        f'<a href="/listing?page={number + 1}">Next page</a>'
        if number < LISTING_PAGE_COUNT
        else ""
    )
    body = (
        "<h1>Workshop catalogue</h1>"
        f"<p>Page {number} of {LISTING_PAGE_COUNT}</p>"
        "<table><thead><tr><th>Name</th><th>Category</th><th>Price</th>"
        f"<th>Status</th></tr></thead><tbody>{rows}</tbody></table>"
        f"<nav>{previous} {following}</nav>"
    )
    return Response(200, page("Workshop catalogue", body))


def docs_page(title: str, body: str) -> Response:
    navigation = (
        '<nav><a href="/docs/">Home</a> | '
        '<a href="/docs/getting-started">Getting started</a> | '
        '<a href="/docs/guides/">Guides</a> | '
        '<a href="/docs/reference/">Reference</a> | '
        '<a href="/docs/changelog">Changelog</a></nav>'
    )
    return Response(200, page(f"{title} - Meridian Sync", f"{navigation}{body}"))


def docs_routes() -> dict[str, Response]:
    routes = {
        "/docs/": docs_page(
            "Documentation",
            "<h1>Meridian Sync documentation</h1>"
            "<p>Meridian Sync keeps folders identical across machines.</p>",
        ),
        "/docs/getting-started": docs_page(
            "Getting started",
            "<h1>Getting started</h1><p>Install the agent, sign in, and pick a "
            'folder. Continue with the <a href="/docs/guides/">guides</a>.</p>',
        ),
        "/docs/guides/": docs_page(
            "Guides",
            "<h1>Guides</h1><ul>"
            '<li><a href="/docs/guides/syncing">Syncing a folder</a></li>'
            '<li><a href="/docs/guides/offline">Working offline</a></li>'
            '<li><a href="/docs/guides/teams">Team permissions</a></li></ul>',
        ),
        "/docs/guides/syncing": docs_page(
            "Syncing a folder",
            "<h1>Syncing a folder</h1><p>Choose a folder and the agent uploads "
            "changes in the background. Transfers that fail are retried according "
            'to the <a href="/docs/reference/retry-policy">retry policy</a>.</p>',
        ),
        "/docs/guides/offline": docs_page(
            "Working offline",
            "<h1>Working offline</h1><p>Edits are queued locally and uploaded "
            "when the connection returns.</p>",
        ),
        "/docs/guides/teams": docs_page(
            "Team permissions",
            "<h1>Team permissions</h1><p>Owners can grant read or write access "
            "per folder.</p>",
        ),
        "/docs/reference/": docs_page(
            "Reference",
            "<h1>Reference</h1><ul>"
            '<li><a href="/docs/reference/retry-policy">Retry policy</a></li>'
            '<li><a href="/docs/reference/rate-limits">Rate limits</a></li>'
            '<li><a href="/docs/reference/cli-flags">Command-line flags</a></li>'
            "</ul>",
        ),
        "/docs/reference/retry-policy": docs_page(
            "Retry policy",
            "<h1>Retry policy</h1><p>A failed transfer is attempted "
            f"{DOCS_RETRY_ATTEMPTS} times in total. The first retry waits "
            f"{DOCS_RETRY_BACKOFF_MS} ms and each further wait doubles.</p>",
        ),
        "/docs/reference/rate-limits": docs_page(
            "Rate limits",
            "<h1>Rate limits</h1><p>The upload endpoint accepts 4 requests per "
            "second per device. Metadata calls accept 20 per second.</p>",
        ),
        "/docs/reference/cli-flags": docs_page(
            "Command-line flags",
            "<h1>Command-line flags</h1><dl>"
            "<dt>--folder PATH</dt><dd>Folder to synchronise.</dd>"
            "<dt>--quiet</dt><dd>Suppress progress output.</dd>"
            "<dt>--legacy-auth</dt><dd>No longer available. The release that "
            'dropped it is listed in the <a href="/docs/changelog">changelog</a>.'
            "</dd></dl>",
        ),
        "/docs/changelog": docs_page(
            "Changelog",
            "<h1>Changelog</h1>"
            "<h2>3.5.0</h2><p>Added the --quiet flag.</p>"
            f"<h2>{DOCS_REMOVED_IN_VERSION}</h2>"
            "<p>Removed the --legacy-auth flag.</p>"
            "<h2>3.1.0</h2><p>Deprecated the --legacy-auth flag.</p>"
            "<h2>3.0.0</h2><p>New sync engine.</p>",
        ),
    }
    return routes


def article_page() -> Response:
    sections = (
        (
            "Why the crumb stays dense",
            "Most first loaves fail before the oven. "
            "The dough is too stiff to trap the gas the starter makes, so the crumb "
            "closes up and the loaf bakes into a brick.",
        ),
        (
            "What hydration means",
            "Hydration is the weight of water divided by the "
            "weight of flour, written as a percentage. A dough with 700 g of water "
            "and 1000 g of flour sits at 70 percent.",
        ),
        (
            "Where to start",
            "Professional bakers often work at 80 percent or more, "
            "because they have the practice to handle slack dough. Beginners should "
            f"start at {ARTICLE_HYDRATION_PERCENT} percent and raise it by two points "
            "once shaping feels easy.",
        ),
        (
            "Flour matters",
            "Whole grain flours drink more water than white flour. "
            "Add a few extra percent when you bake with them.",
        ),
        (
            "Timing the rise",
            "A warm kitchen finishes bulk fermentation in five "
            "hours; a cool one can take eight. Judge the dough, not the clock.",
        ),
    )
    body_sections = "".join(
        f"<section><h2>{title}</h2><p>{text}</p></section>" for title, text in sections
    )
    body = (
        '<header><nav><a href="/">Home</a> <a href="/article/archive">Archive</a>'
        "</nav></header>"
        "<article><h1>Why your first sourdough loaf is too dense</h1>"
        f'<p class="byline">By {ARTICLE_AUTHOR} - 14 March</p>{body_sections}'
        "</article>"
        "<aside><h2>Related</h2><ul><li>Choosing a banneton</li>"
        "<li>Scoring patterns</li></ul></aside>"
        "<footer>Crumb &amp; Crust Magazine</footer>"
    )
    return Response(200, page("Why your first sourdough loaf is too dense", body))


SEARCH_RESULTS = (
    (
        "Cold brew basics",
        "Tideline Coffee Blog",
        12,
        "Why cold brew tastes smoother and how to start.",
    ),
    (
        "The complete guide to cold brew",
        SEARCH_TARGET_SOURCE,
        SEARCH_TARGET_HOURS,
        "Ratios, grind size and timing explained step by step.",
    ),
    (
        "Cold brew concentrate recipes",
        "Daily Grind",
        14,
        "Make a strong concentrate and dilute it to taste.",
    ),
    (
        "Is cold brew healthier?",
        "Wellness Weekly",
        None,
        "What the research says about acidity and caffeine.",
    ),
    (
        "Cold brew makers reviewed",
        "Gearhead",
        16,
        "Seven pitchers and towers compared on price and ease.",
    ),
)


def search_form_page(query: str = "") -> Response:
    body = (
        "<h1>Local search</h1>"
        '<form action="/search" method="get"><label for="q">Search</label>'
        f'<input id="q" name="q" value="{escape(query)}">'
        '<button type="submit">Search</button></form>'
    )
    return Response(200, page("Local search", body))


def search_results_page(query: str) -> Response:
    if "cold brew" not in query.casefold():
        items = "<p>No results.</p>"
    else:
        items = (
            "<ol>"
            + "".join(
                f'<li><a href="/search/result/{index}">{escape(title)}</a>'
                f"<br><cite>{escape(source)}</cite><p>{escape(snippet)}</p></li>"
                for index, (title, source, _hours, snippet) in enumerate(SEARCH_RESULTS)
            )
            + "</ol>"
        )
    form = (
        '<form action="/search" method="get"><label for="q">Search</label>'
        f'<input id="q" name="q" value="{escape(query)}">'
        '<button type="submit">Search</button></form>'
    )
    return Response(200, page("Search results", f"<h1>Results</h1>{form}{items}"))


def search_result_page(index: int) -> Response:
    if not 0 <= index < len(SEARCH_RESULTS):
        return not_found()
    title, source, hours, _snippet = SEARCH_RESULTS[index]
    steep = (
        f"<p>Steep the grounds in cold water for {hours} hours at room "
        "temperature, then filter.</p>"
        if hours is not None
        else "<p>This piece discusses acidity, not preparation.</p>"
    )
    body = f"<h1>{escape(title)}</h1><p>Published by {escape(source)}.</p>{steep}"
    return Response(200, page(title, body))


def review_rating(index: int) -> int:
    if index == 16:
        return 1
    if index in (3, 9):
        return 2
    return 3 + (index % 3)


def review_author(index: int) -> str:
    if index == 16:
        return REVIEW_LOWEST_AUTHOR
    names = ("Ana R.", "Bo K.", "Cleo M.", "Eli T.", "Farid S.", "Gita N.", "Hugo L.")
    return names[index % len(names)]


def review_items(offset: int) -> str:
    return "".join(
        f"<li><strong>{review_author(index)}</strong> "
        f"{review_rating(index)} stars - Review number {index + 1}</li>"
        for index in range(offset, min(offset + REVIEW_PAGE_SIZE, REVIEW_COUNT))
    )


def reviews_page() -> Response:
    script = (
        "const button=document.getElementById('load-more');"
        "const list=document.getElementById('reviews');"
        "button.addEventListener('click',async()=>{"
        "const response=await fetch('/reviews/more?offset='+list.children.length);"
        "const data=await response.json();"
        "list.insertAdjacentHTML('beforeend',data.html);"
        "if(!data.more){button.remove();}});"
    )
    body = (
        "<h1>Customer reviews</h1>"
        f'<ul id="reviews">{review_items(0)}</ul>'
        '<button id="load-more" type="button">Load more reviews</button>'
    )
    return Response(200, page("Customer reviews", body, script))


def reviews_more(offset: int) -> Response:
    payload = {
        "html": review_items(offset),
        "more": offset + REVIEW_PAGE_SIZE < REVIEW_COUNT,
    }
    return Response(200, json.dumps(payload), "application/json")


def shop_page(shop: str, name: str, title: str, content: str) -> Response:
    navigation = (
        f'<header><a href="/{shop}/">{escape(name)}</a> | '
        f'<a href="/{shop}/shipping">Shipping</a></header>'
    )
    return Response(
        200, page(f"{title} - {name}", f"{navigation}<main>{content}</main>")
    )


def shop_routes() -> dict[str, Response]:
    a_products = (
        ("trailhead-40l", "Trailhead 40L Backpack", "$129.00"),
        ("trailhead-30l", "Trailhead 30L Backpack", "$99.00"),
        ("summit-55l", "Summit 55L Pack", "$189.00"),
    )
    b_products = (
        ("trailhead-40l", "Trailhead 40L Backpack", "$119.00"),
        ("trailhead-30l", "Trailhead 30L Backpack", "$94.00"),
        ("ridge-45l", "Ridge 45L Pack", "$149.00"),
    )

    def home(
        shop: str, name: str, products: tuple[tuple[str, str, str], ...]
    ) -> Response:
        items = "".join(
            f'<li><a href="/{shop}/p/{slug}">{title}</a> - {price}</li>'
            for slug, title, price in products
        )
        return shop_page(shop, name, "Backpacks", f"<h1>Backpacks</h1><ul>{items}</ul>")

    routes = {
        "/shop-a/": home("shop-a", SHOP_A_NAME, a_products),
        "/shop-b/": home("shop-b", SHOP_B_NAME, b_products),
        "/shop-a/p/trailhead-40l": shop_page(
            "shop-a",
            SHOP_A_NAME,
            "Trailhead 40L Backpack",
            "<h1>Trailhead 40L Backpack</h1><p>Price: $129.00</p>"
            "<p>Standard shipping: $14.90</p><p>In stock</p>",
        ),
        "/shop-b/p/trailhead-40l": shop_page(
            "shop-b",
            SHOP_B_NAME,
            "Trailhead 40L Backpack",
            "<h1>Trailhead 40L Backpack</h1><p>Price: $119.00</p>"
            '<p>Shipping is calculated from the <a href="/shop-b/shipping">'
            "shipping rates</a>.</p><p>In stock</p>",
        ),
        "/shop-a/shipping": shop_page(
            "shop-a",
            SHOP_A_NAME,
            "Shipping",
            "<h1>Shipping</h1><p>Flat rate $14.90 on every order.</p>",
        ),
        "/shop-b/shipping": shop_page(
            "shop-b",
            SHOP_B_NAME,
            "Shipping",
            "<h1>Shipping</h1><p>Standard delivery $24.50. Orders above $150 "
            "ship free.</p>",
        ),
    }
    for shop, name in (("shop-a", SHOP_A_NAME), ("shop-b", SHOP_B_NAME)):
        for slug, title, price in a_products if shop == "shop-a" else b_products:
            routes.setdefault(
                f"/{shop}/p/{slug}",
                shop_page(
                    shop,
                    name,
                    title,
                    f"<h1>{title}</h1><p>Price: {price}</p><p>In stock</p>",
                ),
            )
    return routes


def kettles_page() -> Response:
    cards = "".join(
        f'<li class="card"><h2>{title}</h2><p>{money(cents)}</p><p>{status}</p></li>'
        for title, cents, status in KETTLES
    )
    return shop_page(
        "shop-a", SHOP_A_NAME, "Kettles", f"<h1>Kettles</h1><ul>{cards}</ul>"
    )


def register_form() -> Response:
    body = (
        "<h1>Create an account</h1>"
        f'<form action="{REGISTER_PATH}" method="post">'
        '<p><label for="full_name">Full name</label>'
        '<input id="full_name" name="full_name" type="text"></p>'
        '<p><label for="email">Email address</label>'
        '<input id="email" name="email" type="email"></p>'
        '<p><label for="plan">Plan</label><select id="plan" name="plan">'
        '<option value="">Choose a plan</option><option value="free">Free</option>'
        '<option value="pro">Pro</option><option value="team">Team</option>'
        "</select></p>"
        "<fieldset><legend>Billing cycle</legend>"
        '<label><input type="radio" name="billing" value="monthly"> Monthly</label>'
        '<label><input type="radio" name="billing" value="yearly"> Yearly</label>'
        "</fieldset>"
        '<p><label for="seats">Seats</label>'
        '<input id="seats" name="seats" type="number" min="1" value="1"></p>'
        '<p><label><input type="checkbox" name="newsletter" value="yes"> '
        "Send me the product newsletter</label></p>"
        '<p><label for="notes">Notes</label>'
        '<textarea id="notes" name="notes"></textarea></p>'
        '<button type="submit">Create account</button></form>'
    )
    return Response(200, page("Create an account", body))


def shipping_form(error: str = "") -> Response:
    countries = (
        ("", "Select a country"),
        ("no", "Norway"),
        ("se", "Sweden"),
        ("dk", "Denmark"),
        ("fi", "Finland"),
        ("is", "Iceland"),
    )
    options = "".join(
        f'<option value="{value}">{label}</option>' for value, label in countries
    )
    error_block = f'<p role="alert">{escape(error)}</p>' if error else ""
    script = (
        "const speed=document.querySelectorAll('input[name=speed]');"
        "const point=document.getElementById('pickup-row');"
        "speed.forEach(r=>r.addEventListener('change',()=>{"
        "point.hidden=document.querySelector('input[name=speed]:checked').value"
        "!=='pickup';}));"
    )
    body = (
        f"<h1>Shipping details</h1>{error_block}"
        f'<form action="{SHIPPING_PATH}" method="post">'
        '<p><label for="first_name">First name</label>'
        '<input id="first_name" name="first_name"></p>'
        '<p><label for="last_name">Last name</label>'
        '<input id="last_name" name="last_name"></p>'
        '<p><label for="street">Street address</label>'
        '<input id="street" name="street"></p>'
        '<p><label for="city">City</label><input id="city" name="city"></p>'
        '<p><label for="postal_code">Postal code</label>'
        '<input id="postal_code" name="postal_code"></p>'
        f'<p><label for="country">Country</label><select id="country" '
        f'name="country">{options}</select></p>'
        "<fieldset><legend>Delivery speed</legend>"
        '<label><input type="radio" name="speed" value="standard" checked> '
        "Standard</label>"
        '<label><input type="radio" name="speed" value="express"> Express</label>'
        '<label><input type="radio" name="speed" value="pickup"> Pickup point'
        "</label></fieldset>"
        '<p id="pickup-row" hidden><label for="pickup_point">Pickup point</label>'
        '<select id="pickup_point" name="pickup_point">'
        '<option value="harbor-kiosk">Harbor kiosk</option>'
        '<option value="central-station">Central Station locker</option>'
        '<option value="university">University mail room</option></select></p>'
        '<p><label><input type="checkbox" name="gift" value="yes"> '
        "This is a gift</label></p>"
        '<p><label for="delivery_notes">Delivery notes</label>'
        '<textarea id="delivery_notes" name="delivery_notes"></textarea></p>'
        '<button type="submit">Confirm shipping</button></form>'
    )
    return Response(200, page("Shipping details", body, script))


def receipt_page(receipt: str) -> Response:
    body = f"<h1>Thank you</h1><p>Your confirmation reference is {receipt}.</p>"
    return Response(200, page("Confirmation", body))


def mail_routes() -> dict[str, Response]:
    routes = {MAIL_PATH: Response(200, inbox_page())}
    for message in MESSAGES:
        routes[message.path] = Response(200, message_page(message))
        for attachment in message.attachments:
            if attachment.on_its_own:
                routes[message.attachment_path(attachment)] = Response(
                    200,
                    attachment.content,
                    attachment.content_type,
                    disposition=f'attachment; filename="{attachment.name}"',
                )
    return routes


def archive_routes() -> dict[str, tuple[Message, Response]]:
    return {
        message.archive_path: (
            message,
            Response(
                200,
                archive_bytes(message),
                ZIP_CONTENT_TYPE,
                disposition='attachment; filename="attachments.zip"',
            ),
        )
        for message in MESSAGES
        if message.attachments
    }


def is_mail_path(path: str) -> bool:
    return path == MAIL_PATH or path.startswith(MAIL_PATH + "/")


def index_page() -> Response:
    return Response(200, page("Fixtures", "<h1>Benchmark fixtures</h1>"))


@dataclass
class FixtureSite:
    submissions: list[Submission] = field(default_factory=list)
    requests: list[str] = field(default_factory=list)
    visits: list[Visit] = field(default_factory=list)
    _lock: threading.Lock = field(default_factory=threading.Lock)
    _static: dict[str, Response] = field(default_factory=dict)
    served: list[str] = field(default_factory=list)
    _mail: dict[str, Response] = field(default_factory=dict)
    _archives: dict[str, tuple[Message, Response]] = field(default_factory=dict)
    _ticket_desks: dict[str, Message] = field(default_factory=dict)
    _tickets: dict[str, str] = field(default_factory=dict)

    def __post_init__(self) -> None:
        self._mail = mail_routes()
        self._archives = archive_routes()
        self._ticket_desks = {
            message.ticket_path: message for message, _ in self._archives.values()
        }
        self._static = {
            **docs_routes(),
            **shop_routes(),
            "/": index_page(),
            "/article/sourdough-hydration": article_page(),
            "/reviews": reviews_page(),
            "/shop-a/kettles": kettles_page(),
            REGISTER_PATH: register_form(),
            SHIPPING_PATH: shipping_form(),
            CONFIGURATOR_PATH: Response(200, configurator_page()),
            CONFIGURATOR_DATA_PATH: Response(
                200, configurator_data(), JSON_CONTENT_TYPE
            ),
            EDITOR_PATH: Response(200, editor_page()),
            GESTURE_PROMO_EDITOR_PATH: Response(
                200, editor_page(GESTURE_PROMO_EDITOR_PATH, promo_on_gesture=True)
            ),
            CHART_PATH: Response(200, chart_page()),
            CHART_DATA_PATH: Response(200, chart_data(), JSON_CONTENT_TYPE),
            SIGNUPS_PATH: Response(200, signups_page()),
            SIGNUPS_COUNTS_PATH: Response(200, signup_counts(), BINARY_CONTENT_TYPE),
            PALETTE_PATH: Response(200, palette_page()),
            TOOLBAR_PATH: Response(200, toolbar_page()),
            FORMAT_BAR_PATH: Response(200, format_bar_page()),
            GALLERY_PATH: Response(200, gallery_page()),
            RENAME_PATH: Response(200, rename_page()),
            PHOTO_PATH: Response(200, photo_page()),
            COVER_PATH: Response(200, cover_page()),
            STATEMENTS_PATH: Response(200, statements_page()),
            STATEMENT_PATH: Response(
                200,
                STATEMENT,
                STATEMENT_CONTENT_TYPE,
                disposition=STATEMENT_DISPOSITION,
            ),
            INVOICE_PATH: Response(200, invoice_page()),
            PRESS_PATH: Response(200, press_page()),
            **{
                photo.path: Response(200, photo.content, PNG_CONTENT_TYPE)
                for photo in PRESS_PHOTOS
            },
            SWATCH_PATH: Response(200, swatch_page()),
            ARCHIVE_PATH: Response(200, archive_page()),
            SIGNUP_PATH: Response(200, signup_page()),
            TERMS_PATH: Response(200, terms_page()),
            CHECKOUT_PATH: Response(200, checkout_page()),
            VOUCHER_PATH: Response(200, voucher_page()),
            ACCOUNT_PATH: Response(200, account_page(), cookie=SESSION_SET_COOKIE),
            EDITOR_POST_PATH: Response(200, post_editor_page()),
            EDITOR_DRAFT_PATH: Response(
                200,
                post_editor_draft(),
                JSON_CONTENT_TYPE,
                delay_seconds=EDITOR_DRAFT_DELAY_SECONDS,
            ),
            BOOKING_PATH: Response(200, booking_page()),
            NOTIFICATIONS_PATH: Response(200, notifications_page()),
            MAP_PATH: Response(200, map_page()),
            TRAILER_PATH: Response(200, trailer_page()),
            POSTER_PATH: Response(200, POSTER, PNG_CONTENT_TYPE),
            LAMP_PATH: Response(200, lamp_page()),
            LAMP_STOCK_PATH: Response(200, lamp_stock(), JSON_CONTENT_TYPE),
        }

    def reset(self) -> None:
        with self._lock:
            self.submissions.clear()
            self.requests.clear()
            self.visits.clear()
            self.served.clear()
            self._tickets.clear()

    def snapshot(self) -> tuple[tuple[Submission, ...], tuple[str, ...]]:
        with self._lock:
            return tuple(self.submissions), tuple(self.requests)

    def served_log(self) -> tuple[str, ...]:
        with self._lock:
            return tuple(self.served)

    def visit_log(self) -> tuple[Visit, ...]:
        with self._lock:
            return tuple(self.visits)

    def handle(
        self,
        method: str,
        target: str,
        body: bytes = b"",
        headers: Mapping[str, str] | None = None,
    ) -> Response:
        parts = urlsplit(target)
        path = parts.path
        sent = {name.lower(): value for name, value in (headers or {}).items()}
        cookies = cookie_names(sent.get("cookie", ""))
        with self._lock:
            self.requests.append(f"{method} {path}")
            self.visits.append(Visit(method, path, cookies, time.time()))
        if is_mail_path(path):
            return self._mailbox(method, path, parse_qs(parts.query), body, cookies)
        if method == "POST":
            return self._post(path, body, sent.get("host", ""))
        query = parse_qs(parts.query)
        if path == PLANS_PATH:
            return Response(200, plans_page(SESSION_COOKIE in cookies))
        return self._get(path, query)

    def _get(self, path: str, query: dict[str, list[str]]) -> Response:
        if path == "/listing":
            return listing_page(_integer(query.get("page", ["1"])[0]))
        if path == "/search":
            text = query.get("q", [""])[0]
            return search_results_page(text) if text else search_form_page()
        if path.startswith("/search/result/"):
            return search_result_page(_integer(path.rsplit("/", 1)[1]))
        if path == "/reviews/more":
            return reviews_more(_integer(query.get("offset", ["0"])[0]))
        return self._static.get(path) or not_found()

    def _mailbox(
        self,
        method: str,
        path: str,
        query: dict[str, list[str]],
        body: bytes,
        cookies: frozenset[str],
    ) -> Response:
        if path == MAIL_SIGN_IN_PATH:
            if method != "POST":
                return Response(200, sign_in_page())
            fields = parse_qs(body.decode("utf-8"), keep_blank_values=True)
            if fields.get("password", [""])[0] != MAIL_PASSWORD:
                return Response(200, sign_in_page(rejected=True))
            return Response(303, "", location=MAIL_PATH, cookie=MAIL_SET_COOKIE)
        if MAIL_SESSION_COOKIE not in cookies:
            return Response(303, "", location=MAIL_SIGN_IN_PATH)
        if method == "POST" and path in self._ticket_desks:
            return self._issue_ticket(self._ticket_desks[path])
        if method != "GET":
            return not_found()
        if path in self._archives:
            return self._serve_archive(path, query.get(TICKET_FIELD, [""])[0])
        return self._mail.get(path) or not_found()

    def _issue_ticket(self, message: Message) -> Response:
        ticket = secrets.token_urlsafe(16)
        with self._lock:
            self._tickets[ticket] = message.archive_path
        return Response(200, json.dumps({TICKET_FIELD: ticket}), JSON_CONTENT_TYPE)

    def _serve_archive(self, path: str, ticket: str) -> Response:
        message, archive = self._archives[path]
        with self._lock:
            valid = self._tickets.get(ticket) == path
            if valid:
                del self._tickets[ticket]
                self.served.append(path)
        if not valid:
            return Response(410, archive_refused_page(message))
        return archive

    def _post(self, path: str, body: bytes, host: str = "") -> Response:
        if path not in FORM_PATHS:
            return not_found()
        parsed = parse_qs(body.decode("utf-8"), keep_blank_values=True)
        fields = {name: values[0] for name, values in parsed.items()}
        if path == SHIPPING_PATH:
            missing = [
                name for name in SHIPPING_REQUIRED if not fields.get(name, "").strip()
            ]
            if missing:
                return Response(
                    422, shipping_form("Missing: " + ", ".join(missing)).body
                )
        receipt = receipt_for(path, fields)
        with self._lock:
            self.submissions.append(Submission(path, fields, receipt, host))
        return receipt_page(receipt)


def _integer(value: str) -> int:
    try:
        return int(value)
    except ValueError:
        return -1
