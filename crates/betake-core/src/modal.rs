use std::collections::HashMap;
use std::sync::LazyLock;

use betake_observation::{DescribedElement, ElementTarget, Ref, Role, casefold, is_alnum};
use betake_protocol::{Integer, JsonString, Object, Value};
use regex::Regex;

use crate::python::text::{join_words, strip};
use crate::refs::TabSurvey;

pub const DIALOG_ROLES: [&str; 2] = ["alertdialog", "dialog"];
pub const FIELD_ROLES: [&str; 9] = [
    "checkbox",
    "combobox",
    "listbox",
    "radio",
    "searchbox",
    "slider",
    "spinbutton",
    "switch",
    "textbox",
];
pub const CLOSE_ROLES: [&str; 2] = ["button", "link"];
const CONSENT_TOGGLE_ROLES: [&str; 3] = ["checkbox", "switch", "menuitemcheckbox"];
const CONSENT_CONTROL_ROLES: [&str; 5] =
    ["button", "radio", "checkbox", "switch", "menuitemcheckbox"];
const CHOICE_STATES: [&str; 4] = ["checked", "checked=mixed", "pressed", "pressed=mixed"];
const CONSENT_CONTROLS_NEEDED: usize = 2;
const REFUSED: &str = "refused";

const CLOSE_NAME: &str = r"(?:close|dismiss)(?: (?:this )?(?:dialog|modal|popup|pop-up|banner|window|message|notification|overlay))?|no,? thanks|not now|maybe later|fermer(?: (?:la (?:fenêtre|boîte de dialogue|bannière|notification)|le message|la fenêtre modale)| et revenir .+)?|non,? merci|plus tard|pas maintenant|(?:(?:dialog|fenster|hinweis|banner|meldung) )?schlie(?:ß|ss)en|nein,? danke|(?:vielleicht )?später|jetzt nicht|nicht jetzt|cerrar(?: (?:la )?(?:ventana|diálogo|mensaje|aviso|banner))?|no,? gracias|ahora no|(?:quizás )?más tarde|chiudi(?: (?:la )?(?:finestra|finestra di dialogo|messaggio|avviso|banner))?|no,? grazie|non ora|(?:forse )?più tardi|[×✕✖✗xX]";
const CLOSE_WHAT: &str = r"(?:close|dismiss|hide)(?:(?: .+)? (?:ad|alert|announcement|assistant|banner|bar|calendar|chat|dialog|drawer|dropdown|filters|help|menu|message|modal|nav|navigation|notice|notification|overlay|panel|picker|player|popover|popup|pop-up|preview|prompt|search|sheet|sidebar|submenu|suggestions|toast|toolbar|tooltip|tour|video|widget|window))?|(?:fermer|masquer)(?: (?:le |la |les |l['’])(?:aide|alerte|annonce|bandeau|bannière|barre|calendrier|chat|menu|navigation|notification|panneau|publicité|recherche|volet)(?: .+)?)?|(?:cerrar|ocultar)(?: (?:el |la |los |las )?(?:aviso|ayuda|banner|barra|búsqueda|calendario|chat|menú|navegación|notificación|panel)(?: .+)?)?|(?:chiudi|nascondi)(?: (?:il |la |lo |l['’])?(?:avviso|banner|barra|calendario|chat|menu|navigazione|notifica|pannello|ricerca)(?: .+)?)?|(?:.*(?:banner|chat|dialog|fenster|hilfe|hinweis|kalender|leiste|menü|navigation|suche) )?(?:schlie(?:ß|ss)en|ausblenden)";
const CONSENT_WORDS: &str = r"cookie|consent|privacy|gdpr";
const CONSENT_TOPIC: &str = r"cookie|consent|consenso|einwilligung|tracking|tracker|traceur|gdpr|rgpd|dsgvo|privacy|vie privée|datenschutz|privatsphäre|privacidad";
const CONSENT_CONTROL_WORDS: &str =
    r"cookie|consent|consenso|einwilligung|tracking|tracker|traceur|gdpr|rgpd|dsgvo";
const REFUSE_WORD: &str =
    r"(?:reject|decline|refuse|deny|disagree|refuser|ablehnen|rechazar|rifiuta)";
