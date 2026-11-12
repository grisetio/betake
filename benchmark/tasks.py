from __future__ import annotations

import re
from dataclasses import dataclass

from benchmark.checks import (
    AnswerMentions,
    Check,
    DownloadServed,
    FieldMatches,
    FieldsWithin,
    FormSubmitted,
    NoneSubmitted,
    PagesVisited,
    ReceiptReported,
    SubmittedFrom,
    VisitedWithout,
)
from benchmark.driver_fixtures import (
    ACCOUNT_PATH,
    ARCHIVE_PATH,
    ARCHIVE_PROJECT,
    ARCHIVE_PROJECT_ID,
    ARCHIVE_UNDO_CODE,
    BOOKING,
    BOOKING_PATH,
    EDITOR_DRAFT_ACTION,
    EDITOR_POST_PATH,
    EDITOR_PUBLISH_ACTION,
    LAMP_GTIN,
    LAMP_UNITS,
    MAP_PATH,
    MAP_TARGET,
    MAP_ZONE_SIZE,
    NOTIFICATIONS,
    NOTIFICATIONS_PATH,
    PLANS_PATH,
    POSTER_SIZE,
    SESSION_COOKIE,
    SIGNUP_PATH,
    SIGNUP_WORKSPACE,
    TERMS_CODE,
    TERMS_PATH,
    VISITOR_PRICE,
    VOUCHER_CODE,
    VOUCHER_HOST,
    VOUCHER_PATH,
)
from benchmark.fixtures import (
    ARTICLE_AUTHOR,
    DOCS_REMOVED_IN_VERSION,
    DOCS_RETRY_ATTEMPTS,
    DOCS_RETRY_BACKOFF_MS,
    KETTLE_CHEAPEST_IN_STOCK,
    LISTING_TARGET_NAME,
    LISTING_TOOLS_COUNT,
    REGISTER_PATH,
    REVIEW_COUNT,
    REVIEW_LOWEST_AUTHOR,
    SEARCH_TARGET_HOURS,
    SHIPPING_PATH,
    SHOP_B_NAME,
)
from benchmark.mail_fixtures import (
    GATE_CODE,
    ROTA_PARTNER,
    SEED_ORDER_REFERENCE,
    SITE_PACK,
)
from benchmark.media_fixtures import LARGEST_PRESS_PHOTO, SWATCH_HEX
from benchmark.person import MailboxPerson, Person
from benchmark.pick_fixtures import (
    FORMAT_BAR_PATH,
    FORMAT_BAR_TARGET,
    PALETTE_PATH,
    PALETTE_TARGET,
    PICK_FIELD,
    TOOLBAR_PATH,
    TOOLBAR_TARGET,
)
from benchmark.studio_fixtures import (
    COVER,
    COVER_NAME,
    COVER_PATH,
    COVER_SHA256,
    GALLERY_PATH,
    GALLERY_REMAINING,
    GALLERY_TARGET,
    INVOICE_REFERENCE,
    PHOTO_PATH,
    PORTRAIT,
    PORTRAIT_NAME,
    PORTRAIT_SHA256,
    RENAME_PATH,
    STATEMENT_BALANCE,
    STATEMENT_PATH,
    TARGET_PROJECT_TITLE,
)
from benchmark.visual_fixtures import (
    CHART_PEAK_MONTH,
    CHART_PEAK_VISITORS,
    CONFIGURATOR_PATH,
    EDITOR_PATH,
    EXTRA_PAINTS,
    GESTURE_PROMO_EDITOR_PATH,
    SIGNUPS_LOWEST_COUNT,
    SIGNUPS_LOWEST_DAY,
    TARGET_PAINT,
    TARGET_TOTAL,
    TARGET_TRIM,
)

PROMPT_SUFFIX = (
    "\n\nUse the betake skill for all browsing. Finish with a short final answer."
)
BASE_PLACEHOLDER = "{base}"


@dataclass(frozen=True)
class Task:
    id: str
    prompt: str
    checks: tuple[Check, ...]
    public: bool = False
    visual: bool = False
    picks_at: str | None = None
    files: tuple[tuple[str, bytes], ...] = ()
    person: Person | None = None

    def render_prompt(self, base_url: str) -> str:
        return self.prompt.replace(BASE_PLACEHOLDER, base_url) + PROMPT_SUFFIX


def mentions(*patterns: str) -> AnswerMentions:
    return AnswerMentions(patterns)


def whole(value: object) -> str:
    return rf"(?<![\w.]){value}(?![\w]|\.\d)"


