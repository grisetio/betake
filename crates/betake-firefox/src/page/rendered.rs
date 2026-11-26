use betake_adapter_protocol::ElementTarget;
use betake_adapter_protocol::types::{
    AdapterError, AttributeInspection, AttributeMissing, ChildFrame, ControlMark,
    ElementInspection, ElementInspectionKind, ErrorCode, ObservationFailure, RenderedPart,
    RenderedText, TextChunk, TextInspection, ValueInspection,
};

use super::fault::{Fault, Step, detached, observation, page_failure, refused};
use super::frames::Frames;
use super::reply::{field, int, list, mapping, optional_text, text};
use super::run::Lists;
use super::target::{TOP_FRAME, Target, Tokens, scoped};
use super::viewer::viewer_text;
use super::waits::WAIT_POLL_MS;
use super::{HARD_OUTPUT_BYTES, Host, Page};
use crate::scripts::{
    ATTRIBUTE_SCRIPT, INPUT_TYPE_SCRIPT, LINK_URL_SCRIPT, RENDERED_BODY_SOURCE,
    RENDERED_ELEMENT_SOURCE, VALUE_SCRIPT,
};
use crate::wire::command::Command;
use crate::wire::json::Json;

pub const PAGE_TEXT_FAILURE_DETAIL: &str = "rendered page text could not be read";
pub const VIEWER_LOADING_DETAIL: &str =
    "the PDF is still loading in the tab; run the command again once it has loaded";
const INVALID_INSPECTION: &str = "the browser returned an invalid element inspection";

enum Piece {
    Part(RenderedPart),
    Frame(Option<i64>),
}

struct Read {
    pieces: Vec<Piece>,
    entered: usize,
    documents: Vec<Option<usize>>,
}

pub(crate) fn scoped_all(tokens: &[ElementTarget]) -> Step<Vec<Target>> {
    tokens
        .iter()
        .map(|token| scoped(token).ok_or_else(detached))
        .collect()
}

fn input_type(value: &Json) -> Step<Option<String>> {
    optional_text(value)
        .map(|found| found.map(str::to_owned))
        .map_err(|()| refused(ErrorCode::ObservationFailed, INVALID_INSPECTION))
}

fn payload(value: &Json) -> Step<(Option<String>, &Json)> {
    let payload =
        mapping(value).ok_or_else(|| refused(ErrorCode::ObservationFailed, INVALID_INSPECTION))?;
    Ok((input_type(field(payload, "type"))?, field(payload, "value")))
}

