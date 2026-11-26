use betake_adapter_protocol::ElementTarget;
use betake_adapter_protocol::types::{AdapterError, ErrorCode, Inertness, ModalCover};

use super::fault::{Fault, Step, refused};
use super::rendered::scoped_all;
use super::reply::{field, int, is_true, list, mapping, text};
use super::run::{Lists, by_frame};
use super::target::{TOP_FRAME, Target, scoped, top_or_null};
use super::{Host, Page};
use crate::scripts::{
    BEHIND_DIALOG_SCRIPT, CONSENT_HANDLER_BUSY_SOURCE, INERTNESS_SCRIPT, NEAR_ANIMATIONS_SCRIPT,
    ROW_TEXT_SCRIPT, SAME_ELEMENTS_SCRIPT,
};
use crate::wire::json::{Json, Object};

pub const INERT_SCAN_LIMIT: u64 = 5000;
pub const ROW_TEXT_SCAN_CHARS: u64 = 120;
const INVALID_DIALOGS: &str = "the browser returned invalid dialogs";
const DIALOGS_UNREAD: &str = "the page's dialogs could not be read";

fn invalid_dialogs() -> Fault {
    refused(ErrorCode::ObservationFailed, INVALID_DIALOGS)
}

fn inertness(value: &Json, dialogs: Option<usize>) -> Step<Inertness> {
    let fields = mapping(value).ok_or_else(invalid_dialogs)?;
    let (Some(covers), Some(inert)) = (list(field(fields, "dialogs")), int(field(fields, "inert")))
    else {
        return Err(invalid_dialogs());
    };
    if dialogs.is_some_and(|dialogs| covers.len() != dialogs) {
        return Err(invalid_dialogs());
    }
    let mut parsed = Vec::with_capacity(covers.len());
    for cover in covers {
        if *cover == Json::Null {
            parsed.push(None);
            continue;
        }
        let cover = mapping(cover).ok_or_else(invalid_dialogs)?;
        let (Some(inert_controls), Some(escapable)) = (
            int(field(cover, "inert")),
            field(cover, "escapable").as_bool(),
        ) else {
            return Err(invalid_dialogs());
        };
        parsed.push(Some(ModalCover {
            inert_controls,
            escapable,
        }));
    }
    Ok(Inertness {
        dialogs: parsed,
        inert_controls: inert,
    })
}

fn scoped_list(tokens: &[ElementTarget]) -> Vec<Option<Target>> {
    tokens.iter().map(scoped).collect()
}

fn chosen<'a>(targets: &'a [Option<Target>], indices: &[usize]) -> Vec<&'a Target> {
    indices
        .iter()
        .filter_map(|index| targets.get(*index).and_then(Option::as_ref))
        .collect()
}

fn picked(indices: &[usize], kept: Option<&Vec<usize>>) -> Vec<usize> {
    kept.map(|kept| {
        kept.iter()
            .filter_map(|index| indices.get(*index).copied())
            .collect()
    })
    .unwrap_or_default()
}