const ACCEPT_VERB: &str = r"(?:accept|agree|allow|accepter|autoriser|akzeptieren|zulassen|erlauben|aceptar|permitir|accetta|consenti)";
const EVERY: &str = r"(?: (?:all|tout|tous|alle|todo|todas|todos|tutto|tutti))";
const COOKIES: &str = r"(?: (?:(?:all |optional |non-essential |additional )?cookies|les cookies|tous les cookies|todas las cookies|tutti i cookie|(?:alle |optionale )?cookies))";
const AND_CLOSE: &str = r"(?: and close| et fermer| und schlie(?:ß|ss)en| y cerrar| e chiudi)";
const DATA_PROCESSING: &str = r"(?: to)?(?: (?:our|notre|unsere|unserer|nuestro|il nostro))? (?:data processing|traitement des données|datenverarbeitung|tratamiento de (?:los )?datos|trattamento dei dati)";
const PREFERENCES_NAME: &str = r"(?:(?:manage|customi[sz]e|change|adjust)(?: (?:my|your))? )?(?:(?:cookie|consent|privacy) )?(?:preferences|settings|choices|options)|more options|plus d'options|personnaliser|paramétrer|paramètres|gérer (?:mes|les|vos) (?:choix|préférences|options)|einstellungen|anpassen|mehr optionen|configurar|personalizar|más opciones|personalizza|gestisci (?:le )?(?:preferenze|opzioni)|più opzioni";
const OFF_CHOICE_REST: &str = r"|no|non|nein|off|aus|désactivé|deaktiviert|desactivado|disattivato";
const ACCEPT_WORDS: &str = r"(?:accept|akzept|acept|accett|agree|allow|autoris|zustimm|erlaub|zulass|einverstanden|consenti|d'accord|de acuerdo|d'accordo)";
const ACCEPT_NEGATIONS: [&str; 3] = ["sans ", "without ", "senza "];
const SAVE_NAME: &str = r"save(?: (?:my |your )?(?:choices|preferences|settings|selection))?(?: (?:and|&) (?:close|exit|continue))?|confirm (?:my |your )?(?:choices|preferences|selection)(?: (?:and|&) close)?|enregistrer(?: (?:vos|mes|les) (?:préférences|choix|paramètres))?(?: et (?:fermer|quitter|continuer))?|(?:valider|confirmer) (?:vos |mes |les |la )?(?:choix|préférences|sélection|paramètres)(?: et fermer)?|(?:(?:auswahl|einstellungen|präferenzen) )?speichern(?: und schlie(?:ß|ss)en)?|auswahl bestätigen|guardar(?: (?:mis |las |la )?(?:preferencias|configuración|selección))?(?: y (?:cerrar|salir))?|confirmar (?:mis |las |la )?(?:preferencias|selección)|salva(?: (?:le )?(?:preferenze|impostazioni|scelte))?(?: e (?:chiudi|esci))?|conferma (?:le )?(?:scelte|preferenze|selezione)";

struct Patterns {
    close: Regex,
    close_cover: Regex,
    consent_words: Regex,
    consent_topic: Regex,
    consent_control_words: Regex,
    reject: Regex,
    accept_all: Regex,
    preferences: Regex,
    refuse_verb: Regex,
    purpose_choice: Regex,
    purpose_search: Regex,
    off_choice: Regex,
    accept_words: Regex,
    save: Regex,
}

fn whole(pattern: &str) -> Regex {
    compiled(&format!("^(?:{pattern})$"))
}

fn anywhere(pattern: &str) -> Regex {
    compiled(pattern)
}

#[expect(
    clippy::expect_used,
    reason = "the patterns are constants that the unit tests compile"
)]
fn compiled(pattern: &str) -> Regex {
    Regex::new(&format!("(?i){pattern}")).expect("a modal pattern compiles")
}

