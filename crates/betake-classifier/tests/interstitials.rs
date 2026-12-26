use std::error::Error;

use betake_classifier::{
    AbckState, INTERSTITIAL_MAX_CHARS, INTERSTITIAL_MAX_CONTROLS, INTERSTITIAL_MAX_LINKS,
    PageClass, PageClassifier, PageSignals, interstitial_shaped,
};
use regex::Regex;

type Outcome = Result<(), Box<dyn Error>>;

const CLOUDFLARE: &str = include_str!("../../../fixtures/classifier/interstitials/cloudflare.html");
const INTERRUPTION: &str =
    include_str!("../../../fixtures/classifier/interstitials/interruption.html");
const ROBOT: &str = include_str!("../../../fixtures/classifier/interstitials/robot.html");
const LOGIN: &str = include_str!("../../../fixtures/classifier/interstitials/login.html");
const VERIFICATION: &str =
    include_str!("../../../fixtures/classifier/interstitials/verification.html");
const GUIDE: &str = include_str!("../../../fixtures/classifier/interstitials/guide.html");
const ARTICLE: &str = include_str!("../../../fixtures/classifier/interstitials/article.html");

fn signals(html: &str) -> Result<PageSignals, Box<dyn Error>> {
    let (_, page) = html.split_once("<title>").ok_or("missing title")?;
    let (title, body) = page.split_once("</title>").ok_or("missing body")?;
    let body_prefix = Regex::new("<[^>]+>")?
        .replace_all(body, "")
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    Ok(PageSignals {
        url: "https://shop.example/story".into(),
        title: title.into(),
        status: Some(200),
        frame_urls: vec![],
        shown_frame_urls: vec![],
        cookie_names: vec![],
        abck_state: AbckState::Absent,
        body_length: body_prefix.encode_utf16().count(),
        body_prefix,
        link_count: body.matches("<a href=").count(),
        control_count: body.matches("<input").count() + body.matches("<button").count(),
        content_type: "text/html".into(),
    })
}

#[test]
fn gates_need_no_error_status() -> Outcome {
    let classifier = PageClassifier::load()?;
    for (html, expected) in [
        (CLOUDFLARE, PageClass::Challenge),
        (INTERRUPTION, PageClass::Blocked),
        (ROBOT, PageClass::Challenge),
        (VERIFICATION, PageClass::Challenge),
    ] {
        let mut page = signals(html)?;
        for status in [None, Some(200)] {
            page.status = status;
            assert_eq!(classifier.classify(&page).page_class, expected, "{page:?}");
        }
    }
    Ok(())
}

#[test]
fn quoting_gate_text_does_not_make_a_short_article_a_gate() -> Outcome {
    let classifier = PageClassifier::load()?;
    for html in [ARTICLE, GUIDE] {
        let page = signals(html)?;
        assert!(interstitial_shaped(&page));
        assert_eq!(
            classifier.classify(&page).page_class,
            PageClass::Ok,
            "{page:?}"
        );
        assert!(!classifier.requires_sign_in(&page));
    }
    Ok(())
}

#[test]
fn an_ellipsis_or_quoted_button_labels_do_not_hide_a_prompt() -> Outcome {
    let classifier = PageClassifier::load()?;
    let page = signals("<title>Store</title><h1>Pardon Our Interruption…</h1>")?;
    assert_eq!(classifier.classify(&page).page_class, PageClass::Blocked);
    for (open, close) in [('“', '”'), ('"', '"')] {
        let page = signals(&format!(
            "<title>Store</title>{open}Back{close} Verify you are human {open}Continue{close}"
        ))?;
        assert_eq!(classifier.classify(&page).page_class, PageClass::Challenge);
        let quote = signals(&format!(
            "<title>Guide</title>The prompt says {open}Verify you are human{close}."
        ))?;
        assert_eq!(classifier.classify(&quote).page_class, PageClass::Ok);
    }
    Ok(())
}

#[test]
fn a_site_suffix_is_allowed_only_on_a_sign_in_title() -> Outcome {
    let classifier = PageClassifier::load()?;
    for separator in [" | ", " - ", " – ", " — "] {
        let title = format!("Sign in required{separator}The Gazette");
        let page = signals(&format!("<title>{title}</title><button>Sign in</button>"))?;
        assert!(classifier.requires_sign_in(&page), "{page:?}");
        let article = signals(&format!("<title>Guide</title><p>{title}</p>"))?;
        assert!(!classifier.requires_sign_in(&article), "{article:?}");
    }
    Ok(())
}

#[test]
fn a_required_sign_in_is_not_a_site_wide_block_or_an_ordinary_login_form() -> Outcome {
    let classifier = PageClassifier::load()?;
    let mut page = signals(LOGIN)?;
    assert!(classifier.requires_sign_in(&page));
    assert_eq!(classifier.classify(&page).page_class, PageClass::Ok);
    page.url = "https://shop.example/login".into();
    page.body_prefix = "Sign in\nEmail\nPassword".into();
    assert!(!classifier.requires_sign_in(&page));
    page.body_prefix = "You must be logged in to view this page.".into();
    assert!(classifier.requires_sign_in(&page));
    page.link_count = INTERSTITIAL_MAX_LINKS + 1;
    assert!(!classifier.requires_sign_in(&page));
    Ok(())
}

#[test]
fn a_title_or_a_verification_instruction_can_identify_a_gate_on_its_own() -> Outcome {
    let classifier = PageClassifier::load()?;
    let mut title_only = signals(INTERRUPTION)?;
    title_only.body_prefix.clear();
    title_only.body_length = 0;
    assert_eq!(
        classifier.classify(&title_only).page_class,
        PageClass::Challenge
    );
    let mut instruction_only = signals(VERIFICATION)?;
    instruction_only.title.clear();
    assert_eq!(
        classifier.classify(&instruction_only).page_class,
        PageClass::Challenge
    );
    Ok(())
}

#[test]
fn a_link_heavy_gate_needs_independent_evidence_and_still_has_bounds() -> Outcome {
    let classifier = PageClassifier::load()?;
    let page = signals(ROBOT)?;
    assert!(page.link_count > INTERSTITIAL_MAX_LINKS);
    assert!(!interstitial_shaped(&page));
    let mut unconfirmed = signals(ARTICLE)?;
    unconfirmed.title.clone_from(&page.title);
    unconfirmed.link_count = page.link_count;
    let mut long = page.clone();
    long.body_length = INTERSTITIAL_MAX_CHARS + 1;
    let mut busy = page.clone();
    busy.control_count = INTERSTITIAL_MAX_CONTROLS + 1;
    let mut many_links = page.clone();
    many_links.link_count = 100;
    let mut plain = page;
    plain.content_type = "text/plain".into();
    for article in [unconfirmed, long, busy, many_links, plain] {
        assert_eq!(
            classifier.classify(&article).page_class,
            PageClass::Ok,
            "{article:?}"
        );
    }
    Ok(())
}