impl<H: Host> Page<'_, H> {
    pub async fn inertness(
        &mut self,
        dialogs: &[ElementTarget],
    ) -> Result<Inertness, AdapterError> {
        let targets = scoped_all(dialogs).map_err(Fault::into_error)?;
        let arg: Json = Object::new()
            .with("dialogs", top_or_null(&targets))
            .with("explicit", !targets.is_empty())
            .with("limit", INERT_SCAN_LIMIT)
            .into();
        let found = match self.run(TOP_FRAME, INERTNESS_SCRIPT, arg, None).await {
            Ok(found) => found,
            Err(fault) => {
                return Err(self
                    .element_failure(fault, None, DIALOGS_UNREAD)
                    .await
                    .into_error());
            }
        };
        inertness(&found, (!targets.is_empty()).then_some(targets.len())).map_err(Fault::into_error)
    }

    pub async fn consent_handler_busy(&mut self) -> Result<bool, AdapterError> {
        match self
            .run(TOP_FRAME, CONSENT_HANDLER_BUSY_SOURCE, Json::Null, None)
            .await
        {
            Ok(found) => Ok(is_true(&found)),
            Err(fault) => Err(self
                .element_failure(
                    fault,
                    None,
                    "the consent handler's progress could not be read",
                )
                .await
                .into_error()),
        }
    }

    pub async fn behind_dialog(
        &mut self,
        dialog: &ElementTarget,
        targets: &[ElementTarget],
    ) -> Result<Vec<bool>, AdapterError> {
        let dialog = scoped(dialog)
            .ok_or_else(super::fault::detached)
            .map_err(Fault::into_error)?;
        let targets = scoped_all(targets).map_err(Fault::into_error)?;
        if !dialog.in_top_frame() {
            return Ok(vec![false; targets.len()]);
        }
        let arg: Json = Object::new()
            .with("dialog", dialog.wire())
            .with("targets", top_or_null(&targets))
            .into();
        let found = match self.run(TOP_FRAME, BEHIND_DIALOG_SCRIPT, arg, None).await {
            Ok(found) => found,
            Err(fault) => {
                return Err(self
                    .element_failure(fault, None, DIALOGS_UNREAD)
                    .await
                    .into_error());
            }
        };
        list(&found)
            .filter(|found| found.len() == targets.len())
            .and_then(|found| found.iter().map(Json::as_bool).collect::<Option<Vec<_>>>())
            .ok_or_else(|| invalid_dialogs().into_error())
    }

    pub async fn same_elements(
        &mut self,
        known: &[ElementTarget],
        found: &[ElementTarget],
    ) -> Result<Vec<Option<i64>>, AdapterError> {
        let known = scoped_list(known);
        let found = scoped_list(found);
        let mut matches: Vec<Option<i64>> = vec![None; found.len()];
        let known_frames = by_frame(&known);
        for (frame, found_indices) in by_frame(&found) {
            let Some((_, known_indices)) = known_frames.iter().find(|(known, _)| *known == frame)
            else {
                continue;
            };
            let lists = Lists {
                names: vec![
                    ("known", chosen(&known, known_indices)),
                    ("found", chosen(&found, &found_indices)),
                ],
                options: Vec::new(),
            };
            let (positions, kept) = match self.run_live(frame, SAME_ELEMENTS_SCRIPT, &lists).await {
                Ok(read) => read,
                Err(fault) if fault.passes() => return Err(fault.into_error()),
                Err(_) => continue,
            };
            let live_known = picked(known_indices, kept.first());
            let live_found = picked(&found_indices, kept.get(1));
            let Some(positions) =
                list(&positions).filter(|positions| positions.len() == live_found.len())
            else {
                continue;
            };
            for (index, position) in live_found.iter().zip(positions) {
                let Some(known_index) = int(position)
                    .and_then(|position| usize::try_from(position).ok())
                    .and_then(|position| live_known.get(position))
                else {
                    continue;
                };
                if let Some(slot) = matches.get_mut(*index) {
                    *slot = i64::try_from(*known_index).ok();
                }
            }
        }
        Ok(matches)
    }

    pub async fn row_texts(
        &mut self,
        targets: &[ElementTarget],
    ) -> Result<Vec<Option<String>>, AdapterError> {
        let targets = scoped_list(targets);
        let mut texts: Vec<Option<String>> = vec![None; targets.len()];
        for (frame, indices) in by_frame(&targets) {
            let lists = Lists {
                names: vec![("elements", chosen(&targets, &indices))],
                options: vec![("limit", Json::from(ROW_TEXT_SCAN_CHARS))],
            };
            let (found, kept) = match self.run_live(frame, ROW_TEXT_SCRIPT, &lists).await {
                Ok(read) => read,
                Err(fault) if fault.passes() => return Err(fault.into_error()),
                Err(_) => continue,
            };
            let live = picked(&indices, kept.first());
            let Some(found) = list(&found).filter(|found| found.len() == live.len()) else {
                continue;
            };
            for (index, item) in live.iter().zip(found) {
                if let (Some(text), Some(slot)) = (text(item), texts.get_mut(*index)) {
                    *slot = Some(text.to_owned());
                }
            }
        }
        Ok(texts)
    }

    pub async fn finish_animations(
        &mut self,
        around: &ElementTarget,
        margin_px: i64,
        timeout_ms: i64,
    ) -> Result<bool, AdapterError> {
        let Some(around) = scoped(around) else {
            return Ok(false);
        };
        let arg: Json = Object::new()
            .with("around", around.wire())
            .with("margin", margin_px)
            .with("maxMs", timeout_ms)
            .into();
        match self
            .run(around.frame(), NEAR_ANIMATIONS_SCRIPT, arg, None)
            .await
        {
            Ok(finished) => Ok(is_true(&finished)),
            Err(fault) if fault.passes() => Err(fault.into_error()),
            Err(_) => Ok(false),
        }
    }
}
