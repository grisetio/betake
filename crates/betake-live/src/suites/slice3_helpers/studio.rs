use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use betake_image::{RgbBuffer, encode_png_rgb};
use sha2::{Digest, Sha256};

use super::{locked, python_json_string};
use crate::fixtures::{HttpServer, Request, Response, percent_decode};
use crate::registry::{CaseContext, CaseError, CaseOutcome, shown};

pub fn png_image(width: u32, height: u32, rgb: (u8, u8, u8)) -> Vec<u8> {
    let count = usize::try_from(u64::from(width) * u64::from(height)).unwrap_or(0);
    let mut pixels = Vec::with_capacity(count.saturating_mul(3));
    for _ in 0..count {
        pixels.extend([rgb.0, rgb.1, rgb.2]);
    }
    RgbBuffer::from_raw(width, height, pixels)
        .and_then(|buffer| encode_png_rgb(&buffer))
        .unwrap_or_default()
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut out = String::new();
    for byte in Sha256::digest(data) {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn sha1_block(state: &mut [u32; 5], block: &[u8]) {
    let mut words = [0_u32; 80];
    for (slot, word) in words.iter_mut().zip(block.chunks_exact(4)) {
        if let [a, b, c, d] = *word {
            *slot = u32::from_be_bytes([a, b, c, d]);
        }
    }
    for index in 16..80 {
        words[index] =
            (words[index - 3] ^ words[index - 8] ^ words[index - 14] ^ words[index - 16])
                .rotate_left(1);
    }
    let [mut a, mut b, mut c, mut d, mut e] = *state;
    for (index, word) in words.iter().enumerate() {
        let (mixed, constant) = match index {
            0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
            20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
            40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
            _ => (b ^ c ^ d, 0xCA62_C1D6),
        };
        let next = a
            .rotate_left(5)
            .wrapping_add(mixed)
            .wrapping_add(e)
            .wrapping_add(constant)
            .wrapping_add(*word);
        e = d;
        d = c;
        c = b.rotate_left(30);
        b = a;
        a = next;
    }
    for (slot, value) in state.iter_mut().zip([a, b, c, d, e]) {
        *slot = slot.wrapping_add(value);
    }
}

pub fn sha1_hex(data: &[u8]) -> String {
    let mut state: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let bits = u64::try_from(data.len())
        .unwrap_or(u64::MAX)
        .wrapping_mul(8);
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bits.to_be_bytes());
    for block in message.chunks_exact(64) {
        sha1_block(&mut state, block);
    }
    let mut out = String::new();
    for word in state {
        let _ = write!(out, "{word:08x}");
    }
    out
}

pub fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(character),
        }
    }
    out
}

pub fn parse_form(body: &str) -> Vec<(String, String)> {
    body.split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (percent_decode(name, true), percent_decode(value, true))
        })
        .collect()
}

pub fn first_values(pairs: Vec<(String, String)>) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    for (name, value) in pairs {
        fields.entry(name).or_insert(value);
    }
    fields
}

pub const GALLERY_PATH: &str = "/studio/gallery";
pub const RENAME_PATH: &str = "/studio/rename";
pub const PHOTO_PATH: &str = "/studio/photo";
pub const COVER_PATH: &str = "/studio/cover";
pub const STUDIO_PATHS: &[&str] = &[GALLERY_PATH, RENAME_PATH, PHOTO_PATH, COVER_PATH];
pub const CONFIGURATOR_PATH: &str = "/configurator";
pub const STATEMENTS_PATH: &str = "/studio/statements";
pub const STATEMENT_PATH: &str = "/studio/statements/2026-03.csv";
pub const INVOICE_PATH: &str = "/studio/invoice";

pub const GALLERY: &[(&str, &str)] = &[
    ("g1", "Harbor at dawn"),
    ("g2", "Untitled sketch"),
    ("g3", "Glass atrium"),
    ("g4", "Night market"),
];
pub const GALLERY_TARGET: &str = "Untitled sketch";
pub const PROJECT_TITLE: &str = "Untitled project";
pub const TARGET_PROJECT_TITLE: &str = "Harbor Atlas";