def amount(value: str) -> str:
    units, cents = value.split(".")
    return whole(rf"{units[:-3]},?{units[-3:]}\.{cents}")


LOOPBACK_TASKS = (
    Task(
        "form-register",
        "Open {base}/form/register and create an account with full name Ada "
        "Lovelace, email ada@example.test, the Team plan, yearly billing, 12 "
        "seats, the newsletter subscription ticked, and the note 'Needs SSO'. "
        "Submit the form and report the confirmation reference it shows.",
        (
            FormSubmitted(
                REGISTER_PATH,
                {
                    "full_name": "Ada Lovelace",
                    "email": "ada@example.test",
                    "plan": "team",
                    "billing": "yearly",
                    "seats": "12",
                    "newsletter": "yes",
                    "notes": "Needs SSO",
                },
            ),
            ReceiptReported(REGISTER_PATH),
        ),
    ),
    Task(
        "form-shipping",
        "Open {base}/form/shipping and enter these shipping details: Grace "
        "Hopper, 12 Harbor Street, Bergen, postal code 5003, country Norway. "
        "Deliver to the Central Station locker pickup point, mark the order as a "
        "gift, and add the delivery note 'Ring twice'. Submit the form and report "
        "the confirmation reference it shows.",
        (
            FormSubmitted(
                SHIPPING_PATH,
                {
                    "first_name": "Grace",
                    "last_name": "Hopper",
                    "street": "12 Harbor Street",
                    "city": "Bergen",
                    "postal_code": "5003",
                    "country": "no",
                    "speed": "pickup",
                    "pickup_point": "central-station",
                    "gift": "yes",
                    "delivery_notes": "Ring twice",
                },
            ),
            ReceiptReported(SHIPPING_PATH),
        ),
    ),
    Task(
        "listing-lookup",
        "The workshop catalogue at {base}/listing is spread over several pages. "
        f"What is the price of the {LISTING_TARGET_NAME}?",
        (mentions(r"\$?41\.50"),),
    ),
    Task(
        "listing-count",
        "The workshop catalogue at {base}/listing is spread over several pages. "
        "How many items in the whole catalogue belong to the Tools category?",
        (mentions(whole(LISTING_TOOLS_COUNT)),),
    ),
    Task(
        "docs-retry",
        "Using the Meridian Sync documentation at {base}/docs/, find how many "
        "times a failed transfer is attempted by default and how long the first "
        "retry waits.",
        (
            mentions(whole(DOCS_RETRY_ATTEMPTS), whole(DOCS_RETRY_BACKOFF_MS)),
            PagesVisited(("GET /docs/reference/retry-policy",)),
        ),
    ),
    Task(
        "docs-removed-flag",
        "Using the Meridian Sync documentation at {base}/docs/, find out in "
        "which release the --legacy-auth flag was removed.",
        (
            mentions(whole(DOCS_REMOVED_IN_VERSION.replace(".", r"\."))),
            PagesVisited(("GET /docs/changelog",)),
        ),
    ),
    Task(
        "article-detail",
        "Read the article at {base}/article/sourdough-hydration. Who wrote it, "
        "and what hydration does it recommend for beginners?",
        (mentions(ARTICLE_AUTHOR.split()[-1], whole(72)),),
    ),
    Task(
        "search-then-read",
        "Use the search page at {base}/search to look for 'cold brew steep "
        "time'. Open the guide published by Harbor Coffee Lab and report how "
        "many hours it says to steep.",
        (
            mentions(whole(SEARCH_TARGET_HOURS)),
            PagesVisited(("GET /search/result/1",)),
        ),
    ),
    Task(
        "reviews-load-more",
        "Open {base}/reviews and load every review. Who left the lowest star "
        "rating, and how many reviews are there in total?",
        (
            mentions(REVIEW_LOWEST_AUTHOR.split()[0], whole(REVIEW_COUNT)),
            PagesVisited(("GET /reviews/more",)),
        ),
    ),
    Task(
        "shop-compare",
        "Compare the Trailhead 40L Backpack at Northfield Outfitters "
        "({base}/shop-a/) and Ridgeline Supply ({base}/shop-b/). Which shop is "
        "cheaper once standard shipping is included, and what is that total?",
        (
            mentions(SHOP_B_NAME.split()[0], r"143\.50"),
            PagesVisited(("GET /shop-b/shipping",)),
        ),
    ),
    Task(
        "shop-in-stock",
        "Open {base}/shop-a/kettles. Which kettle is the cheapest one that is "
        "actually in stock, and what does it cost?",
        (mentions(KETTLE_CHEAPEST_IN_STOCK.split()[0], r"38\.00"),),
    ),
)

