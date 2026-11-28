use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use super::{bodiless, locked};
use crate::fixtures::{HttpServer, LOOPBACK, Request, Response};
use crate::registry::{CaseError, CaseOutcome};

pub const PAPER_PATH: &str = "/papers/tidewater.pdf";
pub const ATTACHED_PATH: &str = "/papers/tidewater-attached.pdf";
pub const LANDING_PATH: &str = "/abs/tidewater";
pub const PAPER_NAME: &str = "tidewater.pdf";
pub const CSRF_TOKEN: &str = "csrf-sentinel-6f1c";
pub const PAPER_AUTHORS: &[&str] = &["Mara Lindqvist", "Jonas Ekholm"];
pub const PLATES_PATH: &str = "/papers/plates.pdf";
pub const CORRUPT_PATH: &str = "/papers/corrupt.pdf";
pub const PLATE_TEXTS: &[&str] = &[
    "Atlas of estuary channels",
    "Plate two shows the northern delta",
    "Plate three closes the survey",
];
pub const CORRUPT: &[u8] = b"%PDF-1.4\nnot valid pdf data\n";

pub fn pdf_document(texts: &[&str]) -> Vec<u8> {
    let font = 3 + 2 * texts.len();
    let pages: Vec<usize> = (0..texts.len()).map(|index| 3 + 2 * index).collect();
    let kids: Vec<String> = pages.iter().map(|page| format!("{page} 0 R")).collect();
    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            texts.len()
        )
        .into_bytes(),
    ];
    for (page, text) in pages.iter().zip(texts) {
        let stream = format!("BT /F1 18 Tf 20 70 Td ({text}) Tj ET");
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 144] /Contents {} 0 R /Resources << /Font << /F1 {font} 0 R >> >> >>",
                page + 1
            )
            .into_bytes(),
        );
        objects.push(
            format!(
                "<< /Length {} >>\nstream\n{stream}\nendstream",
                stream.len()
            )
            .into_bytes(),
        );
    }
    objects.push(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec());
    let mut document = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (number, body) in objects.iter().enumerate() {
        offsets.push(document.len());
        document.extend(format!("{} 0 obj\n", number + 1).into_bytes());
        document.extend(body);
        document.extend(b"\nendobj\n");
    }
    let table = document.len();
    document.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).into_bytes());
    for offset in offsets {
        document.extend(format!("{offset:010} 00000 n \n").into_bytes());
    }
    document.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{table}\n%%EOF\n",
            objects.len() + 1
        )
        .into_bytes(),
    );
    document
}

pub fn paper() -> Vec<u8> {
    pdf_document(&["Tidewater sediment survey"])
}

fn landing_page(base_url: &str) -> String {
    let authors: String = PAPER_AUTHORS
        .iter()
        .map(|author| format!("<meta name=\"citation_author\" content=\"{author}\">"))
        .collect();
    format!(
        "<!doctype html><html><head><title>Tidewater sediment survey</title><meta charset=\"utf-8\"><meta name=\"citation_title\" content=\"Tidewater sediment survey\">{authors}<meta name=\"citation_pdf_url\" content=\"{base_url}{PAPER_PATH}\"><meta name=\"csrf-token\" content=\"{CSRF_TOKEN}\"><meta property=\"og:type\" content=\"article\"></head><body><h1>Tidewater sediment survey</h1><a href=\"{PAPER_PATH}\">Full text (PDF)</a></body></html>"
    )
}

fn paper_response(kind: &str, body: Vec<u8>, disposition: Option<&str>) -> Response {
    let response = Response::new(200, kind, body).with_header("Cache-Control", "no-store");
    match disposition {
        Some(disposition) => response.with_header("Content-Disposition", disposition),
        None => response,
    }
}

pub struct PaperSite {
    server: HttpServer,
    served: Arc<Mutex<BTreeMap<String, usize>>>,
}

impl PaperSite {
    pub fn start() -> CaseOutcome<Self> {
        let served: Arc<Mutex<BTreeMap<String, usize>>> = Arc::default();
        let paper = paper();
        let plates = pdf_document(PLATE_TEXTS);
        let server = {
            let served = Arc::clone(&served);
            HttpServer::start_with(
                move |port| {
                    let base_url = format!("http://{LOOPBACK}:{port}");
                    move |request: &Request| {
                        if request.method != "GET" {
                            return Some(Response::status(501));
                        }
                        let path = request.target.split('?').next().unwrap_or_default();
                        *locked(&served).entry(path.to_owned()).or_insert(0) += 1;
                        let response = match path {
                            PAPER_PATH | ATTACHED_PATH => {
                                let disposition = if path == ATTACHED_PATH {
                                    "attachment"
                                } else {
                                    "inline"
                                };
                                paper_response(
                                    "application/pdf",
                                    paper.clone(),
                                    Some(&format!("{disposition}; filename=\"{PAPER_NAME}\"")),
                                )
                            }
                            PLATES_PATH => paper_response("application/pdf", plates.clone(), None),
                            CORRUPT_PATH => {
                                paper_response("application/pdf", CORRUPT.to_vec(), None)
                            }
                            LANDING_PATH => paper_response(
                                "text/html; charset=utf-8",
                                landing_page(&base_url).into_bytes(),
                                None,
                            ),
                            _ => bodiless(404),
                        };
                        Some(response)
                    }
                },
                None,
            )
            .map_err(|error| CaseError::error("OSError", error))?
        };
        Ok(Self { server, served })
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.server.base_url())
    }

    pub fn served(&self, path: &str) -> usize {
        locked(&self.served).get(path).copied().unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::pdf_document;

    #[test]
    fn a_pdf_lists_its_objects_in_its_cross_reference_table() {
        let document = String::from_utf8_lossy(&pdf_document(&["One"])).into_owned();
        assert!(document.starts_with("%PDF-1.4\n1 0 obj\n<< /Type /Catalog"));
        assert!(document.contains("xref\n0 6\n0000000000 65535 f \n0000000009 00000 n \n"));
        assert!(document.ends_with("%%EOF\n"));
    }
}