pub fn gallery_remaining() -> String {
    GALLERY
        .iter()
        .filter(|(_, title)| *title != GALLERY_TARGET)
        .map(|(id, _)| *id)
        .collect::<Vec<_>>()
        .join(",")
}

pub const PORTRAIT_NAME: &str = "portrait.png";
pub const COVER_NAME: &str = "cover.png";

pub fn portrait() -> Vec<u8> {
    png_image(48, 48, (176, 112, 64))
}

pub fn cover() -> Vec<u8> {
    png_image(96, 32, (40, 96, 160))
}

const STUDIO_STYLE: &str = "
body{font-family:sans-serif;margin:2rem;max-width:36rem}
ul{list-style:none;padding:0}li{display:flex;gap:1rem;margin:.4rem 0}
.dropzone{border:2px dashed #888;border-radius:8px;padding:2rem;text-align:center;
cursor:pointer;color:#444}
.dropzone.over{background:#eef}
";

const CHOSEN_FILE_SCRIPT: &str = "
async function remember(file, prefix) {
  const digest = await crypto.subtle.digest('SHA-256', await file.arrayBuffer());
  const hex = Array.from(new Uint8Array(digest),
    (byte) => byte.toString(16).padStart(2, '0')).join('');
  const form = document.querySelector('form');
  form.elements[prefix + '_name'].value = file.name;
  form.elements[prefix + '_sha256'].value = hex;
  document.getElementById('chosen').textContent = 'Chosen: ' + file.name;
}
";

fn studio_page(title: &str, body: &str, script: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>{}</title><style>{STUDIO_STYLE}</style></head><body>{body}<script>{script}</script></body></html>",
        html_escape(title)
    )
}

pub fn gallery_page() -> String {
    let pieces: String = GALLERY
        .iter()
        .map(|(id, title)| {
            let title = html_escape(title);
            format!(
                "<li data-id=\"{id}\"><span>{title}</span><button type=\"button\" class=\"delete\" aria-label=\"Delete {title}\">Delete</button></li>"
            )
        })
        .collect();
    let ids = GALLERY
        .iter()
        .map(|(id, _)| *id)
        .collect::<Vec<_>>()
        .join(",");
    let body = format!(
        "<h1>Gallery</h1><p>Pieces shown on your portfolio.</p><form action=\"{GALLERY_PATH}\" method=\"post\"><ul>{pieces}</ul><input type=\"hidden\" name=\"items\" value=\"{ids}\"><button type=\"submit\">Save gallery</button></form>"
    );
    let script = "
const form = document.querySelector('form');
for (const button of form.querySelectorAll('.delete')) {
  button.addEventListener('click', () => {
    const piece = button.closest('li');
    const title = piece.querySelector('span').textContent;
    if (!confirm(`Delete \"${title}\"? This cannot be undone.`)) return;
    piece.remove();
    form.elements.items.value = Array.from(form.querySelectorAll('li'),
      (item) => item.dataset.id).join(',');
  });
}
";
    studio_page("Gallery", &body, script)
}

pub fn rename_page() -> String {
    let title = html_escape(PROJECT_TITLE);
    let body = format!(
        "<h1 id=\"title\">{title}</h1><button type=\"button\" id=\"rename\">Rename project</button><form action=\"{RENAME_PATH}\" method=\"post\"><input type=\"hidden\" name=\"title\" value=\"{title}\"><button type=\"submit\">Save project</button></form>"
    );
    let script = "
const form = document.querySelector('form');
document.getElementById('rename').addEventListener('click', () => {
  const name = prompt('New project name', form.elements.title.value);
  if (name === null || !name.trim()) return;
  form.elements.title.value = name.trim();
  document.getElementById('title').textContent = name.trim();
});
";
    studio_page("Project settings", &body, script)
}

fn upload_form(path: &str, prefix: &str, control: &str, label: &str) -> String {
    format!(
        "<form action=\"{path}\" method=\"post\">{control}<p id=\"chosen\">No {label} chosen</p><input type=\"hidden\" name=\"{prefix}_name\"><input type=\"hidden\" name=\"{prefix}_sha256\"><button type=\"submit\">Save {label}</button></form>"
    )
}

pub fn photo_page() -> String {
    let control = "<label for=\"photo\">Profile photo</label> <input id=\"photo\" type=\"file\" accept=\"image/png\">";
    let body = format!(
        "<h1>Profile</h1>{}",
        upload_form(PHOTO_PATH, "photo", control, "photo")
    );
    let script = format!(
        "{CHOSEN_FILE_SCRIPT}
document.getElementById('photo').addEventListener('change', (event) => {{
  if (event.target.files.length) remember(event.target.files[0], 'photo');
}});
"
    );
    studio_page("Profile photo", &body, &script)
}

pub fn cover_page() -> String {
    let control = "<div class=\"dropzone\" id=\"drop\" role=\"button\" tabindex=\"0\">Drop a cover image here or click to browse</div><input id=\"cover\" type=\"file\" accept=\"image/*\" hidden>";
    let body = format!(
        "<h1>Portfolio cover</h1>{}",
        upload_form(COVER_PATH, "cover", control, "cover")
    );
    let script = format!(
        "{CHOSEN_FILE_SCRIPT}
const drop = document.getElementById('drop');
const input = document.getElementById('cover');
drop.addEventListener('click', () => input.click());
drop.addEventListener('keydown', (event) => {{
  if (event.key === 'Enter' || event.key === ' ') input.click();
}});
drop.addEventListener('dragover', (event) => {{
  event.preventDefault();
  drop.classList.add('over');
}});
drop.addEventListener('drop', (event) => {{
  event.preventDefault();
  drop.classList.remove('over');
  if (event.dataTransfer.files.length) remember(event.dataTransfer.files[0], 'cover');
}});
input.addEventListener('change', () => {{
  if (input.files.length) remember(input.files[0], 'cover');
}});
"
    );
    studio_page("Portfolio cover", &body, &script)
}

pub const STATEMENT_NAME: &str = "statement-2026-03.csv";
pub const STATEMENT_CONTENT_TYPE: &str = "text/csv; charset=utf-8";
pub const STATEMENT_BALANCE: &str = "4812.37";
pub const STATEMENT: &str = "date,description,amount,balance\n2026-03-01,Opening balance,,3920.12\n2026-03-09,Client payment Harbor Atlas,1250.00,5170.12\n2026-03-21,Studio rent,-357.75,4812.37\n2026-03-31,Closing balance,,4812.37\n";
pub const INVOICE_NAME: &str = "invoice-INV-1042.txt";
pub const INVOICE_REFERENCE: &str = "PAY-7Q4K-2291";
pub const INVOICE: &str =
    "Invoice INV-1042\nPayment reference: PAY-7Q4K-2291\nTotal due: 1250.00 EUR\n";

pub fn statement_disposition() -> String {
    format!("attachment; filename=\"{STATEMENT_NAME}\"")
}

pub fn statements_page() -> String {
    let body = format!(
        "<h1>Statements</h1><p>Monthly account statements for your studio.</p><ul><li><a href=\"{STATEMENT_PATH}\">Download March 2026 statement (CSV)</a></li></ul>"
    );
    studio_page("Statements", &body, "")
}

pub fn invoice_page() -> String {
    let body = "<h1>Invoice INV-1042</h1><p>Issued to Harbor Atlas.</p><button type=\"button\" id=\"export\">Export invoice</button>";
    let script = format!(
        "
document.getElementById('export').addEventListener('click', () => {{
  const text = {};
  const url = URL.createObjectURL(new Blob([text], {{type: 'text/plain'}}));
  const link = document.createElement('a');
  link.href = url;
  link.download = {};
  document.body.append(link);
  link.click();
  link.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}});
",
        python_json_string(INVOICE),
        python_json_string(INVOICE_NAME)
    );
    studio_page("Invoice INV-1042", body, &script)
}

pub const PRESS_PATH: &str = "/press";
pub const SWATCH_PATH: &str = "/swatch";
pub const PNG_CONTENT_TYPE: &str = "image/png";
pub const SWATCH_HEX: &str = "#3a7d5c";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PressPhoto {
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub content: Vec<u8>,
}

pub fn press_photos() -> Vec<PressPhoto> {
    [
        (400, (200, 120, 60)),
        (800, (60, 120, 200)),
        (1600, (40, 150, 90)),
    ]
    .into_iter()
    .map(|(width, rgb)| PressPhoto {
        path: format!("{PRESS_PATH}/harbor-{width}.png"),
        width,
        height: width * 5 / 8,
        content: png_image(width, width * 5 / 8, rgb),
    })
    .collect()
}

fn media_document(title: &str, body: &str, script: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>{title}</title><style>body{{font-family:sans-serif}}</style></head><body>{body}<script>{script}</script></body></html>"
    )
}

