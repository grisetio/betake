use std::collections::HashMap;

use super::area::{Area, Offset, PAGE_ORIGIN, element_box};
use super::fault::{Fault, Step};
use super::frames::FRAME_DEPTH_LIMIT;
use super::reply::{field, int, is_true, list, numbers, object, text};
use super::target::{TOP_FRAME, Target, frame_id};
use super::{Host, Page};
use crate::scripts::{BOX_SOURCE, CONNECTED_SOURCE, FRAME_ORIGIN_SOURCE, LIVE_SOURCE};
use crate::wire::command::Command;
use crate::wire::json::{Json, Object};

pub(crate) struct Lists<'a> {
    pub names: Vec<(&'static str, Vec<&'a Target>)>,
    pub options: Vec<(&'static str, Json)>,
}

impl Lists<'_> {
    pub(crate) fn whole(&self) -> Json {
        self.arg(None)
    }

    fn arg(&self, kept: Option<&[Vec<usize>]>) -> Json {
        let mut arg = Object::new();
        for (position, (name, targets)) in self.names.iter().enumerate() {
            let chosen: Vec<Json> = match kept.and_then(|kept| kept.get(position)) {
                Some(indices) => indices
                    .iter()
                    .filter_map(|index| targets.get(*index))
                    .map(|target| target.wire())
                    .collect(),
                None => targets.iter().map(|target| target.wire()).collect(),
            };
            arg.set(*name, Json::Array(chosen));
        }
        for (name, value) in &self.options {
            arg.set(*name, value.clone());
        }
        Json::Object(arg)
    }
}

pub(crate) fn by_frame(targets: &[Option<Target>]) -> Vec<(i64, Vec<usize>)> {
    let mut frames: Vec<(i64, Vec<usize>)> = Vec::new();
    for (index, target) in targets.iter().enumerate() {
        let Some(target) = target else {
            continue;
        };
        match frames
            .iter_mut()
            .find(|(frame, _)| *frame == target.frame())
        {
            Some((_, indices)) => indices.push(index),
            None => frames.push((target.frame(), vec![index])),
        }
    }
    frames
}

