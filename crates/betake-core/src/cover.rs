use betake_adapter_protocol::types::{Cover, CoverControl, CoverScroll};
use betake_observation::{
    DescribedElement, ElementDescriptor, ElementTarget, Escape, Ref, Role, json_quoted,
};

use crate::modal::{CLOSE_ROLES, accepts_text, cover_close, refusal};
use crate::python::text::join_words;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Refuse,
    Close,
    Use,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Offer<'a> {
    pub purpose: Purpose,
    pub name: &'a str,
    pub target: &'a betake_adapter_protocol::ElementTarget,
}

impl<'a> Offer<'a> {
    fn of(purpose: Purpose, control: &'a CoverControl) -> Self {
        Self {
            purpose,
            name: &control.name,
            target: &control.target,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CoverRefs {
    pub cover: Option<Ref>,
    pub offered: Option<Ref>,
}

fn described(role: &str, name: Option<&str>, target: &str) -> Option<DescribedElement> {
    Some(DescribedElement {
        descriptor: ElementDescriptor {
            role: Role::new(role)?,
            name: name.map(str::to_owned),
            path: None,
            unique: true,
        },
        target: ElementTarget::new(target),
        reportable: true,
        states: Vec::new(),
    })
}

pub fn offered(cover: &Cover) -> Option<Offer<'_>> {
    let controls: Vec<DescribedElement> = cover
        .controls
        .iter()
        .filter_map(|control| {
            described(
                &control.role,
                Some(control.name.as_str()),
                control.target.as_str(),
            )
        })
        .collect();
    let named = |element: &DescribedElement| {
        let target = element.target.as_ref()?;
        cover
            .controls
            .iter()
            .find(|control| control.target.as_str() == target.as_str())
    };
    let reject = described(&cover.role, cover.name.as_deref(), cover.target.as_str())
        .and_then(|element| refusal(&[(&element, &controls)])?.reject)
        .as_ref()
        .and_then(named);
    if let Some(reject) = reject {
        return Some(Offer::of(Purpose::Refuse, reject));
    }
    if let Some(close) = cover_close(&controls)
        .and_then(named)
        .or(cover.opener.as_ref())
    {
        return Some(Offer::of(Purpose::Close, close));
    }
    let name = cover.name.as_deref()?;
    (CLOSE_ROLES.contains(&cover.role.as_str()) && !accepts_text(&join_words(name))).then_some(
        Offer {
            purpose: Purpose::Use,
            name,
            target: &cover.target,
        },
    )
}

fn quoted(name: &str) -> String {
    json_quoted(name, Escape::Controls)
}

fn scroll_command(reference: &str, scroll: &CoverScroll) -> String {
    let direction = scroll.direction.as_str();
    let pixels = scroll.pixels;
    if scroll.nested {
        format!("betake scroll {reference} {direction} {pixels}")
    } else {
        format!("betake scroll {direction} {pixels}")
    }
}

fn accept(offer: Offer<'_>, reference: Option<Ref>, clip: &impl Fn(&str) -> String) -> String {
    let act = match offer.purpose {
        Purpose::Refuse => "refuse consent with",
        Purpose::Close => "close it with",
        Purpose::Use => "use it instead with",
    };
    match (reference, offer.purpose) {
        (Some(reference), Purpose::Use) => format!("{act}: betake click {reference}"),
        (Some(reference), Purpose::Refuse | Purpose::Close) => {
            format!(
                "{act} {}: betake click {reference}",
                quoted(&clip(offer.name))
            )
        }
        (None, _) => format!("{act} {}", quoted(&clip(offer.name))),
    }
}

pub fn cover_notice(
    reference: &str,
    cover: &Cover,
    refs: CoverRefs,
    clip: impl Fn(&str) -> String,
) -> String {
    render_cover_notice(reference, cover, refs, &clip, false)
}

pub fn blind_cover_notice(reference: &str, cover: &Cover) -> String {
    let role = Role::new(&cover.role)
        .filter(|role| role.aria().is_some())
        .map_or_else(|| "element".to_owned(), |_| cover.role.clone());
    let unnamed = Cover {
        role,
        name: None,
        controls: Vec::new(),
        opener: None,
        ..cover.clone()
    };
    render_cover_notice(
        reference,
        &unnamed,
        CoverRefs::default(),
        &str::to_owned,
        true,
    )
}

fn render_cover_notice(
    reference: &str,
    cover: &Cover,
    refs: CoverRefs,
    clip: &impl Fn(&str) -> String,
    blind: bool,
) -> String {
    let mut notice = format!("{reference} is covered by {}", cover.role);
    if let Some(name) = &cover.name {
        notice.push(' ');
        notice.push_str(&quoted(&clip(name)));
    }
    if let Some(shown) = refs.cover {
        notice.push_str(&format!(" ({shown})"));
    }
    let mut remedies = Vec::new();
    let scroll = cover.scroll.as_ref().map(|scroll| {
        format!(
            "scroll {reference} clear with: {}",
            scroll_command(reference, scroll)
        )
    });
    let leaves = match offered(cover) {
        Some(offer) => Some(accept(offer, refs.offered, clip)),
        None if cover.escapable => Some("try closing it with: betake press Escape".to_owned()),
        None => None,
    };
    if cover.escapable {
        remedies.extend(leaves);
        remedies.extend(scroll);
    } else {
        remedies.extend(scroll);
        remedies.extend(leaves);
    }
    if cover.passing {
        remedies.push("wait for it to go, then try again".to_owned());
    }
    if remedies.is_empty() {
        if blind {
            remedies.push("run betake capture end before inspecting the page".to_owned());
        } else {
            remedies.push("run look to see what is in the way".to_owned());
        }
    }
    notice.push_str("; ");
    notice.push_str(&remedies.join(", or "));
    notice
}

#[cfg(test)]
mod tests {
    use betake_adapter_protocol::ElementTarget;
    use betake_adapter_protocol::types::{Cover, CoverControl, CoverScroll, ScrollDirection};
    use betake_observation::Ref;

    use super::{CoverRefs, Offer, Purpose, blind_cover_notice, cover_notice, offered};

    fn target(token: &str) -> ElementTarget {
        ElementTarget::new(token).expect("a target")
    }

    fn control(role: &str, name: &str) -> CoverControl {
        CoverControl {
            role: role.to_owned(),
            name: name.to_owned(),
            target: target(name),
        }
    }

    fn cover(role: &str, name: Option<&str>) -> Cover {
        Cover {
            role: role.to_owned(),
            name: name.map(str::to_owned),
            target: target("cover"),
            controls: Vec::new(),
            opener: None,
            escapable: false,
            passing: false,
            scroll: None,
        }
    }

    fn up(pixels: i64, nested: bool) -> Option<CoverScroll> {
        Some(CoverScroll {
            direction: ScrollDirection::Up,
            pixels,
            nested,
        })
    }

    fn shown(cover: Option<&str>, offered: Option<&str>) -> CoverRefs {
        let parsed = |reference: &str| Ref::parse(reference).expect("a ref");
        CoverRefs {
            cover: cover.map(parsed),
            offered: offered.map(parsed),
        }
    }

    fn notice(cover: &Cover, refs: CoverRefs) -> String {
        cover_notice("@e2", cover, refs, str::to_owned)
    }

    fn purpose(cover: &Cover) -> Option<(Purpose, &str)> {
        offered(cover).map(|Offer { purpose, name, .. }| (purpose, name))
    }

    #[test]
    fn a_bar_is_named_with_the_scroll_that_clears_it() {
        let bar = Cover {
            scroll: up(62, false),
            ..cover("banner", Some("Acme Docs"))
        };
        assert_eq!(
            r#"@e2 is covered by banner "Acme Docs"; scroll @e2 clear with: betake scroll up 62"#,
            notice(&bar, CoverRefs::default())
        );
        let row = Cover {
            scroll: up(40, true),
            ..cover("row", None)
        };
        assert_eq!(
            "@e2 is covered by row (@e7); scroll @e2 clear with: betake scroll @e2 up 40",
            notice(&row, shown(Some("@e7"), None))
        );
    }

    #[test]
    fn a_popup_offers_its_way_out_before_a_scroll_and_a_bar_after_it() {
        let menu = Cover {
            opener: Some(control("button", "Products")),
            escapable: true,
            scroll: up(90, false),
            ..cover("menu", None)
        };
        assert_eq!(
            r#"@e2 is covered by menu; close it with "Products": betake click @e4, or scroll @e2 clear with: betake scroll up 90"#,
            notice(&menu, shown(None, Some("@e4")))
        );
        let bar = Cover {
            controls: vec![control("button", "Dismiss")],
            scroll: up(90, false),
            ..cover("region", None)
        };
        assert_eq!(
            r#"@e2 is covered by region; scroll @e2 clear with: betake scroll up 90, or close it with "Dismiss": betake click @e4"#,
            notice(&bar, shown(None, Some("@e4")))
        );
    }

    #[test]
    fn a_control_without_a_ref_is_named_and_no_command_is_made_up() {
        let panel = Cover {
            controls: vec![control("button", "Hide chat")],
            ..cover("complementary", Some("Support"))
        };
        assert_eq!(
            r#"@e2 is covered by complementary "Support"; close it with "Hide chat""#,
            notice(&panel, CoverRefs::default())
        );
    }

    #[test]
    fn a_consent_bar_offers_the_refusal_and_not_the_acceptance() {
        let bar = Cover {
            controls: vec![
                control("button", "Accept all"),
                control("button", "Close"),
                control("button", "Reject all"),
            ],
            ..cover("region", Some("We value your privacy"))
        };
        assert_eq!(Some((Purpose::Refuse, "Reject all")), purpose(&bar));
        assert_eq!(
            r#"@e2 is covered by region "We value your privacy"; refuse consent with "Reject all": betake click @e5"#,
            notice(&bar, shown(None, Some("@e5")))
        );
        let accepting = Cover {
            controls: vec![control("button", "Accept all")],
            ..bar
        };
        assert_eq!(None, purpose(&accepting));
    }

    #[test]
    fn a_close_inside_the_cover_wins_over_the_control_that_opened_it() {
        let menu = Cover {
            controls: vec![control("link", "Pricing"), control("button", "Close menu")],
            opener: Some(control("button", "Products")),
            ..cover("menu", None)
        };
        assert_eq!(Some((Purpose::Close, "Close menu")), purpose(&menu));
        let closeless = Cover {
            controls: vec![control("link", "Pricing")],
            ..menu
        };
        assert_eq!(Some((Purpose::Close, "Products")), purpose(&closeless));
    }

    #[test]
    fn a_control_that_covers_the_ref_is_offered_in_its_place() {
        let button = cover("button", Some("Open player"));
        assert_eq!(
            r#"@e2 is covered by button "Open player" (@e8); use it instead with: betake click @e8"#,
            notice(&button, shown(Some("@e8"), Some("@e8")))
        );
        assert_eq!(None, purpose(&cover("img", Some("Open player"))));
    }

    #[test]
    fn only_a_cover_that_passes_by_itself_is_worth_a_wait() {
        let popup = Cover {
            escapable: true,
            ..cover("listbox", None)
        };
        assert_eq!(
            "@e2 is covered by listbox; try closing it with: betake press Escape",
            notice(&popup, CoverRefs::default())
        );
        let mask = Cover {
            passing: true,
            ..cover("progressbar", Some("Loading"))
        };
        assert_eq!(
            r#"@e2 is covered by progressbar "Loading"; wait for it to go, then try again"#,
            notice(&mask, CoverRefs::default())
        );
        assert_eq!(
            "@e2 is covered by generic; run look to see what is in the way",
            notice(&cover("generic", None), CoverRefs::default())
        );
    }

    #[test]
    fn page_names_are_clipped_and_quoted_wherever_they_appear() {
        let panel = Cover {
            controls: vec![control("button", "Close \"now\" panel")],
            ..cover("dialog", Some("line one\nline two"))
        };
        assert_eq!(
            r#"@e2 is covered by dialog "LINE ONE\nLINE TWO"; close it with "CLOSE \"NOW\" PANEL""#,
            cover_notice("@e2", &panel, CoverRefs::default(), str::to_uppercase)
        );
    }

    #[test]
    fn a_consent_acceptance_control_is_never_offered_in_place_of_the_target() {
        let accept = cover("button", Some("Accept all"));
        assert_eq!(None, purpose(&accept));
    }

    #[test]
    fn blind_cover_notice_drops_custom_tag_names_and_does_not_recommend_look() {
        let custom = cover("x-capture-canary", Some("secret"));
        assert_eq!(
            "@e2 is covered by element; run betake capture end before inspecting the page",
            blind_cover_notice("@e2", &custom)
        );
        let dialog = Cover {
            escapable: true,
            ..cover("dialog", Some("secret"))
        };
        assert_eq!(
            "@e2 is covered by dialog; try closing it with: betake press Escape",
            blind_cover_notice("@e2", &dialog)
        );
    }
}