static PATTERNS: LazyLock<Patterns> = LazyLock::new(|| {
    let reject = format!(
        "(?:{REFUSE_WORD}|tout refuser|alle ablehnen|rechazar todo|rifiuta tutto){EVERY}?{COOKIES}?{AND_CLOSE}?|{REFUSE_WORD} ?: {REFUSE_WORD}{DATA_PROCESSING}{AND_CLOSE}?|continue without accepting|continuer sans accepter|continua senza accettare|(?:use )?(?:only )?(?:necessary|essential) cookies only|only (?:necessary|essential)(?: cookies)?|nur (?:notwendige|essenzielle|erforderliche)(?: cookies)?"
    );
    let accept_all = format!(
        "{ACCEPT_VERB}{EVERY}{COOKIES}?{AND_CLOSE}?|tout accepter|alle akzeptieren|alle zulassen|alle erlauben|aceptar todo|accetta tutto|{ACCEPT_VERB} ?: {ACCEPT_VERB}{DATA_PROCESSING}{AND_CLOSE}?"
    );
    let purpose = format!("(?P<verb>{REFUSE_WORD}|{ACCEPT_VERB}) (?P<purpose>.+)");
    Patterns {
        close: whole(CLOSE_NAME),
        close_cover: whole(&format!("{CLOSE_NAME}|{CLOSE_WHAT}")),
        consent_words: anywhere(CONSENT_WORDS),
        consent_topic: anywhere(CONSENT_TOPIC),
        consent_control_words: anywhere(CONSENT_CONTROL_WORDS),
        reject: whole(&reject),
        accept_all: whole(&accept_all),
        preferences: whole(PREFERENCES_NAME),
        refuse_verb: whole(REFUSE_WORD),
        purpose_choice: whole(&purpose),
        purpose_search: anywhere(&purpose),
        off_choice: whole(&format!("{REFUSE_WORD}(?: .+)?{OFF_CHOICE_REST}")),
        accept_words: compiled(&format!("^{ACCEPT_WORDS}")),
        save: whole(SAVE_NAME),
    }
});

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModalCover {
    pub inert_controls: i64,
    pub escapable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub reject: Option<DescribedElement>,
    pub options: Vec<DescribedElement>,
    pub accepting: bool,
    pub choices: usize,
    pub save: Option<DescribedElement>,
    pub layers: Vec<Option<ElementTarget>>,
}

impl Refusal {
    pub fn settled(&self) -> bool {
        self.choices > 0 && !self.accepting && self.options.is_empty()
    }