impl<H: Host> Page<'_, H> {
    pub(crate) async fn call(&mut self, command: Command) -> Step<Json> {
        self.host.call(command).await.map_err(Fault::from)
    }

    pub(crate) async fn run(
        &mut self,
        frame: i64,
        source: &str,
        arg: Json,
        receiver: Option<&Target>,
    ) -> Step<Json> {
        if receiver.is_some_and(|receiver| receiver.frame() != frame) {
            return Err(Fault::Stale);
        }
        let frame = frame_id(frame).ok_or(Fault::Gone)?;
        let outcome = self
            .call(Command::PageRun {
                tab: self.tab.clone(),
                frame,
                source: source.to_owned(),
                receiver: receiver.map(Target::marker),
                arg,
            })
            .await?;
        let mut result = outcome.into_object().ok_or(Fault::Malformed)?;
        if let Some(value) = result.take("value") {
            return Ok(value);
        }
        if is_true(field(&result, "stale")) {
            return Err(Fault::Stale);
        }
        if is_true(field(&result, "gone")) {
            return Err(Fault::Gone);
        }
        if is_true(field(&result, "unavailable")) {
            return Err(Fault::BrowserPage);
        }
        if is_true(field(&result, "viewer")) {
            return Err(Fault::Viewer);
        }
        if result.get("thrown").is_some() {
            return Err(Fault::Thrown);
        }
        Err(Fault::Malformed)
    }

    pub(crate) async fn live(&mut self, frame: i64, targets: &[&Target]) -> Step<Vec<bool>> {
        if targets.is_empty() {
            return Ok(Vec::new());
        }
        let pairs = Json::Array(targets.iter().map(|target| target.pair()).collect());
        let found = self.run(frame, LIVE_SOURCE, pairs, None).await?;
        let found = list(&found)
            .filter(|found| found.len() == targets.len())
            .ok_or(Fault::Malformed)?;
        Ok(found.iter().map(is_true).collect())
    }

    pub(crate) async fn run_live(
        &mut self,
        frame: i64,
        source: &str,
        lists: &Lists<'_>,
    ) -> Step<(Json, Vec<Vec<usize>>)> {
        match self.run(frame, source, lists.arg(None), None).await {
            Ok(value) => Ok((
                value,
                lists
                    .names
                    .iter()
                    .map(|(_, targets)| (0..targets.len()).collect())
                    .collect(),
            )),
            Err(Fault::Stale) => {
                let mut kept = Vec::with_capacity(lists.names.len());
                for (_, targets) in &lists.names {
                    let alive = self.live(frame, targets).await?;
                    kept.push(
                        alive
                            .iter()
                            .enumerate()
                            .filter_map(|(index, live)| live.then_some(index))
                            .collect::<Vec<_>>(),
                    );
                }
                if lists
                    .names
                    .iter()
                    .zip(&kept)
                    .all(|((_, targets), kept)| kept.len() == targets.len())
                {
                    return Err(Fault::Stale);
                }
                let value = self
                    .run(frame, source, lists.arg(Some(&kept)), None)
                    .await?;
                Ok((value, kept))
            }
            Err(other) => Err(other),
        }
    }

    pub(crate) async fn connected(&mut self, target: &Target) -> Step<bool> {
        match self
            .run(target.frame(), CONNECTED_SOURCE, Json::Null, Some(target))
            .await
        {
            Ok(value) => Ok(is_true(&value)),
            Err(Fault::Stale | Fault::Gone) => Ok(false),
            Err(other) => Err(other),
        }
    }

    pub(crate) async fn frames(&mut self) -> Step<Json> {
        self.call(Command::PageFrames {
            tab: self.tab.clone(),
        })
        .await
    }

    pub(crate) async fn frame_parents(&mut self) -> Step<HashMap<i64, Option<i64>>> {
        let found = self.frames().await?;
        let mut parents = HashMap::new();
        for item in list(&found).unwrap_or_default() {
            let Some(item) = object(item) else {
                continue;
            };
            let Some(frame) = int(field(item, "frame")) else {
                continue;
            };
            let parent = field(item, "parent");
            if parent.is_null() {
                parents.insert(frame, None);
            } else if let Some(parent) = int(parent) {
                parents.insert(frame, Some(parent));
            }
        }
        Ok(parents)
    }

    pub(crate) async fn frame_urls(&mut self) -> Step<Vec<(i64, String)>> {
        let found = self.frames().await?;
        let mut urls: Vec<(i64, String)> = Vec::new();
        for item in list(&found).unwrap_or_default() {
            let Some(item) = object(item) else {
                continue;
            };
            if let (Some(frame), Some(url)) = (int(field(item, "frame")), text(field(item, "url")))
            {
                match urls.iter_mut().find(|(known, _)| *known == frame) {
                    Some((_, known)) => url.clone_into(known),
                    None => urls.push((frame, url.to_owned())),
                }
            }
        }
        Ok(urls)
    }

    pub(crate) async fn frame_offset(&mut self, frame: i64) -> Step<Option<Offset>> {
        if frame == TOP_FRAME {
            return Ok(Some(PAGE_ORIGIN));
        }
        let parents = self.frame_parents().await?;
        let mut chain = Vec::new();
        let mut current = frame;
        while current != TOP_FRAME {
            let Some(Some(parent)) = parents.get(&current).copied() else {
                return Ok(None);
            };
            if chain.len() >= FRAME_DEPTH_LIMIT {
                return Ok(None);
            }
            chain.push((current, parent));
            current = parent;
        }
        let mut offset = PAGE_ORIGIN;
        for (current, parent) in chain {
            let origin = match self
                .run(parent, FRAME_ORIGIN_SOURCE, Json::from(current), None)
                .await
            {
                Ok(origin) => origin,
                Err(fault) if fault.in_page() => return Ok(None),
                Err(other) => return Err(other),
            };
            let Some([x, y]) = numbers::<2>(&origin) else {
                return Ok(None);
            };
            offset.x += x;
            offset.y += y;
        }
        Ok(Some(offset))
    }

    pub(crate) async fn bounding_box(&mut self, target: &Target) -> Step<Option<Area>> {
        let found = self
            .run(target.frame(), BOX_SOURCE, Json::Null, Some(target))
            .await?;
        let Some(area) = element_box(&found) else {
            return Ok(None);
        };
        Ok(self
            .frame_offset(target.frame())
            .await?
            .map(|offset| area.shifted(offset)))
    }

    pub(crate) async fn tab_url(&mut self) -> Step<String> {
        let described = self
            .call(Command::DescribeTab {
                tab: self.tab.clone(),
            })
            .await?;
        object(&described)
            .and_then(|described| text(field(described, "url")))
            .map(str::to_owned)
            .ok_or(Fault::Malformed)
    }
}
