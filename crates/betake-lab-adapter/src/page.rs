use std::collections::HashMap;

use betake_adapter_protocol::TabId;
use betake_adapter_protocol::types::UploadFile;
use serde_json::{Map, Value, json};

use crate::backend::{Backend, EvaluateFailure, Evaluation, Failure, FrameKey, PageKey};
use crate::refusal::Refusal;
use crate::scripts;
use crate::server::Shared;
use crate::tabs::FrameRow;
use crate::target::Target;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Ran {
    Stale,
    Gone,
    Thrown,
    Malformed,
    Refused(Refusal),
}

impl From<Refusal> for Ran {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}

pub(crate) struct Runner<'a, B> {
    core: &'a Shared<B>,
    page: PageKey,
    rows: Vec<FrameRow>,
}

pub(crate) type Kept = HashMap<&'static str, Vec<usize>>;

impl<'a, B: Backend> Runner<'a, B> {
    pub(crate) async fn open(core: &'a Shared<B>, tab: &TabId) -> Result<Self, Refusal> {
        let page = core.page(tab)?;
        let listing = core.backend.frames(page).await?;
        let rows = core.tabs().get_mut(tab)?.frames.sync(&listing);
        Ok(Self { core, page, rows })
    }

    pub(crate) fn url(&self, frame: u32) -> Option<&str> {
        self.row(frame).map(|row| row.url.as_str())
    }

    pub(crate) fn parent(&self, frame: u32) -> Option<u32> {
        self.row(frame).and_then(|row| row.parent)
    }

    pub(crate) fn frame_key(&self, frame: u32) -> Option<FrameKey> {
        self.row(frame).map(|row| row.key.clone())
    }

    pub(crate) fn frame_indices(&self) -> Vec<u32> {
        let mut indices: Vec<u32> = self.rows.iter().map(|row| row.index).collect();
        indices.sort_unstable();
        indices
    }

    fn row(&self, frame: u32) -> Option<&FrameRow> {
        self.rows.iter().find(|row| row.index == frame)
    }

    async fn evaluate(
        &self,
        frame: &FrameKey,
        evaluation: Evaluation,
        left: &Ran,
    ) -> Result<Value, Ran> {
        self.core
            .backend
            .evaluate(self.page, frame, evaluation)
            .await
            .map_err(|failure| ran(failure, left))
    }

    fn evaluation(
        &self,
        frame: u32,
        source: &str,
        arg: Value,
        receiver: Option<&Target>,
    ) -> Option<(FrameKey, Evaluation)> {
        let row = self.row(frame)?;
        let children: Vec<&FrameRow> = self
            .rows
            .iter()
            .filter(|child| child.parent == Some(frame))
            .collect();
        let evaluation = Evaluation {
            function: scripts::call(source),
            argument: json!({
                "frames": children.iter().map(|child| child.index).collect::<Vec<_>>(),
                "receiver": receiver.map(Target::marker),
                "arg": arg,
            }),
            owners: children.iter().map(|child| child.key.clone()).collect(),
        };
        Some((row.key.clone(), evaluation))
    }

    pub(crate) async fn upload(
        &self,
        target: &Target,
        file: UploadFile,
        visible: impl FnOnce(),
    ) -> Result<bool, Ran> {
        if !self.connected(target).await? {
            return Err(Ran::Stale);
        }
        visible();
        let (frame, click) = self
            .evaluation(target.frame, scripts::CHOOSE, Value::Null, Some(target))
            .ok_or(Ran::Stale)?;
        let chosen = self
            .core
            .backend
            .upload(self.page, &frame, click, file)
            .await
            .map_err(|failure| ran(failure, &Ran::Stale))?;
        if missing(&chosen.reply) {
            return Err(Ran::Stale);
        }
        outcome(chosen.reply)?;
        Ok(chosen.answered)
    }

