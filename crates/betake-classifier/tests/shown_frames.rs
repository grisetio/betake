use betake_classifier::{AbckState, PageClass, PageClassifier, PageSignals, RuleName, Vendor};

const PAGE: &str = "https://shop.example.com/signin";
const CAPTCHA: &str = "https://geo.captcha-delivery.com/captcha/?initialCid=x";

fn sign_in(shown_frame_urls: Vec<String>) -> PageSignals {
    PageSignals {
        url: PAGE.to_owned(),
        title: "Sign in".to_owned(),
        status: Some(200),
        frame_urls: vec![PAGE.to_owned(), CAPTCHA.to_owned()],
        shown_frame_urls,
        cookie_names: Vec::new(),
        abck_state: AbckState::Absent,
        body_prefix: "Sign in\nEmail\nPassword".to_owned(),
        body_length: 22,
        link_count: 3,
        control_count: 3,
        content_type: "text/html".to_owned(),
    }
}

#[test]
fn a_challenge_frame_the_page_does_not_show_is_only_a_flag() {
    let classifier = PageClassifier::load().unwrap();
    let classification = classifier.classify(&sign_in(vec![PAGE.to_owned()]));
    assert_eq!(classification.page_class, PageClass::Ok);
    assert_eq!((classification.vendor, classification.rule), (None, None));
    assert!(
        classification
            .flags
            .contains(&RuleName::DatadomeCaptchaDelivery),
        "{classification:?}"
    );
}

#[test]
fn a_challenge_frame_the_page_shows_makes_it_a_challenge() {
    let classifier = PageClassifier::load().unwrap();
    let classification = classifier.classify(&sign_in(vec![CAPTCHA.to_owned()]));
    assert_eq!(classification.page_class, PageClass::Challenge);
    assert_eq!(classification.vendor, Some(Vendor::Datadome));
    assert_eq!(classification.rule, Some(RuleName::DatadomeCaptchaDelivery));
    assert!(
        !classification
            .flags
            .contains(&RuleName::DatadomeCaptchaDelivery)
    );
}
