use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use betake_adapter_protocol::{Json, JsonObject, ops};
use betake_core::navigation::UNBOUND_ENGINE_TIMEOUT_MS;
use betake_core::{Deadline, Monotonic, Span, TabId};
use betake_observation::{
    ControlMark, DescribedElement, ElementTarget, Escape, Scope, casefold, frames_show_text,
    is_alnum, json_quoted, normalize_rendered_text, render_page_text, rendered_controls,
    split_join,
};
use betake_page_data::page_content::{
    PageText, page_text, quiet_ms, shows_main_text, shows_only_frames,
};
use betake_protocol::{JsonString, Object, Value};
use betake_registry::{ArgumentName, Operation};

use crate::adapter_client::EngineLink;
use crate::broker::Broker;
use crate::convert::{engine_tab, engine_target, engine_targets, rendered};
use crate::engine::{EngineFailure, call};
use crate::failure::RequestFailure;
use crate::json::text;
use crate::modals::Dismissal;
use crate::observation::{At, invocation, milliseconds, observed};
use crate::trace::{Running, Trace};
use crate::workspace::TabLoad;

const READ_REF_LIMIT: usize = 100;
const MAIN_TEXT_NODE_LIMIT: i64 = 20_000;
const MAIN_TEXT_WAIT_MS: u64 = 4_000;
const MAIN_TEXT_IDLE_MS: u64 = 1_000;
const MAIN_TEXT_DEADLINE_RESERVE_MS: u64 = 5_000;
const MAIN_TEXT_PROBE_MS: u64 = 150;
const MAIN_TEXT_SLICE_MS: u64 = 250;
const MAIN_TEXT_RETRY_MS: u64 = 100;
const SETTLE_QUIET_MS: u64 = 150;
const SETTLE_TIMEOUT_MS: u64 = 2_000;