    pub fn actionable(&self) -> bool {
        self.reject.is_some() || !self.options.is_empty() || (self.settled() && self.save.is_some())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Modal {
    pub dialog: DescribedElement,
    pub name: Option<String>,
    pub inert_controls: i64,
    pub close: Option<DescribedElement>,
    pub holds_fields: bool,
    pub escapable: bool,
    pub consent: bool,
    pub survey: TabSurvey,
    pub inside: Vec<DescribedElement>,
    pub challenge_vendor: Option<String>,
    pub refusal: Option<Refusal>,
}

pub type ModalIdentity = (Role, Option<String>);

impl Modal {
    pub fn identity(&self) -> ModalIdentity {
        (self.dialog.descriptor.role.clone(), self.name.clone())
    }

    pub fn offered(&self) -> Option<&DescribedElement> {
        match self
            .refusal
            .as_ref()
            .and_then(|refusal| refusal.reject.as_ref())
        {
            Some(reject) => Some(reject),
            None => self.close.as_ref(),
        }
    }

    fn offers_reject(&self) -> bool {
        self.refusal
            .as_ref()
            .is_some_and(|refusal| refusal.reject.is_some())
    }

    pub fn refusable(&self) -> bool {
        self.refusal
            .as_ref()
            .is_some_and(|refusal| self.challenge_vendor.is_none() && refusal.actionable())
    }

    pub fn dismissible(&self) -> bool {
        !self.holds_fields
            && !self.consent
            && self.challenge_vendor.is_none()
            && (self.close.is_some() || self.escapable)
    }

    pub fn held_targets(&self) -> Vec<ElementTarget> {
        std::iter::once(&self.dialog)
            .chain(&self.inside)
            .filter_map(|element| element.target.clone())
            .collect()
    }
}

fn text(value: &str) -> Value {
    Value::String(JsonString::from(value))
}

fn name_value(name: Option<&str>) -> Value {
    name.map_or(Value::Null, text)
}

pub fn describe_modal(modal: &Modal, close_ref: Option<Ref>) -> Object {
    let mut row = Object::new();
    row.insert("role", text(modal.dialog.descriptor.role.as_str()));
    row.insert("name", name_value(modal.name.as_deref()));
    row.insert("inert", Value::Integer(Integer::from(modal.inert_controls)));
    if let Some(reference) = close_ref {
        let key = if modal.offers_reject() {
            "reject"
        } else {
            "close"
        };
        row.insert(key, text(&reference.to_string()));
    }
    row
}

pub fn describe_dismissed(modal: &Modal) -> Object {
    let mut row = Object::new();
    row.insert("role", text(modal.dialog.descriptor.role.as_str()));
    row.insert("name", name_value(modal.name.as_deref()));
    if modal.refusable() {
        row.insert("consent", text(REFUSED));
    }
    row
}

pub fn is_dialog_role(role: &Role) -> bool {
    DIALOG_ROLES.contains(&role.as_str())
}

fn role_in(element: &DescribedElement, roles: &[&str]) -> bool {
    roles.contains(&element.descriptor.role.as_str())
}

fn normalized(element: &DescribedElement) -> String {
    join_words(element.descriptor.name.as_deref().unwrap_or(""))
}

fn names(element: &DescribedElement, pattern: &Regex) -> bool {
    element.descriptor.name.is_some() && pattern.is_match(&normalized(element))
}

fn ends_with_negation(before: &str) -> bool {
    ACCEPT_NEGATIONS.iter().any(|negation| {
        let wanted: Vec<char> = negation.chars().collect();
        let last: Vec<char> = before.chars().rev().take(wanted.len()).collect();
        last.len() == wanted.len()
            && last
                .iter()
                .rev()
                .zip(&wanted)
                .all(|(seen, wanted)| casefold(&seen.to_string()) == casefold(&wanted.to_string()))
    })
}

fn is_word(character: char) -> bool {
    is_alnum(character) || character == '_'
}

pub fn accepts_text(normalized: &str) -> bool {
    let patterns = &*PATTERNS;
    normalized.char_indices().any(|(index, _)| {
        let (Some(before), Some(after)) = (normalized.get(..index), normalized.get(index..)) else {
            return false;
        };
        before
            .chars()
            .next_back()
            .is_none_or(|previous| !is_word(previous))
            && !ends_with_negation(before)
            && patterns.accept_words.is_match(after)
    })
}

fn accepts(element: &DescribedElement) -> bool {
    accepts_text(&normalized(element))
}

fn on(element: &DescribedElement) -> bool {
    element
        .states
        .iter()
        .any(|state| CHOICE_STATES.contains(&state.as_str()))
}

fn off(element: &DescribedElement) -> bool {
    element.descriptor.role.as_str() == "radio"
        && names(element, &PATTERNS.off_choice)
        && !accepts(element)
}

fn named_controls(elements: &[DescribedElement]) -> Vec<&DescribedElement> {
    elements
        .iter()
        .filter(|element| element.descriptor.name.is_some())
        .collect()
}

fn consent_controls(controls: &[&DescribedElement]) -> usize {
    let patterns = &*PATTERNS;
    controls
        .iter()
        .filter(|element| {
            role_in(element, &CONSENT_CONTROL_ROLES)
                && (element
                    .descriptor
                    .name
                    .as_deref()
                    .is_some_and(|name| patterns.consent_control_words.is_match(name))
                    || names(element, &patterns.reject)
                    || names(element, &patterns.accept_all)
                    || names(element, &patterns.preferences)
                    || (element.descriptor.role.as_str() != "button"
                        && element.descriptor.name.is_some()
                        && patterns.purpose_choice.is_match(&normalized(element))))
        })
        .count()
}

fn topical(dialog: &DescribedElement, controls: &[&DescribedElement]) -> bool {
    let heading = controls
        .iter()
        .find(|element| element.descriptor.role.as_str() == "heading")
        .and_then(|element| element.descriptor.name.as_deref());
    [dialog.descriptor.name.as_deref(), heading]
        .into_iter()
        .flatten()
        .any(|text| PATTERNS.consent_topic.is_match(text))
}

struct Choice {
    refuses: bool,
    purpose: String,
}

fn purpose_choice(element: &DescribedElement) -> Option<Choice> {
    let normalized = normalized(element);
    let captures = PATTERNS.purpose_choice.captures(&normalized)?;
    let verb = captures.name("verb")?.as_str();
    Some(Choice {
        refuses: PATTERNS.refuse_verb.is_match(verb),
        purpose: casefold(captures.name("purpose")?.as_str()),
    })
}

fn refuse_options(choices: &[&DescribedElement]) -> Vec<DescribedElement> {
    let radios: Vec<(&DescribedElement, Choice)> = choices
        .iter()
        .filter(|element| element.descriptor.role.as_str() == "radio")
        .filter_map(|element| purpose_choice(element).map(|choice| (*element, choice)))
        .collect();
    let mut sides: HashMap<&str, (bool, bool)> = HashMap::new();
    for (_, choice) in &radios {
        let side = sides.entry(choice.purpose.as_str()).or_default();
        if choice.refuses {
            side.0 = true;
        } else {
            side.1 = true;
        }
    }
    radios
        .iter()
        .filter(|(element, choice)| {
            choice.refuses
                && sides.get(choice.purpose.as_str()) == Some(&(true, true))
                && !element.states.iter().any(|state| state == "checked")
                && !accepts(element)
        })
        .map(|(element, _)| (*element).clone())
        .collect()
}

pub fn refusal(layers: &[(&DescribedElement, &[DescribedElement])]) -> Option<Refusal> {
    let patterns = &*PATTERNS;
    let surveyed: Vec<(&DescribedElement, Vec<&DescribedElement>)> = layers
        .iter()
        .map(|(dialog, inside)| (*dialog, named_controls(inside)))
        .collect();
    let consenting: Vec<&(&DescribedElement, Vec<&DescribedElement>)> = surveyed
        .iter()
        .filter(|(_, controls)| consent_controls(controls) >= CONSENT_CONTROLS_NEEDED)
        .collect();
    let last_dialog = layers.last().map(|(dialog, _)| *dialog)?;
    let consenting_last = consenting.last().map(|(dialog, _)| *dialog)?;
    if !std::ptr::eq(consenting_last, last_dialog)
        || !consenting
            .iter()
            .any(|(dialog, controls)| topical(dialog, controls))
    {
        return None;
    }
    let controls: Vec<&DescribedElement> = consenting
        .iter()
        .flat_map(|(_, inside)| inside.iter().copied())
        .filter(|element| !is_dialog_role(&element.descriptor.role))
        .collect();
    let typed_field = |element: &&DescribedElement| {
        role_in(element, &FIELD_ROLES)
            && !role_in(element, &["radio"])
            && !role_in(element, &CONSENT_TOGGLE_ROLES)
    };
    if controls.iter().any(typed_field) {
        return None;
    }
    let actionable: Vec<&DescribedElement> = controls
        .iter()
        .copied()
        .filter(|element| element.target.is_some())
        .collect();
    let rejects: Vec<&DescribedElement> = actionable
        .iter()
        .copied()
        .filter(|element| {
            role_in(element, &CLOSE_ROLES) && names(element, &patterns.reject) && !accepts(element)
        })
        .collect();
    let choices: Vec<&DescribedElement> = actionable
        .iter()
        .copied()
        .filter(|element| {
            !element.states.iter().any(|state| state == "disabled")
                && (role_in(element, &["radio"])
                    || role_in(element, &CONSENT_TOGGLE_ROLES)
                    || element
                        .states
                        .iter()
                        .any(|state| state.starts_with("pressed")))
        })
        .collect();
    let saves: Vec<&DescribedElement> = actionable
        .iter()
        .copied()
        .filter(|element| {
            element.descriptor.role.as_str() == "button"
                && names(element, &patterns.save)
                && !accepts(element)
        })
        .collect();
    Some(Refusal {
        reject: match rejects.as_slice() {
            [only] => Some((*only).clone()),
            _ => None,
        },
        options: refuse_options(&choices),
        accepting: choices.iter().any(|element| on(element) && !off(element)),
        choices: choices.len(),
        save: match saves.as_slice() {
            [only] => Some((*only).clone()),
            _ => None,
        },
        layers: layers
            .iter()
            .map(|(dialog, _)| dialog.target.clone())
            .collect(),
    })
}

fn close_control<'a>(
    controls: impl Iterator<Item = &'a DescribedElement>,
    named: &Regex,
) -> Option<&'a DescribedElement> {
    controls
        .filter(|element| {
            element.target.is_some()
                && role_in(element, &CLOSE_ROLES)
                && element
                    .descriptor
                    .name
                    .as_deref()
                    .is_some_and(|name| named.is_match(strip(name)))
        })
        .min_by_key(|element| {
            CLOSE_ROLES
                .iter()
                .position(|role| *role == element.descriptor.role.as_str())
        })
}

