use betake_adapter_protocol::types::{AdapterError, ElementMatch, LookupKind, ObservationFailure};
use betake_observation::{AriaRole, split_join};
use betake_page::{Candidate, Wanted, WantedName, find_matches};

use super::fault::{Fault, Step, observation};
use super::snapshot::{Entry, Lookup};
use super::target::{Target, Tokens};
use super::{Host, Page};

impl Candidate for Entry {
    type Target = Target;

    fn role(&self) -> &str {
        &self.role
    }

    fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    fn value(&self) -> Option<&str> {
        self.value.as_deref()
    }

    fn children(&self) -> &[usize] {
        &self.children
    }

    fn reference(&self) -> Option<&Target> {
        self.reference.as_ref()
    }

    fn choice(&self) -> Option<&Target> {
        self.choice.as_ref()
    }

    fn content_named(&self) -> bool {
        self.content_named
    }

    fn hit(&self) -> Option<bool> {
        self.hit
    }

    fn take_content_name(&mut self) {
        self.name.clone_from(&self.content_name);
    }
}

fn shared_kind(kind: LookupKind) -> betake_observation::LookupKind {
    match kind {
        LookupKind::Role => betake_observation::LookupKind::Role,
        LookupKind::Label => betake_observation::LookupKind::Label,
        LookupKind::Text => betake_observation::LookupKind::Text,
    }
}

impl<H: Host> Page<'_, H> {
    pub async fn find(
        &mut self,
        kind: LookupKind,
        query: &str,
        name: Option<&str>,
        limit: Option<i64>,
    ) -> Result<Vec<ElementMatch>, AdapterError> {
        if limit.is_some_and(|limit| limit <= 0) {
            return Err(observation(ObservationFailure::MalformedCapture));
        }
        let wanted_role = split_join(query).to_lowercase();
        let wanted_name = name.map(WantedName::new);
        if kind == LookupKind::Role && AriaRole::parse(&wanted_role).is_none() {
            return Ok(Vec::new());
        }
        let lookup = match kind {
            LookupKind::Role => Lookup::Matching {
                kind: "role",
                query: &wanted_role,
                name: wanted_name.as_ref().map(WantedName::as_str),
            },
            LookupKind::Label => Lookup::Matching {
                kind: "label",
                query,
                name: None,
            },
            LookupKind::Text => Lookup::Matching {
                kind: "text",
                query,
                name: None,
            },
        };
        let wanted = Wanted {
            kind: shared_kind(kind),
            role: &wanted_role,
            query,
            name: wanted_name.as_ref(),
            limit: limit.and_then(|limit| usize::try_from(limit).ok()),
        };
        self.found(&lookup, &wanted)
            .await
            .map_err(Fault::observation_error)
    }

    async fn found(&mut self, lookup: &Lookup<'_>, wanted: &Wanted<'_>) -> Step<Vec<ElementMatch>> {
        let (mut tree, top) = self.observe(lookup).await?;
        let ordered = tree.walk(&top.roots);
        let mut tokens = Tokens::output();
        find_matches(&mut tree.entries, &ordered, wanted)
            .into_iter()
            .map(|found| {
                Ok(ElementMatch {
                    role: found.role,
                    name: found.name,
                    target: found
                        .target
                        .map(|target| tokens.token(&target))
                        .transpose()?,
                    text: found.text,
                    name_mismatch: found.name_mismatch,
                })
            })
            .collect()
    }
}