    pub(crate) async fn run(
        &self,
        frame: u32,
        source: &str,
        arg: Value,
        receiver: Option<&Target>,
    ) -> Result<Value, Ran> {
        let left = if receiver.is_some() {
            Ran::Stale
        } else {
            Ran::Gone
        };
        if receiver.is_some_and(|receiver| receiver.frame != frame) {
            return Err(Ran::Stale);
        }
        let Some((key, evaluation)) = self.evaluation(frame, source, arg, receiver) else {
            return Err(left);
        };
        let mut reply = self.evaluate(&key, evaluation.clone(), &left).await?;
        if missing(&reply) {
            let install = self
                .core
                .tabs()
                .on_page(self.page)
                .map(|(_, state)| state.frames.install(&key))
                .ok_or_else(|| left.clone())?;
            let installing = install.lock().await;
            let install = Evaluation {
                function: scripts::install().to_owned(),
                argument: Value::Null,
                owners: Vec::new(),
            };
            self.evaluate(&key, install, &left).await?;
            drop(installing);
            reply = self.evaluate(&key, evaluation, &left).await?;
            if missing(&reply) {
                return Err(left);
            }
        }
        outcome(reply)
    }

    pub(crate) async fn connected(&self, target: &Target) -> Result<bool, Ran> {
        match self
            .run(target.frame, scripts::CONNECTED, Value::Null, Some(target))
            .await
        {
            Ok(connected) => Ok(connected == Value::Bool(true)),
            Err(Ran::Stale | Ran::Gone) => Ok(false),
            Err(other @ (Ran::Thrown | Ran::Malformed | Ran::Refused(_))) => Err(other),
        }
    }

    pub(crate) async fn live(&self, frame: u32, targets: &[Target]) -> Result<Vec<bool>, Ran> {
        if targets.is_empty() {
            return Ok(Vec::new());
        }
        let pairs: Vec<Value> = targets
            .iter()
            .map(|target| json!([target.document, target.handle]))
            .collect();
        self.run(frame, scripts::LIVE, Value::Array(pairs), None)
            .await?
            .as_array()
            .filter(|found| found.len() == targets.len())
            .map(|found| {
                found
                    .iter()
                    .map(|item| *item == Value::Bool(true))
                    .collect()
            })
            .ok_or(Ran::Malformed)
    }