impl<H: Host> Page<'_, H> {
    pub(crate) async fn element_failure(
        &mut self,
        fault: Fault,
        target: Option<&Target>,
        detail: &str,
    ) -> Fault {
        if fault.passes() {
            return fault;
        }
        let Some(target) = target else {
            return page_failure(detail);
        };
        if fault == Fault::Stale {
            return detached();
        }
        match self.connected(target).await {
            Ok(false) => detached(),
            Ok(true) => page_failure(detail),
            Err(other) => other,
        }
    }

    pub(crate) async fn viewer_rendered(&mut self, wait_ms: u64) -> Step<Option<RenderedText>> {
        let reply = self
            .call(Command::ViewerText {
                tab: self.tab.clone(),
                wait_ms,
                max_chars: u64::try_from(HARD_OUTPUT_BYTES).unwrap_or(u64::MAX),
            })
            .await?;
        Ok(viewer_text(&reply)?.map(|text| RenderedText {
            parts: vec![RenderedPart::Text(TextChunk { text })],
        }))
    }

    async fn rendered_frame(
        &mut self,
        frame: i64,
        root: Option<&Target>,
        controls: &[Target],
        media: &[Target],
        tokens: &mut Tokens,
    ) -> Step<Option<Vec<Piece>>> {
        let mut scoped_controls: Vec<&Target> = controls
            .iter()
            .filter(|control| control.frame() == frame)
            .collect();
        let mut scoped_media: Vec<&Target> =
            media.iter().filter(|item| item.frame() == frame).collect();
        let source = if root.is_none() {
            RENDERED_BODY_SOURCE
        } else {
            RENDERED_ELEMENT_SOURCE
        };
        let arg = |controls: &[&Target], media: &[&Target]| {
            Lists {
                names: vec![("controls", controls.to_vec()), ("media", media.to_vec())],
                options: Vec::new(),
            }
            .whole()
        };
        let found = match self
            .run(frame, source, arg(&scoped_controls, &scoped_media), root)
            .await
        {
            Ok(found) => found,
            Err(Fault::Stale) => {
                if let Some(root) = root
                    && !self.connected(root).await?
                {
                    return Err(Fault::Stale);
                }
                let alive_controls = self.live(frame, &scoped_controls).await?;
                let alive_media = self.live(frame, &scoped_media).await?;
                scoped_controls = kept(&scoped_controls, &alive_controls);
                scoped_media = kept(&scoped_media, &alive_media);
                self.run(frame, source, arg(&scoped_controls, &scoped_media), root)
                    .await?
            }
            Err(other) => return Err(other),
        };
        if found == Json::Null {
            return Ok(None);
        }
        let payload = mapping(&found).ok_or(Fault::Malformed)?;
        let (Some(frame_ids), Some(raw_parts)) = (
            list(field(payload, "frames")),
            list(field(payload, "parts")),
        ) else {
            return Err(Fault::Malformed);
        };
        let marked: Vec<&Target> = scoped_controls
            .iter()
            .chain(&scoped_media)
            .copied()
            .collect();
        let mut parts = Vec::with_capacity(raw_parts.len());
        for raw in raw_parts {
            let part = mapping(raw).ok_or(Fault::Malformed)?;
            if let Some(text) = text(field(part, "text")) {
                parts.push(Piece::Part(RenderedPart::Text(TextChunk {
                    text: text.to_owned(),
                })));
                continue;
            }
            let control = field(part, "control");
            if *control != Json::Null {
                let target = int(control)
                    .and_then(|index| usize::try_from(index).ok())
                    .and_then(|index| marked.get(index))
                    .ok_or(Fault::Malformed)?;
                let owned = |key: &str| {
                    optional_text(field(part, key))
                        .map(|found| found.map(str::to_owned))
                        .map_err(|()| Fault::Malformed)
                };
                parts.push(Piece::Part(RenderedPart::Control(ControlMark {
                    target: tokens.token(target)?,
                    value: owned("value")?,
                    placeholder: owned("placeholder")?,
                    shown_text: owned("shown")?,
                })));
                continue;
            }
            let index = int(field(part, "frame")).ok_or(Fault::Malformed)?;
            let child = usize::try_from(index)
                .ok()
                .and_then(|index| frame_ids.get(index))
                .and_then(int);
            parts.push(Piece::Frame(child));
        }
        Ok(Some(parts))
    }

    async fn rendered_child(
        &mut self,
        frame: i64,
        controls: &[Target],
        media: &[Target],
        tokens: &mut Tokens,
    ) -> Step<Option<Vec<Piece>>> {
        let deadline = self
            .host
            .now_ms()
            .saturating_add(super::snapshot::FRAME_READY_MS);
        loop {
            let rendered = match self
                .rendered_frame(frame, None, controls, media, tokens)
                .await
            {
                Ok(rendered) => rendered,
                Err(fault) if fault.in_page() => return Ok(None),
                Err(other) => return Err(other),
            };
            if rendered.is_some() || self.host.now_ms() >= deadline {
                return Ok(rendered);
            }
            self.host.pause(WAIT_POLL_MS).await;
        }
    }

    pub(crate) async fn rendered(
        &mut self,
        frame: i64,
        root: Option<&Target>,
        controls: &[Target],
        media: &[Target],
        tokens: &mut Tokens,
    ) -> Step<Option<RenderedText>> {
        let Some(pieces) = self
            .rendered_frame(frame, root, controls, media, tokens)
            .await?
        else {
            return Ok(None);
        };
        let mut frames = Frames::from(frame);
        let mut read = vec![Read {
            pieces,
            entered: 0,
            documents: Vec::new(),
        }];
        let mut pending = vec![(0, 0)];
        while let Some((at, from)) = pending.pop() {
            let Some(current) = read.get(at) else {
                continue;
            };
            let Some((position, child)) =
                current
                    .pieces
                    .iter()
                    .enumerate()
                    .skip(from)
                    .find_map(|(position, piece)| match piece {
                        Piece::Frame(child) => Some((position, *child)),
                        Piece::Part(_) => None,
                    })
            else {
                continue;
            };
            pending.push((at, position + 1));
            let entered =
                child.and_then(|child| Some((child, frames.enter(current.entered, child)?)));
            let document = match entered {
                Some((child, entered)) => self
                    .rendered_child(child, controls, media, tokens)
                    .await?
                    .map(|pieces| (pieces, entered)),
                None => None,
            };
            let document = document.map(|(pieces, entered)| {
                read.push(Read {
                    pieces,
                    entered,
                    documents: Vec::new(),
                });
                pending.push((read.len() - 1, 0));
                read.len() - 1
            });
            if let Some(current) = read.get_mut(at) {
                current.documents.push(document);
            }
        }
        let mut written: Vec<Option<RenderedText>> = Vec::with_capacity(read.len());
        written.resize_with(read.len(), || None);
        for (at, current) in read.into_iter().enumerate().rev() {
            let mut documents = current.documents.into_iter();
            let parts = current
                .pieces
                .into_iter()
                .map(|piece| match piece {
                    Piece::Part(part) => part,
                    Piece::Frame(_) => RenderedPart::Frame(ChildFrame {
                        document: documents
                            .next()
                            .flatten()
                            .and_then(|child| written.get_mut(child).and_then(Option::take)),
                    }),
                })
                .collect();
            if let Some(slot) = written.get_mut(at) {
                *slot = Some(RenderedText { parts });
            }
        }
        Ok(written.into_iter().next().flatten())
    }

    pub(crate) async fn rendered_root(
        &mut self,
        root: &Target,
        controls: &[Target],
        media: &[Target],
    ) -> Step<RenderedText> {
        self.rendered(
            root.frame(),
            Some(root),
            controls,
            media,
            &mut Tokens::output(),
        )
        .await?
        .ok_or(Fault::Malformed)
    }

    pub async fn read_rendered_text(
        &mut self,
        target: Option<&ElementTarget>,
        controls: &[ElementTarget],
        media: &[ElementTarget],
    ) -> Result<RenderedText, AdapterError> {
        self.rendered_text(target, controls, media)
            .await
            .map_err(Fault::into_error)
    }

    async fn rendered_text(
        &mut self,
        target: Option<&ElementTarget>,
        controls: &[ElementTarget],
        media: &[ElementTarget],
    ) -> Step<RenderedText> {
        let controls = scoped_all(controls)?;
        let media = scoped_all(media)?;
        if let Some(token) = target {
            let root = scoped(token).ok_or_else(detached)?;
            return match self.rendered_root(&root, &controls, &media).await {
                Ok(rendered) => Ok(rendered),
                Err(fault) => Err(self
                    .element_failure(
                        fault,
                        Some(&root),
                        "rendered element text could not be read",
                    )
                    .await),
            };
        }
        let deadline = self
            .host
            .now_ms()
            .saturating_add(self.host.engine_timeout_ms());
        let mut tokens = Tokens::output();
        loop {
            match self
                .rendered(TOP_FRAME, None, &controls, &media, &mut tokens)
                .await
            {
                Ok(Some(rendered)) => return Ok(rendered),
                Ok(None) => {}
                Err(Fault::Viewer) => {
                    let wait_ms = self.host.engine_timeout_ms() / 2;
                    return self
                        .viewer_rendered(wait_ms)
                        .await?
                        .ok_or_else(|| refused(ErrorCode::WaitTimeout, VIEWER_LOADING_DETAIL));
                }
                Err(fault) => {
                    return Err(self
                        .element_failure(fault, None, PAGE_TEXT_FAILURE_DETAIL)
                        .await);
                }
            }
            if self.host.now_ms() >= deadline {
                return Err(page_failure(PAGE_TEXT_FAILURE_DETAIL));
            }
            self.host.pause(WAIT_POLL_MS).await;
        }
    }

    pub async fn inspect_element(
        &mut self,
        target: &ElementTarget,
        kind: ElementInspectionKind,
        attribute_name: Option<&str>,
    ) -> Result<ElementInspection, AdapterError> {
        let element = scoped(target)
            .ok_or_else(detached)
            .map_err(Fault::into_error)?;
        if kind == ElementInspectionKind::Attribute && attribute_name.is_none() {
            return Err(Fault::Malformed.into_error());
        }
        match self.inspected(&element, kind, attribute_name).await {
            Ok(inspection) => Ok(inspection),
            Err(fault) => Err(self
                .element_failure(fault, Some(&element), "element inspection failed")
                .await
                .into_error()),
        }
    }

    async fn inspected(
        &mut self,
        element: &Target,
        kind: ElementInspectionKind,
        attribute_name: Option<&str>,
    ) -> Step<ElementInspection> {
        let frame = element.frame();
        match (kind, attribute_name) {
            (ElementInspectionKind::Text, _) => {
                let found = self
                    .run(frame, INPUT_TYPE_SCRIPT, Json::Null, Some(element))
                    .await?;
                let input_type = input_type(&found)?;
                Ok(ElementInspection::Text(TextInspection {
                    input_type,
                    rendered_text: self.rendered_root(element, &[], &[]).await?,
                }))
            }
            (ElementInspectionKind::Value, _) => {
                let found = self
                    .run(frame, VALUE_SCRIPT, Json::Null, Some(element))
                    .await?;
                let (input_type, value) = payload(&found)?;
                let value = text(value).ok_or_else(|| {
                    refused(
                        ErrorCode::NotFound,
                        "the observed element has no current value",
                    )
                })?;
                Ok(ElementInspection::Value(ValueInspection {
                    input_type,
                    value: value.to_owned(),
                }))
            }
            (ElementInspectionKind::Attribute, name) => {
                let found = self
                    .run(
                        frame,
                        ATTRIBUTE_SCRIPT,
                        name.map_or(Json::Null, Json::from),
                        Some(element),
                    )
                    .await?;
                let (input_type, value) = payload(&found)?;
                Ok(match text(value) {
                    Some(value) => ElementInspection::Attribute(AttributeInspection {
                        input_type,
                        value: value.to_owned(),
                    }),
                    None => ElementInspection::AttributeMissing(AttributeMissing { input_type }),
                })
            }
        }
    }

    pub async fn resolve_url(
        &mut self,
        target: &ElementTarget,
    ) -> Result<Option<String>, AdapterError> {
        let Some(element) = scoped(target) else {
            return Err(observation(ObservationFailure::MalformedCapture));
        };
        let found = self
            .link_url(&element)
            .await
            .map_err(Fault::observation_error)?;
        optional_text(&found)
            .map(|found| found.map(str::to_owned))
            .map_err(|()| observation(ObservationFailure::AccessibilityCapture))
    }

    async fn link_url(&mut self, element: &Target) -> Step<Json> {
        if !self.connected(element).await? {
            return Err(Fault::Adapter(observation(
                ObservationFailure::TargetDetached,
            )));
        }
        self.run(element.frame(), LINK_URL_SCRIPT, Json::Null, Some(element))
            .await
    }
}

fn kept<'a>(targets: &[&'a Target], alive: &[bool]) -> Vec<&'a Target> {
    targets
        .iter()
        .zip(alive)
        .filter_map(|(target, live)| live.then_some(*target))
        .collect()
}