const FIELD_ROLES: [&str; 9] = [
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

const MAIN_TEXT_SCRIPT: &str = r#"
async ({ limit, waitMs }) => {
  const CHROME = '[role="banner"], [role="navigation"], [role="contentinfo"], '
    + '[role="dialog"], [role="alertdialog"], nav, dialog';
  const SECTIONING = 'article, aside, main, nav, section, [role="main"], [role="article"]';
  const SKIPPED = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE']);
  const outer = (element) => element.parentElement
    || (element.parentNode instanceof ShadowRoot ? element.parentNode.host : null);
  const own = (element) => element.matches(CHROME)
    || ((element.localName === 'header' || element.localName === 'footer')
      && !outer(element)?.closest(SECTIONING));
  const known = new Map();
  const inChrome = (element) => {
    if (!element || element === document.body) return false;
    if (!known.has(element)) known.set(element, own(element) || inChrome(outer(element)));
    return known.get(element);
  };
  const shown = (element) => element.checkVisibility({ visibilityProperty: true });
  const measure = () => {
    known.clear();
    let text = 0;
    let main = 0;
    let frames = 0;
    let seen = 0;
    const roots = document.body ? [document.body] : [];
    while (roots.length && seen < limit) {
      const walker = document.createTreeWalker(
        roots.pop(), NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT,
      );
      for (let node = walker.nextNode(); node && seen < limit; node = walker.nextNode()) {
        seen += 1;
        if (node.nodeType === Node.ELEMENT_NODE) {
          if (node.shadowRoot) roots.push(node.shadowRoot);
          if (node.localName === 'iframe' && shown(node) && !inChrome(node)) frames += 1;
          continue;
        }
        const parent = node.parentElement;
        const length = node.data.trim().length;
        if (!parent || !length || SKIPPED.has(parent.tagName) || !shown(parent)) continue;
        text += length;
        if (!inChrome(parent)) main += length;
      }
    }
    return { text, main, frames, complete: seen < limit };
  };
  const target = (node) => (node.nodeType === Node.ELEMENT_NODE ? node : node.parentElement);
  let changed = false;
  let measured = measure();
  if (measured.main === 0 && measured.complete && waitMs > 0) {
    const observer = new MutationObserver((records) => {
      known.clear();
      changed ||= records.some((record) => !inChrome(target(record.target)));
    });
    observer.observe(document, {
      subtree: true, childList: true, attributes: true, characterData: true,
    });
    const deadline = Date.now() + waitMs;
    try {
      while (measured.main === 0 && measured.complete && Date.now() < deadline) {
        await new Promise((resolve) => setTimeout(resolve, 100));
        measured = measure();
      }
    } finally {
      observer.disconnect();
    }
  }
  const [navigation] = performance.getEntriesByType('navigation');
  const loadedAt = navigation ? navigation.loadEventEnd : 0;
  return {
    ...measured,
    changed,
    loading: document.readyState !== 'complete',
    loadedMs: loadedAt > 0 ? Math.round(performance.now() - loadedAt) : null,
  };
}
"#;

#[derive(Debug)]
pub(crate) struct PageContent {
    pub text: String,
    pub frames_show_text: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct ShownText {
    pub state: Option<PageText>,
    pub may_arrive: bool,
}

impl ShownText {
    pub fn of(state: Option<PageText>) -> Self {
        Self {
            state,
            may_arrive: state.is_some(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ReadAsk<'a> {
    pub tab: Option<&'a JsonString>,
    pub scope: Option<&'a JsonString>,
    pub full: bool,
}

fn marked_state(state: &str) -> Option<&'static str> {
    match state {
        "checked" => Some("checked"),
        "checked=mixed" => Some("mixed"),
        "disabled" => Some("disabled"),
        _ => None,
    }
}

fn flat(text: &str) -> String {
    split_join(text)
}

fn is_word_char(character: char) -> bool {
    is_alnum(character) || character == '_'
}

fn mentions(text: &str, name: &str) -> bool {
    let needle = casefold(name);
    if needle.is_empty() {
        return true;
    }
    let haystack = casefold(&flat(text));
    for (start, _) in haystack.match_indices(&needle) {
        let before = haystack
            .get(..start)
            .and_then(|prefix| prefix.chars().next_back());
        let after = haystack
            .get(start + needle.len()..)
            .and_then(|suffix| suffix.chars().next());
        if before.is_none_or(|ch| !is_word_char(ch)) && after.is_none_or(|ch| !is_word_char(ch)) {
            return true;
        }
    }
    false
}

fn shows(before: &str, after: &str, name: &str) -> bool {
    let before_lines: Vec<&str> = before.split('\n').collect();
    let tail_start = before_lines.len().saturating_sub(2);
    let mut parts: Vec<&str> = before_lines.get(tail_start..).unwrap_or_default().to_vec();
    parts.push(after.split('\n').next().unwrap_or_default());
    mentions(&parts.join(" "), name)
}

fn quoted(text: &str) -> String {
    json_quoted(text, Escape::Controls)
}

fn media_marker(
    reference: &str,
    element: &DescribedElement,
    control: &ControlMark,
    before: &str,
    after: &str,
) -> String {
    let name = flat(element.descriptor.name.as_deref().unwrap_or_default());
    if mentions(control.shown_text.as_deref().unwrap_or_default(), &name)
        || shows(before, after, &name)
    {
        format!("[{reference}]")
    } else {
        format!("{name} [{reference}]")
    }
}

fn control_marker(
    reference: &str,
    element: &DescribedElement,
    control: &ControlMark,
    before: &str,
    after: &str,
) -> String {
    let role = element.descriptor.role.as_str();
    let mut words = Vec::new();
    words.push(reference.to_owned());
    if FIELD_ROLES.contains(&role) {
        words.push(role.to_owned());
    }
    let name = flat(element.descriptor.name.as_deref().unwrap_or_default());
    let placeholder = flat(control.placeholder.as_deref().unwrap_or_default());
    if !placeholder.is_empty() && (name.is_empty() || casefold(&name) == casefold(&placeholder)) {
        if !shows(before, after, &placeholder) {
            words.push(format!("placeholder {}", quoted(&placeholder)));
        }
    } else if !name.is_empty() && !shows(before, after, &name) {
        words.push(quoted(&name));
    }
    if let Some(value) = control.value.as_deref() {
        if value.is_empty() {
            words.push("empty".to_owned());
        } else {
            words.push(format!("value {}", quoted(value)));
        }
    }
    for state in &element.states {
        if let Some(label) = marked_state(state) {
            words.push(label.to_owned());
        }
    }
    format!("[{}]", words.join(" "))
}

impl Broker {
    async fn measure_main_text(
        &self,
        link: &EngineLink,
        tab: TabId,
        wait_ms: u64,
        deadline: Option<&Deadline>,
    ) -> Result<Value, EngineFailure> {
        let mut argument = JsonObject::new();
        argument.insert("limit", Json::Int(MAIN_TEXT_NODE_LIMIT));
        argument.insert("waitMs", Json::Int(milliseconds(wait_ms)));
        let raw = call(
            link,
            ops::RunPageScript {
                tab_id: engine_tab(tab),
                script: MAIN_TEXT_SCRIPT.to_owned(),
                argument: Json::Object(argument),
            },
            deadline,
        )
        .await?;
        Ok(raw.to_value())
    }

    pub(crate) async fn shown_page_text(
        &self,
        link: &EngineLink,
        tab: TabId,
        content: &PageContent,
        deadline: Option<&Deadline>,
    ) -> Result<ShownText, RequestFailure> {
        if content.text.trim().is_empty() {
            return Ok(ShownText::of(Some(PageText::Empty)));
        }
        match self.measure_main_text(link, tab, 0, deadline).await {
            Ok(measured) => {
                let shown = ShownText::of(page_text(&content.text, &measured));
                let awaits_frame = shows_only_frames(&measured)
                    && !content.frames_show_text
                    && self.loads_main_text(link, tab);
                Ok(ShownText {
                    may_arrive: shown.may_arrive || awaits_frame,
                    ..shown
                })
            }
            Err(EngineFailure::DeadlineExpired) => Err(EngineFailure::DeadlineExpired.into()),
            Err(_) => Ok(ShownText::of(None)),
        }
    }

    fn loads_main_text(&self, link: &EngineLink, tab: TabId) -> bool {
        let now = self.clock.monotonic();
        link.with_mirrors(|mirrors| {
            mirrors.requests_in_flight(&engine_tab(tab), Span::from_millis(MAIN_TEXT_WAIT_MS), now)
        }) > 0
    }

    pub(crate) async fn main_text_arrived(
        &self,
        link: &EngineLink,
        tab: TabId,
        deadline: Option<&Deadline>,
    ) -> Result<bool, RequestFailure> {
        let remaining_ms = deadline.map_or(UNBOUND_ENGINE_TIMEOUT_MS, |deadline| {
            deadline.remaining_ms(self.clock.monotonic())
        });
        let budget_ms =
            MAIN_TEXT_WAIT_MS.min(remaining_ms.saturating_sub(MAIN_TEXT_DEADLINE_RESERVE_MS));
        if budget_ms == 0 {
            return Ok(false);
        }
        let deadline_at = self
            .clock
            .monotonic()
            .saturating_add(Span::from_millis(budget_ms));
        let mut active_at: Option<Monotonic> = None;
        let mut saw_frames = false;
        let mut wait_ms = MAIN_TEXT_PROBE_MS.min(budget_ms);
        loop {
            let measured = match self.measure_main_text(link, tab, wait_ms, deadline).await {
                Ok(measured) => Some(measured),
                Err(EngineFailure::DeadlineExpired) => {
                    return Err(EngineFailure::DeadlineExpired.into());
                }
                Err(_) => {
                    let now = self.clock.monotonic();
                    active_at = Some(now);
                    let retry_at =
                        deadline_at.min(now.saturating_add(Span::from_millis(MAIN_TEXT_RETRY_MS)));
                    self.clock.sleep_until(retry_at).await;
                    None
                }
            };
            if measured.as_ref().is_some_and(shows_only_frames) {
                saw_frames = true;
            }
            let loading = self.loads_main_text(link, tab);
            if measured.as_ref().is_some_and(|measured| {
                shows_main_text(measured) || (shows_only_frames(measured) && !loading)
            }) {
                return Ok(true);
            }
            let now = self.clock.monotonic();
            if let Some(quiet) = measured
                .as_ref()
                .and_then(quiet_ms)
                .and_then(|value| value.as_i64())
                .and_then(|value| u64::try_from(value).ok())
            {
                let candidate = Monotonic::from_micros(
                    now.as_micros().saturating_sub(quiet.saturating_mul(1_000)),
                );
                active_at = Some(active_at.map_or(candidate, |previous| previous.max(candidate)));
            }
            if loading {
                active_at = Some(now);
            }
            let Some(active) = active_at else {
                return Ok(saw_frames);
            };
            let idle_until = active.saturating_add(Span::from_millis(MAIN_TEXT_IDLE_MS));
            let limit = deadline_at.min(idle_until);
            let remain_us = limit.as_micros().saturating_sub(now.as_micros());
            let next_wait = (remain_us / 1_000).min(MAIN_TEXT_SLICE_MS);
            if next_wait == 0 {
                return Ok(saw_frames);
            }
            wait_ms = next_wait;
        }
    }

    async fn read_text(
        &self,
        at: At<'_>,
        tab: TabId,
        target: Option<&ElementTarget>,
    ) -> Result<PageContent, RequestFailure> {
        let surveyed = match self.capture(at, tab, target).await {
            Ok((document, page)) => {
                let scope = if target.is_some() {
                    Scope::Element
                } else {
                    Scope::Page
                };
                Some((document, document.survey(&page, scope)))
            }
            Err(RequestFailure::Engine(EngineFailure::DeadlineExpired)) => {
                return Err(EngineFailure::DeadlineExpired.into());
            }
            Err(_) => None,
        };
        let mut controls: Vec<DescribedElement> = Vec::new();
        let mut media: Vec<DescribedElement> = Vec::new();
        if let Some((_, survey)) = &surveyed {
            for element in survey.elements() {
                if element.target.is_none() {
                    continue;
                }
                if element.descriptor.role.is_interactive() {
                    controls.push(element.clone());
                }
                if element
                    .descriptor
                    .role
                    .may_show_media(element.descriptor.name.as_deref())
                {
                    media.push(element.clone());
                }
            }
        }
        let target_arg = match target {
            Some(target) => Some(engine_target(target).ok_or(EngineFailure::Unexpected)?),
            None => None,
        };
        let Some((document, survey)) =
            surveyed.filter(|_| !controls.is_empty() || !media.is_empty())
        else {
            let plain = call(
                at.link,
                ops::ReadRenderedText {
                    tab_id: engine_tab(tab),
                    target: target_arg,
                    controls: Vec::new(),
                    media: Vec::new(),
                },
                at.deadline().as_ref(),
            )
            .await?;
            let mut plain = plain;
            self.secrets.borrow().mask_rendered(tab, &mut plain);
            let rendered = rendered(plain).ok_or(EngineFailure::Unexpected)?;
            return Ok(PageContent {
                text: normalize_rendered_text(&render_page_text(&rendered, |_, _, _| None)),
                frames_show_text: frames_show_text(&rendered),
            });
        };
        let control_targets: Vec<&ElementTarget> = controls
            .iter()
            .filter_map(|element| element.target.as_ref())
            .collect();
        let media_targets_vec: Vec<&ElementTarget> = media
            .iter()
            .filter_map(|element| element.target.as_ref())
            .collect();
        let raw_rendered = call(
            at.link,
            ops::ReadRenderedText {
                tab_id: engine_tab(tab),
                target: target_arg,
                controls: engine_targets(control_targets).ok_or(EngineFailure::Unexpected)?,
                media: engine_targets(media_targets_vec).ok_or(EngineFailure::Unexpected)?,
            },
            at.deadline().as_ref(),
        )
        .await?;
        let mut raw_rendered = raw_rendered;
        self.secrets.borrow().mask_rendered(tab, &mut raw_rendered);
        let rendered = rendered(raw_rendered).ok_or(EngineFailure::Unexpected)?;

        let mut by_target: HashMap<ElementTarget, DescribedElement> = HashMap::new();
        for element in controls.iter().chain(&media) {
            if let Some(target) = &element.target {
                by_target.insert(target.clone(), element.clone());
            }
        }
        let media_targets: HashSet<ElementTarget> = media
            .iter()
            .filter_map(|element| element.target.clone())
            .collect();

        let marked = rendered_controls(&rendered);
        let mut marked_controls: Vec<&ElementTarget> = Vec::new();
        let mut marked_media: Vec<&ElementTarget> = Vec::new();
        for item in &marked {
            if media_targets.contains(*item) {
                marked_media.push(item);
            } else {
                marked_controls.push(item);
            }
        }
        let kept_controls = marked_controls.len().min(READ_REF_LIMIT);
        let kept_media = marked_media
            .len()
            .min(READ_REF_LIMIT.saturating_sub(kept_controls));
        let mut kept: HashSet<ElementTarget> = HashSet::with_capacity(kept_controls + kept_media);
        for item in marked_controls
            .iter()
            .take(kept_controls)
            .chain(marked_media.iter().take(kept_media))
        {
            kept.insert((*item).clone());
        }
        let shown: Vec<DescribedElement> = marked
            .iter()
            .filter(|item| kept.contains(**item))
            .filter_map(|item| by_target.get(*item).cloned())
            .collect();
        let shown_targets: Vec<ElementTarget> = shown
            .iter()
            .filter_map(|element| element.target.clone())
            .collect();
        let held = self.held(at, document, &shown_targets).await?;
        let refs = self
            .with_refs(at.session, |refs| {
                refs.attach(&survey, &shown, &held, false)
            })
            .map_err(observed)?;
        let mut attached: HashMap<ElementTarget, (String, DescribedElement)> = HashMap::new();
        for (reference, element) in refs.into_iter().zip(shown) {
            if let (Some(reference), Some(target)) = (reference, element.target.clone()) {
                attached.insert(target, (reference.to_string(), element));
            }
        }
        let text =
            normalize_rendered_text(&render_page_text(&rendered, |control, before, after| {
                let (reference, element) = attached.get(&control.target)?;
                if media_targets.contains(&control.target) {
                    Some(media_marker(reference, element, control, before, after))
                } else {
                    Some(control_marker(reference, element, control, before, after))
                }
            }));

        let mut notices = Vec::new();
        let hidden_controls = marked_controls.len().saturating_sub(kept_controls);
        if hidden_controls > 0 {
            notices.push(format!(
                "[{hidden_controls} more controls unmarked: {}]",
                invocation(Operation::PageSnapshot, &[ArgumentName::Interactive])
            ));
        }
        let hidden_media = marked_media.len().saturating_sub(kept_media);
        if hidden_media > 0 {
            notices.push(format!(
                "[{hidden_media} more media unmarked: {}]",
                invocation(Operation::PageSnapshot, &[])
            ));
        }
        Ok(PageContent {
            text: if notices.is_empty() {
                text
            } else if text.is_empty() {
                notices.join("\n")
            } else {
                format!("{text}\n{}", notices.join("\n"))
            },
            frames_show_text: frames_show_text(&rendered),
        })
    }

    pub async fn page_read(
        self: &Rc<Self>,
        at: At<'_>,
        ask: ReadAsk<'_>,
        trace: &mut Trace<Running>,
    ) -> Result<Object, RequestFailure> {
        let shown = self
            .resolve(
                at.session,
                ask.tab,
                TabLoad::Restored,
                at.link,
                at.deadline().as_ref(),
            )
            .await?;
        let spot = crate::modals::Spot {
            session: at.session,
            tab: shown.id,
            link: at.link,
        };
        let modals = self.check_modals(spot, Dismissal::Dismiss, None).await?;
        let mut content = match ask.scope {
            None => self.read_text(at, shown.id, None).await?,
            Some(reference) => {
                self.run_scoped_ref(at, shown.id, reference, |target| async move {
                    self.read_text(at, shown.id, Some(&target)).await
                })
                .await?
            }
        };
        let mut page_text_state = None;
        if ask.scope.is_none() {
            let deadline = at.deadline();
            let shown_text = self
                .shown_page_text(at.link, shown.id, &content, deadline.as_ref())
                .await?;
            page_text_state = shown_text.state;
            if shown_text.may_arrive
                && self
                    .main_text_arrived(at.link, shown.id, deadline.as_ref())
                    .await?
            {
                let remaining = deadline.map_or(UNBOUND_ENGINE_TIMEOUT_MS, |deadline| {
                    deadline.remaining_ms(self.clock.monotonic())
                });
                let _ = call(
                    at.link,
                    ops::Settle {
                        tab_id: engine_tab(shown.id),
                        include_frames: true,
                        quiet_ms: milliseconds(SETTLE_QUIET_MS),
                        timeout_ms: milliseconds(SETTLE_TIMEOUT_MS.min(remaining)),
                    },
                    deadline.as_ref(),
                )
                .await;
                content = self.read_text(at, shown.id, None).await?;
                page_text_state = self
                    .shown_page_text(at.link, shown.id, &content, at.deadline().as_ref())
                    .await?
                    .state;
            }
        }
        self.check_readable(shown.id, at.link, at.deadline().as_ref())
            .await?;
        let mut extra = self.modal_notice(spot, &modals).await?;
        if let Some(state) = page_text_state {
            extra.insert("page_text", text(state.as_str()));
        }
        let selected: &[ArgumentName] = if ask.scope.is_some() {
            &[ArgumentName::Ref]
        } else {
            &[]
        };
        self.bounded_content(
            trace,
            Operation::PageRead,
            selected,
            &content.text,
            extra,
            ask.full,
        )
    }
}

#[cfg(test)]
mod tests {
    use betake_core::Command;
    use serde_json::{Value, json};

    use super::mentions;
    use crate::workspace::tests::{Scripted, ask, created, scenario, session, succeeded, text};

    fn read_script(name: &str, replies: Vec<Value>) -> Scripted {
        let mut all = vec![
            json!({"operation": "start", "result": null}),
            created("tab-1"),
        ];
        all.extend(replies);
        all.push(json!({"operation": "stop", "result": null}));
        Scripted::able(
            name,
            &["core", "observe", "page_script"],
            &Value::Array(all),
        )
    }

    #[test]
    fn mentions_matches_whole_words_case_insensitively() {
        assert!(mentions("Sign In to continue", "sign in"));
        assert!(!mentions("Signing in now", "sign"));
        assert!(mentions("Click (Save) now", "save"));
    }

    #[test]
    fn page_read_inlines_control_and_media_refs_and_reports_chrome_only_pages() {
        let snapshot = json!({
            "url": "https://example.com/",
            "document": {
                "entries": [
                    {
                        "kind": "node",
                        "depth": 0,
                        "role": "textbox",
                        "name": "Email",
                        "states": [],
                        "target": "t-email",
                        "interactive": true
                    },
                    {
                        "kind": "node",
                        "depth": 0,
                        "role": "button",
                        "name": "Submit",
                        "states": ["disabled"],
                        "target": "t-submit",
                        "interactive": true
                    },
                    {
                        "kind": "node",
                        "depth": 0,
                        "role": "img",
                        "name": "Hero chart",
                        "states": [],
                        "target": "t-img",
                        "interactive": false
                    }
                ]
            }
        });
        let rendered = json!({
            "parts": [
                {"kind": "text", "text": "Email "},
                {"kind": "control", "target": "t-email", "value": "", "placeholder": "you@example.com", "shown_text": null},
                {"kind": "text", "text": "\nSubmit "},
                {"kind": "control", "target": "t-submit", "value": null, "placeholder": null, "shown_text": null},
                {"kind": "text", "text": "\n"},
                {"kind": "control", "target": "t-img", "value": null, "placeholder": null, "shown_text": null}
            ]
        });
        let measured = json!({"text": 20, "main": 20, "complete": true, "changed": false, "loading": false, "loadedMs": 500});
        let script = read_script(
            "page-read-inline",
            vec![
                json!({"operation": "inertness", "result": {"dialogs": [], "inert_controls": 0}, "repeat": true}),
                json!({"operation": "capture", "result": snapshot}),
                json!({"operation": "read_rendered_text", "result": rendered}),
                json!({"operation": "run_page_script", "result": measured}),
            ],
        );
        scenario(&script, |broker| async move {
            let s = session("read");
            let read = ask(
                &broker,
                s,
                "r1",
                Command::PageRead {
                    tab: None,
                    scope: None,
                    full: false,
                },
            )
            .await;
            let result = succeeded(&read);
            let content = text(result, "content");
            assert!(content.contains("[@e1 textbox empty]"), "{content}");
            assert!(content.contains("[@e2 disabled]"), "{content}");
            assert!(content.contains("Hero chart [@e3]"), "{content}");
            assert_eq!(None, result.get("page_text"));
        });
    }

    #[test]
    fn page_read_reports_empty_when_page_has_no_text_and_waits_for_main_text() {
        let script = read_script(
            "page-read-empty",
            vec![
                json!({"operation": "inertness", "result": {"dialogs": [], "inert_controls": 0}, "repeat": true}),
                json!({"operation": "capture", "error": {"kind": "viewer_shown"}}),
                json!({"operation": "read_rendered_text", "result": {"parts": []}}),
                json!({"operation": "run_page_script", "result": {"text": 0, "main": 0, "complete": true, "changed": false, "loading": false, "loadedMs": null}}),
            ],
        );
        scenario(&script, |broker| async move {
            let read = ask(
                &broker,
                session("empty"),
                "e1",
                Command::PageRead {
                    tab: None,
                    scope: None,
                    full: false,
                },
            )
            .await;
            let result = succeeded(&read);
            assert_eq!("", text(result, "content"));
            assert_eq!("empty", text(result, "page_text"));
        });
    }

    fn framed(shown: &str) -> Value {
        let parts = if shown.is_empty() {
            json!([])
        } else {
            json!([{"kind": "text", "text": shown}])
        };
        json!({"parts": [{"kind": "frame", "document": {"parts": parts}}]})
    }

    fn network(event: &str) -> Value {
        json!([{"event": format!("network_request_{event}"),
                "data": {"tab_id": "tab-1", "request": "frame"}}])
    }

    fn read_framed(name: &str, mut replies: Vec<Value>, expected: &'static str) -> Vec<String> {
        let mut all = vec![
            json!({"operation": "inertness", "result": {"dialogs": [], "inert_controls": 0}, "repeat": true}),
            json!({"operation": "capture", "error": {"kind": "viewer_shown"}, "repeat": true}),
        ];
        all.append(&mut replies);
        let script = read_script(name, all);
        scenario(&script, move |broker| async move {
            let command = Command::PageRead {
                tab: None,
                scope: None,
                full: false,
            };
            let read = ask(&broker, session("framed"), "f1", command).await;
            let result = succeeded(&read);
            assert_eq!(expected, text(result, "content"));
            assert_eq!(None, result.get("page_text"));
        });
        let waits = ["run_page_script", "settle"];
        script
            .asked()
            .iter()
            .filter_map(|call| call[0].as_str())
            .filter(|operation| waits.contains(operation))
            .map(str::to_owned)
            .collect()
    }

    fn frame_measured(loading: bool) -> Value {
        json!({"text": 0, "main": 0, "frames": 1, "complete": true, "changed": false,
               "loading": loading, "loadedMs": null})
    }

    #[test]
    fn a_read_waits_for_a_frame_whose_request_is_still_in_flight() {
        let waited = read_framed(
            "page-read-frame-loading",
            vec![
                json!({"operation": "read_rendered_text", "result": framed(""), "send": network("started")}),
                json!({"operation": "run_page_script", "result": frame_measured(true)}),
                json!({"operation": "run_page_script", "result": frame_measured(true)}),
                json!({"operation": "run_page_script", "result": frame_measured(false), "send": network("ended")}),
                json!({"operation": "settle", "result": null,
                       "arguments": {"tab_id": "tab-1", "include_frames": true, "quiet_ms": 150, "timeout_ms": 2_000}}),
                json!({"operation": "read_rendered_text", "result": framed("Book a visit")}),
                json!({"operation": "run_page_script", "result": frame_measured(false)}),
            ],
            "[frame 1]\nBook a visit\n[/frame 1]\n",
        );
        assert_eq!(
            waited,
            [
                "run_page_script",
                "run_page_script",
                "run_page_script",
                "settle",
                "run_page_script"
            ]
        );
    }

    #[test]
    fn a_read_does_not_wait_for_a_frame_that_shows_text_or_has_nothing_to_load() {
        for (name, shown, event, expected) in [
            (
                "page-read-frame-shown",
                "Book a visit",
                "started",
                "[frame 1]\nBook a visit\n[/frame 1]\n",
            ),
            (
                "page-read-frame-blank",
                "",
                "ended",
                "[frame 1]\n[/frame 1]\n",
            ),
        ] {
            let waited = read_framed(
                name,
                vec![
                    json!({"operation": "read_rendered_text", "result": framed(shown), "send": network(event)}),
                    json!({"operation": "run_page_script", "result": frame_measured(false)}),
                ],
                expected,
            );
            assert_eq!(waited, ["run_page_script"], "{name}");
        }
    }
}