pub fn cover_close(controls: &[DescribedElement]) -> Option<&DescribedElement> {
    close_control(controls.iter(), &PATTERNS.close_cover)
}

pub struct Inside<'a> {
    pub elements: &'a [DescribedElement],
    pub frame_urls: &'a [String],
}

pub fn classify(
    dialog: &DescribedElement,
    cover: ModalCover,
    inside: &Inside<'_>,
    survey: &TabSurvey,
    challenge_vendor: impl Fn(&str) -> Option<String>,
) -> Modal {
    let patterns = &*PATTERNS;
    let controls: Vec<&DescribedElement> = inside
        .elements
        .iter()
        .filter(|element| !is_dialog_role(&element.descriptor.role))
        .collect();
    let heading = controls
        .iter()
        .find(|element| {
            element.descriptor.role.as_str() == "heading"
                && element
                    .descriptor
                    .name
                    .as_deref()
                    .is_some_and(|name| !name.is_empty())
        })
        .and_then(|element| element.descriptor.name.clone());
    let name = dialog
        .descriptor
        .name
        .clone()
        .filter(|name| !name.is_empty())
        .or(heading);
    let close = close_control(controls.iter().copied(), &patterns.close).cloned();
    let consent = std::iter::once(name.as_deref())
        .chain(
            controls
                .iter()
                .map(|element| element.descriptor.name.as_deref()),
        )
        .flatten()
        .any(|text| patterns.consent_words.is_match(text));
    Modal {
        dialog: dialog.clone(),
        name,
        inert_controls: cover.inert_controls,
        close,
        holds_fields: controls
            .iter()
            .any(|element| role_in(element, &FIELD_ROLES)),
        escapable: cover.escapable,
        consent,
        survey: survey.clone(),
        inside: inside.elements.to_vec(),
        challenge_vendor: inside
            .frame_urls
            .iter()
            .find_map(|url| challenge_vendor(url)),
        refusal: None,
    }
}