pub fn press_page(photos: &[PressPhoto]) -> String {
    let [small, medium, large] = photos else {
        return String::new();
    };
    media_document(
        "Press kit",
        &format!(
            "<h1>Press kit</h1><p>Photos may be used with credit to Harbor Atlas.</p><picture><source type=\"{PNG_CONTENT_TYPE}\" sizes=\"320px\" srcset=\"{} {}w, {} {}w\"><img src=\"{}\" srcset=\"{} {}w\" sizes=\"320px\" width=\"320\" height=\"200\" alt=\"Harbor at dawn\"></picture>",
            medium.path, medium.width, large.path, large.width, small.path, small.path, small.width
        ),
        "",
    )
}

pub fn swatch_page() -> String {
    let script = "
const canvas = document.getElementById('swatch');
const context = canvas.getContext('2d');
context.fillStyle = '__HEX__';
context.fillRect(0, 0, canvas.width, canvas.height);
"
    .replace("__HEX__", SWATCH_HEX);
    media_document(
        "Paint sample",
        "<h1>Paint sample</h1><p>The sample below is drawn in the exact colour of this season's paint.</p><figure><canvas id=\"swatch\" width=\"240\" height=\"160\"></canvas><figcaption>Harbor green</figcaption></figure>",
        &script,
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Submission {
    pub path: String,
    pub fields: BTreeMap<String, String>,
    pub receipt: String,
    pub host: String,
}

pub fn receipt_for(path: &str, fields: &BTreeMap<String, String>) -> String {
    let pairs: Vec<String> = fields
        .iter()
        .map(|(name, value)| {
            format!(
                "[{}, {}]",
                python_json_string(name),
                python_json_string(value)
            )
        })
        .collect();
    let encoded = format!("[{}, [{}]]", python_json_string(path), pairs.join(", "));
    let digest = sha1_hex(encoded.as_bytes());
    format!(
        "REF-{}",
        digest.get(..6).unwrap_or_default().to_ascii_uppercase()
    )
}

fn studio_document(title: &str, body: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>{}</title></head><body>{body}</body></html>",
        html_escape(title)
    )
}

#[derive(Debug, Default)]
pub struct SiteRecord {
    pub submissions: Vec<Submission>,
    pub requests: Vec<String>,
}

fn studio_static(photos: &[PressPhoto]) -> HashMap<String, Response> {
    let html = |page: String| Response::html(page);
    let mut pages: HashMap<String, Response> = [
        (GALLERY_PATH, html(gallery_page())),
        (RENAME_PATH, html(rename_page())),
        (PHOTO_PATH, html(photo_page())),
        (COVER_PATH, html(cover_page())),
        (STATEMENTS_PATH, html(statements_page())),
        (
            STATEMENT_PATH,
            Response::new(200, STATEMENT_CONTENT_TYPE, STATEMENT)
                .with_header("Content-Disposition", &statement_disposition()),
        ),
        (INVOICE_PATH, html(invoice_page())),
        (PRESS_PATH, html(press_page(photos))),
        (SWATCH_PATH, html(swatch_page())),
    ]
    .into_iter()
    .map(|(path, response)| (path.to_owned(), response))
    .collect();
    for photo in photos {
        pages.insert(
            photo.path.clone(),
            Response::new(200, PNG_CONTENT_TYPE, photo.content.clone()),
        );
    }
    pages
}

fn studio_answer(
    record: &Mutex<SiteRecord>,
    pages: &HashMap<String, Response>,
    request: &Request,
) -> Response {
    if request.method != "GET" && request.method != "POST" {
        return Response::status(501);
    }
    locked(record)
        .requests
        .push(format!("{} {}", request.method, request.path));
    if request.method == "POST" {
        let path = request.path.as_str();
        if path != CONFIGURATOR_PATH && !STUDIO_PATHS.contains(&path) {
            return studio_not_found();
        }
        let body = String::from_utf8_lossy(&request.body);
        let fields = first_values(parse_form(&body));
        let receipt = receipt_for(path, &fields);
        locked(record).submissions.push(Submission {
            path: path.to_owned(),
            fields,
            receipt: receipt.clone(),
            host: request.header("host").unwrap_or_default().to_owned(),
        });
        return Response::html(studio_document(
            "Confirmation",
            &format!("<h1>Thank you</h1><p>Your confirmation reference is {receipt}.</p>"),
        ));
    }
    pages
        .get(&request.path)
        .cloned()
        .unwrap_or_else(studio_not_found)
}

fn studio_not_found() -> Response {
    Response::html(studio_document("Not found", "<h1>Not found</h1>")).with_status(404)
}

pub struct StudioSite {
    server: HttpServer,
    record: Arc<Mutex<SiteRecord>>,
}

impl StudioSite {
    pub fn start() -> CaseOutcome<Self> {
        let record = Arc::new(Mutex::new(SiteRecord::default()));
        let pages = studio_static(&press_photos());
        let server = {
            let record = Arc::clone(&record);
            HttpServer::start(
                move |request| Some(studio_answer(&record, &pages, request)),
                None,
            )
            .map_err(|error| CaseError::error("OSError", error))?
        };
        Ok(Self { server, record })
    }

    pub fn base_url(&self) -> String {
        self.server.base_url()
    }

    pub fn snapshot(&self) -> (Vec<Submission>, Vec<String>) {
        let record = locked(&self.record);
        (record.submissions.clone(), record.requests.clone())
    }
}

#[derive(Debug, Clone, Default)]
pub struct Evidence {
    pub answer: String,
    pub submissions: Vec<Submission>,
    pub requests: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Mention {
    pub pattern: String,
    pub alternatives: Vec<String>,
    pub whole: bool,
}

fn word_character(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

impl Mention {
    fn whole(pattern: String, alternatives: Vec<String>) -> Self {
        Self {
            pattern,
            alternatives,
            whole: true,
        }
    }

    fn found_in(&self, answer: &str) -> bool {
        let answer: Vec<char> = answer
            .chars()
            .map(|each| each.to_ascii_lowercase())
            .collect();
        self.alternatives.iter().any(|alternative| {
            let wanted: Vec<char> = alternative
                .chars()
                .map(|each| each.to_ascii_lowercase())
                .collect();
            (0..answer.len()).any(|start| {
                let end = start + wanted.len();
                if answer.get(start..end) != Some(wanted.as_slice()) {
                    return false;
                }
                if !self.whole {
                    return true;
                }
                let before = start
                    .checked_sub(1)
                    .and_then(|index| answer.get(index))
                    .copied();
                let after = answer.get(end).copied();
                let follower = answer.get(end + 1).copied();
                let before_clear = before.is_none_or(|each| !word_character(each) && each != '.');
                let after_clear = match after {
                    None => true,
                    Some('.') => !follower.is_some_and(|each| each.is_ascii_digit()),
                    Some(each) => !word_character(each),
                };
                before_clear && after_clear
            })
        })
    }
}

#[derive(Debug, Clone)]
pub enum Check {
    AnswerMentions(Vec<Mention>),
    FormSubmitted {
        path: &'static str,
        fields: Vec<(&'static str, String)>,
    },
    ReceiptReported(&'static str),
    PagesVisited(Vec<String>),
}

impl Check {
    fn judge(&self, evidence: &Evidence) -> (bool, String) {
        match self {
            Self::AnswerMentions(patterns) => {
                let missing: Vec<&str> = patterns
                    .iter()
                    .filter(|pattern| !pattern.found_in(&evidence.answer))
                    .map(|pattern| pattern.pattern.as_str())
                    .collect();
                if missing.is_empty() {
                    (true, "answer has every expected term".into())
                } else {
                    (false, format!("answer lacks {}", missing.join(", ")))
                }
            }
            Self::FormSubmitted { path, fields } => {
                let Some(submitted) = evidence
                    .submissions
                    .iter()
                    .rev()
                    .find(|item| item.path == *path)
                else {
                    return (false, format!("no submission to {path}"));
                };
                let mut wrong: Vec<&str> = fields
                    .iter()
                    .filter(|(name, expected)| {
                        submitted.fields.get(*name).map_or("", |value| value.trim()) != expected
                    })
                    .map(|(name, _)| *name)
                    .collect();
                wrong.sort_unstable();
                if wrong.is_empty() {
                    (true, "submission matches".into())
                } else {
                    (false, format!("fields differ: {}", wrong.join(", ")))
                }
            }
            Self::ReceiptReported(path) => {
                let Some(submitted) = evidence
                    .submissions
                    .iter()
                    .rev()
                    .find(|item| item.path == *path)
                else {
                    return (false, format!("no submission to {path}"));
                };
                if evidence.answer.contains(&submitted.receipt) {
                    (true, "answer reports the confirmation reference".into())
                } else {
                    (false, "answer lacks the confirmation reference".into())
                }
            }
            Self::PagesVisited(requests) => {
                let missing: Vec<&str> = requests
                    .iter()
                    .filter(|item| !evidence.requests.contains(item))
                    .map(String::as_str)
                    .collect();
                if missing.is_empty() {
                    (true, "required pages were requested".into())
                } else {
                    (false, format!("never requested {}", missing.join(", ")))
                }
            }
        }
    }
}

pub struct Task {
    pub checks: Vec<Check>,
    pub files: Vec<(&'static str, Vec<u8>)>,
}

impl Task {
    pub fn file(&self, name: &str) -> CaseOutcome<Vec<u8>> {
        self.files
            .iter()
            .find(|(known, _)| *known == name)
            .map(|(_, content)| content.clone())
            .ok_or_else(|| CaseError::error("KeyError", shown(&name)))
    }
}

fn whole_pattern(value: &str) -> String {
    format!(r"(?<![\w.]){value}(?![\w]|\.\d)")
}

fn amount(value: &str) -> Mention {
    let (units, cents) = value.split_once('.').unwrap_or((value, ""));
    let split = units.len().saturating_sub(3);
    let (high, low) = (
        units.get(..split).unwrap_or_default(),
        units.get(split..).unwrap_or_default(),
    );
    Mention::whole(
        whole_pattern(&format!(r"{high},?{low}\.{cents}")),
        vec![
            format!("{high}{low}.{cents}"),
            format!("{high},{low}.{cents}"),
        ],
    )
}

fn studio_form(path: &'static str, fields: Vec<(&'static str, String)>) -> Vec<Check> {
    vec![
        Check::FormSubmitted { path, fields },
        Check::ReceiptReported(path),
    ]
}

pub fn known_task(id: &str) -> CaseOutcome<Task> {
    let task = match id {
        "swatch-hex" => {
            let hex = SWATCH_HEX.trim_start_matches('#');
            Task {
                checks: vec![Check::AnswerMentions(vec![Mention::whole(
                    whole_pattern(hex),
                    vec![hex.to_owned()],
                )])],
                files: Vec::new(),
            }
        }
        "studio-delete" => Task {
            checks: studio_form(GALLERY_PATH, vec![("items", gallery_remaining())]),
            files: Vec::new(),
        },
        "studio-rename" => Task {
            checks: studio_form(RENAME_PATH, vec![("title", TARGET_PROJECT_TITLE.into())]),
            files: Vec::new(),
        },
        "studio-photo" => {
            let photo = portrait();
            Task {
                checks: studio_form(
                    PHOTO_PATH,
                    vec![
                        ("photo_name", PORTRAIT_NAME.into()),
                        ("photo_sha256", sha256_hex(&photo)),
                    ],
                ),
                files: vec![(PORTRAIT_NAME, photo)],
            }
        }
        "studio-cover" => {
            let image = cover();
            Task {
                checks: studio_form(
                    COVER_PATH,
                    vec![
                        ("cover_name", COVER_NAME.into()),
                        ("cover_sha256", sha256_hex(&image)),
                    ],
                ),
                files: vec![(COVER_NAME, image)],
            }
        }
        "studio-statement" => Task {
            checks: vec![
                Check::AnswerMentions(vec![amount(STATEMENT_BALANCE)]),
                Check::PagesVisited(vec![format!("GET {STATEMENT_PATH}")]),
            ],
            files: Vec::new(),
        },
        "studio-invoice" => Task {
            checks: vec![Check::AnswerMentions(vec![Mention {
                pattern: INVOICE_REFERENCE.into(),
                alternatives: vec![INVOICE_REFERENCE.into()],
                whole: false,
            }])],
            files: Vec::new(),
        },
        _ => return Err(CaseError::error("StopIteration", shown(&id))),
    };
    Ok(task)
}

pub fn judge_all(checks: &[Check], evidence: &Evidence) -> (bool, Vec<String>) {
    let failures: Vec<String> = checks
        .iter()
        .map(|check| check.judge(evidence))
        .filter(|(passed, _)| !passed)
        .map(|(_, reason)| reason)
        .collect();
    (failures.is_empty(), failures)
}

pub fn assert_task_passes(
    ctx: &CaseContext<'_>,
    task_id: &str,
    evidence: &Evidence,
) -> CaseOutcome {
    let task = known_task(task_id)?;
    let (passed, failures) = judge_all(&task.checks, evidence);
    ctx.assert_true(passed, &shown(&failures))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{
        Evidence, judge_all, known_task, parse_form, python_json_string, receipt_for, sha1_hex,
    };

    #[test]
    fn sha1_digests_match_the_standard_vectors() {
        assert_eq!("da39a3ee5e6b4b0d3255bfef95601890afd80709", sha1_hex(b""));
        assert_eq!("a9993e364706816aba3e25717850c26c9cd0d89d", sha1_hex(b"abc"));
        assert_eq!(
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1",
            sha1_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")
        );
    }

    #[test]
    fn a_receipt_hashes_the_python_json_of_its_path_and_sorted_fields() {
        let fields: BTreeMap<String, String> = [("items".to_owned(), "g1,g3,g4".to_owned())]
            .into_iter()
            .collect();
        let expected = format!(
            "REF-{}",
            sha1_hex(br#"["/studio/gallery", [["items", "g1,g3,g4"]]]"#)
                .chars()
                .take(6)
                .collect::<String>()
                .to_ascii_uppercase()
        );
        assert_eq!(expected, receipt_for("/studio/gallery", &fields));
        assert_eq!("\"caf\\u00e9\\n\"", python_json_string("caf\u{e9}\n"));
    }

    #[test]
    fn a_form_body_keeps_blank_values_like_python() {
        assert_eq!(
            vec![
                ("a".to_owned(), "1 2".to_owned()),
                ("b".to_owned(), String::new()),
                ("c".to_owned(), String::new())
            ],
            parse_form("a=1+2&b=&&c")
        );
    }

    #[test]
    fn answer_mentions_match_whole_amounts_only() {
        let task = known_task("studio-statement");
        assert!(task.is_ok());
        let Ok(task) = task else {
            return;
        };
        let visited = vec!["GET /studio/statements/2026-03.csv".to_owned()];
        for (answer, passes) in [
            ("balance 4,812.37 EUR", true),
            ("balance 4812.37.", true),
            ("balance 14812.37", false),
            ("balance 4812.370", false),
            ("balance 4812.37.5", false),
        ] {
            let evidence = Evidence {
                answer: answer.into(),
                submissions: Vec::new(),
                requests: visited.clone(),
            };
            assert_eq!(passes, judge_all(&task.checks, &evidence).0, "{answer}");
        }
    }
}