    pub(crate) async fn run_live(
        &self,
        frame: u32,
        source: &str,
        lists: &[(&'static str, Vec<Target>)],
        options: &Map<String, Value>,
    ) -> Result<(Value, Kept), Ran> {
        let argument = |kept: Option<&Kept>| {
            let mut argument = Map::new();
            for (name, targets) in lists {
                let markers = targets
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| {
                        kept.and_then(|kept| kept.get(name))
                            .is_none_or(|indices| indices.contains(index))
                    })
                    .map(|(_, target)| target.marker())
                    .collect();
                argument.insert((*name).to_owned(), Value::Array(markers));
            }
            argument.extend(options.clone());
            Value::Object(argument)
        };
        match self.run(frame, source, argument(None), None).await {
            Ok(value) => Ok((
                value,
                lists
                    .iter()
                    .map(|(name, targets)| (*name, (0..targets.len()).collect()))
                    .collect(),
            )),
            Err(Ran::Stale) => {
                let mut kept = Kept::new();
                for (name, targets) in lists {
                    let live = self.live(frame, targets).await?;
                    kept.insert(
                        name,
                        live.iter()
                            .enumerate()
                            .filter_map(|(index, live)| live.then_some(index))
                            .collect(),
                    );
                }
                if lists
                    .iter()
                    .all(|(name, targets)| kept.get(name).map(Vec::len) == Some(targets.len()))
                {
                    return Err(Ran::Stale);
                }
                let value = self.run(frame, source, argument(Some(&kept)), None).await?;
                Ok((value, kept))
            }
            Err(other @ (Ran::Gone | Ran::Thrown | Ran::Malformed | Ran::Refused(_))) => Err(other),
        }
    }

    pub(crate) async fn frame_offset(&self, frame: u32) -> Option<(f64, f64)> {
        let mut offset = (0.0, 0.0);
        let mut current = frame;
        while let Some(parent) = self.parent(current) {
            let origin = self
                .run(parent, scripts::FRAME_ORIGIN, json!(current), None)
                .await
                .ok()?;
            let (x, y) = pair(&origin)?;
            offset = (offset.0 + x, offset.1 + y);
            current = parent;
        }
        (current == crate::target::TOP_FRAME).then_some(offset)
    }

    pub(crate) async fn owner_sandboxed(&self, frame: u32) -> Result<bool, Failure> {
        let Some(links) = owner_links(&self.rows, frame) else {
            return Ok(true);
        };
        for (child, parent) in links {
            if self
                .core
                .backend
                .owner_sandboxed(self.page, &child, &parent)
                .await?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn owner_links(rows: &[FrameRow], frame: u32) -> Option<Vec<(FrameKey, FrameKey)>> {
    let row = |index: u32| rows.iter().find(|row| row.index == index);
    let mut links = Vec::new();
    let mut current = row(frame)?;
    while current.index != crate::target::TOP_FRAME {
        if links.len() >= rows.len() {
            return None;
        }
        let parent = row(current.parent?)?;
        links.push((current.key.clone(), parent.key.clone()));
        current = parent;
    }
    Some(links)
}

fn ran(failure: EvaluateFailure, left: &Ran) -> Ran {
    match failure {
        EvaluateFailure::Thrown(_) => Ran::Thrown,
        EvaluateFailure::Failure(Failure::Gone) => left.clone(),
        EvaluateFailure::Failure(failure @ (Failure::Stopped | Failure::Engine(_))) => {
            Ran::Refused(failure.into())
        }
    }
}

fn outcome(reply: Value) -> Result<Value, Ran> {
    let Value::Object(mut outcome) = reply else {
        return Err(Ran::Malformed);
    };
    if let Some(value) = outcome.remove("value") {
        Ok(value)
    } else if outcome.get("stale") == Some(&Value::Bool(true)) {
        Err(Ran::Stale)
    } else if outcome.contains_key("thrown") {
        Err(Ran::Thrown)
    } else {
        Err(Ran::Malformed)
    }
}

fn missing(reply: &Value) -> bool {
    reply.get("missing") == Some(&Value::Bool(true))
}

pub(crate) fn number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|number| number.is_finite())
}

pub(crate) fn pair(value: &Value) -> Option<(f64, f64)> {
    match value.as_array()?.as_slice() {
        [x, y] => Some((number(x)?, number(y)?)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::owner_links;
    use crate::backend::FrameKey;
    use crate::tabs::FrameRow;

    fn row(index: u32, parent: Option<u32>) -> FrameRow {
        FrameRow {
            index,
            key: FrameKey::new(&format!("f{index}")),
            parent,
            url: String::new(),
        }
    }

    #[test]
    fn a_frame_names_every_owner_up_to_the_top_and_a_broken_chain_names_none() {
        let rows = [
            row(0, None),
            row(1, Some(0)),
            row(2, Some(1)),
            row(3, Some(7)),
            row(4, None),
            row(5, Some(6)),
            row(6, Some(5)),
        ];
        let named = |frame: u32| {
            owner_links(&rows, frame).map(|links| {
                links
                    .iter()
                    .map(|(child, parent)| format!("{}<{}", child.as_str(), parent.as_str()))
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(Some(Vec::new()), named(0));
        assert_eq!(Some(vec!["f2<f1".to_owned(), "f1<f0".to_owned()]), named(2));
        assert_eq!(None, named(3));
        assert_eq!(None, named(4));
        assert_eq!(None, named(5));
        assert_eq!(None, named(9));
    }
}