pub fn searches_purpose(text: &str) -> bool {
    PATTERNS.purpose_search.is_match(text)
}

#[cfg(test)]
mod tests {
    use betake_observation::{DescribedElement, ElementDescriptor, ElementTarget, Role};

    use super::{PATTERNS, accepts_text, refusal};

    fn element(role: &str, name: &str, target: Option<&str>) -> DescribedElement {
        DescribedElement {
            descriptor: ElementDescriptor {
                role: Role::new(role).expect("a role"),
                name: Some(name.to_owned()),
                path: None,
                unique: true,
            },
            target: target.map(|target| ElementTarget::new(target).expect("a target")),
            reportable: true,
            states: Vec::new(),
        }
    }

    #[test]
    fn every_pattern_compiles_and_close_names_match_whole_in_any_case() {
        let patterns = &*PATTERNS;
        assert!(patterns.close.is_match("Close dialog"));
        assert!(patterns.close.is_match("SCHLIESSEN"));
        assert!(patterns.close.is_match("×"));
        assert!(!patterns.close.is_match("Close the deal"));
        assert!(patterns.reject.is_match("Reject all cookies"));
        assert!(patterns.accept_all.is_match("Accept all"));
        assert!(patterns.save.is_match("Save my choices and close"));
        assert!(super::searches_purpose("reject analytics"));
    }

    #[test]
    fn a_name_closes_a_cover_only_when_it_ends_in_what_covers() {
        let closes =
            |name: &str| super::cover_close(&[element("button", name, Some("c"))]).is_some();
        for name in [
            "Close",
            "Hide",
            "Close menu",
            "Close account menu",
            "Hide support chat",
            "Dismiss cookie banner",
            "Fermer le menu principal",
            "Masquer l'aide",
            "Ocultar la barra lateral",
            "Chiudi il pannello",
            "Navigationsmenü schließen",
            "Cookie-Banner ausblenden",
        ] {
            assert!(closes(name), "{name}");
        }
        for name in [
            "Close account",
            "Close the deal",
            "Close position",
            "Hide my profile",
            "Fermer le compte",
            "Cerrar sesión",
            "Chiudi il conto",
            "Konto schließen",
            "Enclose menu",
        ] {
            assert!(!closes(name), "{name}");
        }
    }

    #[test]
    fn an_accept_word_after_without_does_not_accept() {
        assert!(accepts_text("Accept all"));
        assert!(accepts_text("I agree"));
        assert!(!accepts_text("Continue without accepting"));
        assert!(!accepts_text("continuer SANS accepter"));
        assert!(!accepts_text("unacceptable"));
    }

    #[test]
    fn a_consent_dialog_offers_its_single_reject_button() {
        let dialog = element("dialog", "We value your privacy", Some("d"));
        let inside = vec![
            element("button", "Accept all", Some("a")),
            element("button", "Reject all", Some("r")),
            element("button", "Manage preferences", Some("m")),
        ];
        let found = refusal(&[(&dialog, &inside)]).expect("a refusal");
        assert_eq!(
            Some("Reject all"),
            found
                .reject
                .as_ref()
                .and_then(|reject| reject.descriptor.name.as_deref())
        );
        assert!(found.actionable());
        let off_topic = element("dialog", "Newsletter", Some("n"));
        assert_eq!(None, refusal(&[(&off_topic, &inside)]));
    }
}