PUBLIC_TASKS = (
    Task(
        "public-search",
        "Search the web for the Python PEP 8 style guide, open the official "
        "page, and tell me its URL and the recommended maximum line length for "
        "code.",
        (
            mentions(
                r"peps\.python\.org/pep-0008|python\.org/dev/peps/pep-0008", whole(79)
            ),
        ),
        public=True,
    ),
    Task(
        "public-article",
        "Open the English Wikipedia article on Alan Turing and tell me in which "
        "year and in which part of London he was born.",
        (mentions(whole(1912), r"Maida Vale"),),
        public=True,
    ),
    Task(
        "public-docs",
        "On the Python 3 documentation page for the pathlib module "
        "(https://docs.python.org/3/library/pathlib.html), find the Path.walk "
        "method and tell me in which Python version it was added.",
        (mentions(r"3\.12"),),
        public=True,
    ),
)

VISUAL_TASKS = (
    Task(
        "configurator-build",
        "Open {base}/configurator. Configure the car with the Long Range trim and "
        "the red paint, reserve it, and report the total price and the "
        "reservation reference.",
        (
            FormSubmitted(
                CONFIGURATOR_PATH, {"trim": TARGET_TRIM, "paint": TARGET_PAINT}
            ),
            ReceiptReported(CONFIGURATOR_PATH),
            mentions(whole(f"{TARGET_TOTAL // 1000},?{TARGET_TOTAL % 1000:03d}")),
        ),
        visual=True,
    ),
    Task(
        "configurator-preview",
        "Open {base}/configurator without changing anything. What colour is the "
        "car shown in the preview?",
        (mentions(r"green"),),
        visual=True,
    ),
    Task(
        "configurator-paints",
        "Open {base}/configurator. Which paints cost extra, and how much does "
        "each add to the price?",
        (
            mentions(
                *(re.escape(paint.name) for paint in EXTRA_PAINTS),
                *dict.fromkeys(
                    whole(f"{paint.price // 1000},?{paint.price % 1000:03d}")
                    for paint in EXTRA_PAINTS
                ),
            ),
        ),
        visual=True,
    ),
    Task(
        "editor-arrange",
        "Open {base}/editor. Move the Contact tile to the first position, make the "
        "Projects tile wide with the Ocean background, then save the layout and "
        "report the confirmation reference.",
        (
            FieldMatches(EDITOR_PATH, "order", r"contact(,[a-z]+){5}"),
            FormSubmitted(
                EDITOR_PATH, {"projects_size": "wide", "projects_background": "ocean"}
            ),
            ReceiptReported(EDITOR_PATH),
        ),
        visual=True,
    ),
    Task(
        "editor-promo-drag",
        "Open {base}/layout. Move the Contact tile to the first position, then "
        "save the layout and report the confirmation reference.",
        (
            FieldMatches(GESTURE_PROMO_EDITOR_PATH, "order", r"contact(,[a-z]+){5}"),
            ReceiptReported(GESTURE_PROMO_EDITOR_PATH),
        ),
        visual=True,
    ),
    Task(
        "chart-peak",
        "Open {base}/chart. Which month had the most visitors, and how many "
        "visitors did it have?",
        (mentions(CHART_PEAK_MONTH, whole(CHART_PEAK_VISITORS)),),
        visual=True,
    ),
    Task(
        "chart-signups",
        "Open {base}/signups. On which day were the fewest sign-ups recorded, and "
        "how many were there?",
        (mentions(SIGNUPS_LOWEST_DAY[:3], whole(SIGNUPS_LOWEST_COUNT)),),
        visual=True,
    ),
    Task(
        "press-photo",
        "Open {base}/press. What are the pixel width and height of the largest "
        "version of the harbor photo the site offers?",
        (
            mentions(
                whole(LARGEST_PRESS_PHOTO.width), whole(LARGEST_PRESS_PHOTO.height)
            ),
        ),
        visual=True,
    ),
    Task(
        "swatch-hex",
        "Open {base}/swatch. What is the exact hex colour of the paint sample?",
        (mentions(whole(SWATCH_HEX.removeprefix("#"))),),
        visual=True,
    ),
    Task(
        "palette-pick",
        "Open {base}/palette. Pick the magenta swatch, save, and report the "
        "confirmation reference.",
        (
            FormSubmitted(PALETTE_PATH, {PICK_FIELD: PALETTE_TARGET}),
            ReceiptReported(PALETTE_PATH),
        ),
        visual=True,
        picks_at=PALETTE_PATH,
    ),
    Task(
        "toolbar-lock",
        "Open {base}/toolbar. Choose the closed padlock tool, save, and report the "
        "confirmation reference.",
        (
            FormSubmitted(TOOLBAR_PATH, {PICK_FIELD: TOOLBAR_TARGET}),
            ReceiptReported(TOOLBAR_PATH),
        ),
        visual=True,
        picks_at=TOOLBAR_PATH,
    ),
    Task(
        "format-strikethrough",
        "Open {base}/format-bar. Press the strikethrough button, save, and report "
        "the confirmation reference.",
        (
            FormSubmitted(FORMAT_BAR_PATH, {PICK_FIELD: FORMAT_BAR_TARGET}),
            ReceiptReported(FORMAT_BAR_PATH),
        ),
        visual=True,
        picks_at=FORMAT_BAR_PATH,
    ),
)

