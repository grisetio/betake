use betake_adapter_protocol::ElementTarget;
use betake_adapter_protocol::types::{AdapterError, ErrorCode, Geometry, Placement};

use super::area::{Offset, measured, scroll_point};
use super::fault::{Fault, Step, refused};
use super::reply::list;
use super::run::{Lists, by_frame};
use super::target::{TOP_FRAME, Target, scoped};
use super::{Host, Page};
use crate::scripts::GEOMETRY_SCRIPT;
use crate::wire::json::Json;

impl<H: Host> Page<'_, H> {
    pub async fn geometry(
        &mut self,
        targets: &[ElementTarget],
        shown: bool,
    ) -> Result<Geometry, AdapterError> {
        self.measure(targets, shown)
            .await
            .map_err(Fault::into_error)
    }

    async fn measure(&mut self, tokens: &[ElementTarget], shown: bool) -> Step<Geometry> {
        let targets: Vec<Option<Target>> = tokens.iter().map(scoped).collect();
        let mut placements: Vec<Option<Placement>> = vec![None; targets.len()];
        let mut frames: Vec<(i64, Vec<usize>)> = vec![(TOP_FRAME, Vec::new())];
        for (frame, indices) in by_frame(&targets) {
            match frames.iter_mut().find(|(known, _)| *known == frame) {
                Some((_, known)) => *known = indices,
                None => frames.push((frame, indices)),
            }
        }
        let mut scroll: Option<Offset> = None;
        let mut viewport: Option<Offset> = None;
        for (frame, indices) in frames {
            let framed = frame != TOP_FRAME;
            let lists = Lists {
                names: vec![(
                    "elements",
                    indices
                        .iter()
                        .filter_map(|index| targets.get(*index).and_then(Option::as_ref))
                        .collect(),
                )],
                options: vec![("framed", Json::from(framed)), ("shown", Json::from(shown))],
            };
            let (value, kept) = match self.run_live(frame, GEOMETRY_SCRIPT, &lists).await {
                Ok(read) => read,
                Err(fault) if fault.passes() => return Err(fault),
                Err(_) if framed => continue,
                Err(_) => {
                    return Err(refused(
                        ErrorCode::ObservationFailed,
                        "the page's geometry could not be read",
                    ));
                }
            };
            let indices: Vec<usize> = kept
                .first()
                .map(|kept| {
                    kept.iter()
                        .filter_map(|index| indices.get(*index).copied())
                        .collect()
                })
                .unwrap_or_default();
            let read = list(&value).unwrap_or_default();
            let valid = match read {
                [_, placed, _] => list(placed).is_some_and(|placed| placed.len() == indices.len()),
                _ => false,
            };
            if !valid {
                if framed {
                    continue;
                }
                return Err(refused(
                    ErrorCode::ObservationFailed,
                    "the browser returned invalid geometry",
                ));
            }
            let [first, placed, last] = read else {
                continue;
            };
            if !framed {
                scroll = Some(scroll_point(first)?);
                viewport = Some(scroll_point(last)?);
            }
            let offset = if framed {
                self.frame_offset(frame).await?
            } else {
                Some(Offset { x: 0.0, y: 0.0 })
            };
            for (index, item) in indices.iter().zip(list(placed).unwrap_or_default()) {
                let placement = match (measured(item), offset) {
                    (Some(mut found), Some(offset)) => {
                        if framed {
                            found.view.x += offset.x;
                            found.view.y += offset.y;
                        }
                        Some(found.placement()?)
                    }
                    (_, _) => None,
                };
                if let Some(slot) = placements.get_mut(*index) {
                    *slot = placement;
                }
            }
        }
        let scroll = scroll.ok_or(Fault::Malformed)?;
        Ok(Geometry {
            scroll: scroll.point()?,
            placements,
            viewport: viewport.map(Offset::point).transpose()?,
        })
    }
}