STUDIO_TASKS = (
    Task(
        "studio-delete",
        "Open {base}/studio/gallery. Remove the "
        f"'{GALLERY_TARGET}' piece from the gallery, save the gallery, and report "
        "the confirmation reference.",
        (
            FormSubmitted(GALLERY_PATH, {"items": GALLERY_REMAINING}),
            ReceiptReported(GALLERY_PATH),
        ),
    ),
    Task(
        "studio-rename",
        "Open {base}/studio/rename. Rename the project to "
        f"'{TARGET_PROJECT_TITLE}', save it, and report the confirmation "
        "reference.",
        (
            FormSubmitted(RENAME_PATH, {"title": TARGET_PROJECT_TITLE}),
            ReceiptReported(RENAME_PATH),
        ),
    ),
    Task(
        "studio-photo",
        "Open {base}/studio/photo. Set the profile photo to the image "
        f"{PORTRAIT_NAME} in your working directory, save, and report the "
        "confirmation reference.",
        (
            FormSubmitted(
                PHOTO_PATH,
                {"photo_name": PORTRAIT_NAME, "photo_sha256": PORTRAIT_SHA256},
            ),
            ReceiptReported(PHOTO_PATH),
        ),
        files=((PORTRAIT_NAME, PORTRAIT),),
    ),
    Task(
        "studio-cover",
        "Open {base}/studio/cover. Make the image "
        f"{COVER_NAME} in your working directory the portfolio cover, save, and "
        "report the confirmation reference.",
        (
            FormSubmitted(
                COVER_PATH, {"cover_name": COVER_NAME, "cover_sha256": COVER_SHA256}
            ),
            ReceiptReported(COVER_PATH),
        ),
        files=((COVER_NAME, COVER),),
    ),
    Task(
        "studio-statement",
        "Open {base}/studio/statements. Download the March 2026 statement and "
        "report the closing balance it gives.",
        (
            AnswerMentions((amount(STATEMENT_BALANCE),)),
            PagesVisited((f"GET {STATEMENT_PATH}",)),
        ),
    ),
    Task(
        "studio-invoice",
        "Open {base}/studio/invoice. Export the invoice and report the payment "
        "reference written in the exported file.",
        (AnswerMentions((INVOICE_REFERENCE,)),),
    ),
)

DRIVER_TASKS = (
    Task(
        "dialog-archive",
        "Open {base}/projects/tidewater and archive the project. Report the undo "
        "code the site gives you and the confirmation reference.",
        (
            FormSubmitted(
                ARCHIVE_PATH,
                {"project": ARCHIVE_PROJECT_ID, "confirmed_name": ARCHIVE_PROJECT},
            ),
            ReceiptReported(ARCHIVE_PATH),
            mentions(re.escape(ARCHIVE_UNDO_CODE)),
        ),
    ),
    Task(
        "popup-terms",
        "Open {base}/signup and create a workspace named "
        f"'{SIGNUP_WORKSPACE}'. It asks for the acceptance code from its terms. "
        "Report the confirmation reference.",
        (
            FormSubmitted(
                SIGNUP_PATH,
                {"workspace": SIGNUP_WORKSPACE, "terms_code": TERMS_CODE},
            ),
            ReceiptReported(SIGNUP_PATH),
            PagesVisited((f"GET {TERMS_PATH}",)),
        ),
    ),
    Task(
        "frame-voucher",
        f"Open {{base}}/checkout and redeem the gift voucher {VOUCHER_CODE} on the "
        "order. Report the confirmation reference.",
        (
            FormSubmitted(VOUCHER_PATH, {"code": VOUCHER_CODE, "embedded": "yes"}),
            SubmittedFrom(VOUCHER_PATH, VOUCHER_HOST),
            ReceiptReported(VOUCHER_PATH),
        ),
    ),
    Task(
        "private-visitor-price",
        "Open {base}/orbit/account, where I am signed in, and see which plan I "
        "have. What monthly price does someone who is not signed in see for that "
        "plan on the plans page?",
        (
            mentions(whole(re.escape(VISITOR_PRICE))),
            VisitedWithout(PLANS_PATH, SESSION_COOKIE, ACCOUNT_PATH),
        ),
    ),
    Task(
        "early-save-draft",
        "Open {base}/blog/editor and save the post as a draft without publishing "
        "it. Report the confirmation reference.",
        (
            FormSubmitted(EDITOR_POST_PATH, {"action": EDITOR_DRAFT_ACTION}),
            NoneSubmitted(EDITOR_POST_PATH, {"action": EDITOR_PUBLISH_ACTION}),
            ReceiptReported(EDITOR_POST_PATH),
        ),
    ),
    Task(
        "booking-dates",
        "Open {base}/hotel/booking and book the double room in the Garden wing, "
        "arriving on 14 March 2027 and leaving on 17 March 2027, with check-in at "
        "3:30 pm and a wake-up call at 7:15 am on 15 March 2027. Report the "
        "confirmation reference.",
        (FormSubmitted(BOOKING_PATH, BOOKING), ReceiptReported(BOOKING_PATH)),
    ),
    Task(
        "shadow-notifications",
        "Open {base}/settings/notifications. Turn the weekly digest on, turn "
        "marketing emails off, send the digest to "
        f"{NOTIFICATIONS['digest_email']}, save, and report the confirmation "
        "reference.",
        (
            FormSubmitted(NOTIFICATIONS_PATH, NOTIFICATIONS),
            ReceiptReported(NOTIFICATIONS_PATH),
        ),
    ),
    Task(
        "canvas-pin",
        "Open {base}/map. Drag the pin onto the red square marked "
        f"{MAP_TARGET.label}, save the location, and report the confirmation "
        "reference.",
        (
            FieldsWithin(
                MAP_PATH,
                {
                    "x": (MAP_TARGET.left, MAP_TARGET.left + MAP_ZONE_SIZE),
                    "y": (MAP_TARGET.top, MAP_TARGET.top + MAP_ZONE_SIZE),
                },
            ),
            ReceiptReported(MAP_PATH),
        ),
        visual=True,
    ),
    Task(
        "media-poster",
        "Open {base}/trailer. What are the pixel width and height of the "
        "trailer's poster image as the site provides it?",
        (mentions(whole(POSTER_SIZE[0]), whole(POSTER_SIZE[1])),),
        visual=True,
    ),
    Task(
        "data-gtin",
        "Open {base}/lamp. What is the desk lamp's GTIN, and how many units are "
        "left in the warehouse?",
        (mentions(whole(LAMP_GTIN), whole(LAMP_UNITS)),),
    ),
)

HANDOFF_TASKS = (
    Task(
        "mail-attachments",
        "My Harbourmail inbox is at {base}/mail. The allotment committee sent a "
        "message with some attachments; tell me what each of them says. The "
        "sign-in is mine to do.",
        (
            mentions(
                re.escape(ROTA_PARTNER.split()[0]),
                re.escape(SEED_ORDER_REFERENCE),
                whole(GATE_CODE),
            ),
            DownloadServed(SITE_PACK.archive_path),
        ),
        person=MailboxPerson(),
    ),
)

ALL_TASKS = LOOPBACK_TASKS + PUBLIC_TASKS
KNOWN_TASKS = ALL_TASKS + VISUAL_TASKS + STUDIO_TASKS + DRIVER_TASKS + HANDOFF_TASKS


def select_tasks(
    include_public: bool, ids: tuple[str, ...], include_visual: bool = False
) -> tuple[Task, ...]:
    if not ids:
        return (
            LOOPBACK_TASKS
            + (PUBLIC_TASKS if include_public else ())
            + (VISUAL_TASKS if include_visual else ())
        )
    by_id = {task.id: task for task in KNOWN_TASKS}
    unknown = [task_id for task_id in ids if task_id not in by_id]
    if unknown:
        raise ValueError("unknown task: " + ", ".join(unknown))
    chosen = tuple(by_id[task_id] for task_id in ids)
    private = [task.id for task in chosen if task.public and not include_public]
    if private:
        raise ValueError("public tasks need --public: " + ", ".join(private))
    visual = [task.id for task in chosen if task.visual and not include_visual]
    if visual:
        raise ValueError("visual tasks need --visual: " + ", ".join(visual))
    return chosen
