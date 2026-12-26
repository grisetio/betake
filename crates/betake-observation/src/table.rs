use std::collections::{BTreeMap, HashMap, HashSet};
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::ObservationError;
use crate::input::ElementTarget;
use crate::reference::{Ref, RefNumbers};
use crate::survey::{DescribedElement, ElementDescriptor, PageSurvey};

pub const ACTIVE_REFS_KEPT: NonZeroUsize = NonZeroUsize::MIN.saturating_add(999);
pub const SUPERSEDED_REFS_KEPT: NonZeroUsize = NonZeroUsize::MIN.saturating_add(1_999);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct TableId(u64);

impl TableId {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LifecycleToken {
    table: TableId,
    generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ObservationKind {
    Snapshot,
    Find,
    Attach,
}

impl ObservationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Snapshot => "snapshot",
            Self::Find => "find",
            Self::Attach => "observation",
        }
    }
}

pub trait Observed {
    const KIND: ObservationKind;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Supersession {
    pub observation: ObservationKind,
    pub target: ElementTarget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefLimits {
    pub kept: NonZeroUsize,
    pub superseded: NonZeroUsize,
}

impl Default for RefLimits {
    fn default() -> Self {
        Self {
            kept: ACTIVE_REFS_KEPT,
            superseded: SUPERSEDED_REFS_KEPT,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeldRefs(BTreeMap<usize, Ref>);

impl HeldRefs {
    pub fn get(&self, index: usize) -> Option<Ref> {
        self.0.get(&index).copied()
    }

    pub fn iter(&self) -> impl Iterator<Item = (usize, Ref)> {
        self.0.iter().map(|(&index, &reference)| (index, reference))
    }
}

impl FromIterator<(usize, Ref)> for HeldRefs {
    fn from_iter<I: IntoIterator<Item = (usize, Ref)>>(pairs: I) -> Self {
        Self(pairs.into_iter().collect())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldQuery {
    refs: Vec<Ref>,
    known: Vec<ElementTarget>,
    found: usize,
}

impl HeldQuery {
    pub fn known(&self) -> &[ElementTarget] {
        &self.known
    }

    pub fn answer(self, matches: &[Option<i64>]) -> HeldRefs {
        let mut claimed = HashSet::new();
        let mut held = HeldRefs::default();
        for (index, found) in matches.iter().take(self.found).enumerate() {
            let known = found
                .and_then(|known| usize::try_from(known).ok())
                .and_then(|known| Some((known, *self.refs.get(known)?)));
            if let Some((known, reference)) = known
                && claimed.insert(known)
            {
                held.0.insert(index, reference);
            }
        }
        held
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared<T> {
    token: LifecycleToken,
    refs: Vec<(Ref, ElementTarget)>,
    descriptors: Vec<(Ref, ElementDescriptor)>,
    view: T,
}

impl<T> Prepared<T> {
    pub(crate) fn new(
        token: LifecycleToken,
        refs: Vec<(Ref, ElementTarget)>,
        descriptors: Vec<(Ref, ElementDescriptor)>,
        view: T,
    ) -> Self {
        Self {
            token,
            refs,
            descriptors,
            view,
        }
    }

    pub fn view(&self) -> &T {
        &self.view
    }

    pub fn refs(&self) -> &[(Ref, ElementTarget)] {
        &self.refs
    }

    pub fn descriptors(&self) -> &[(Ref, ElementDescriptor)] {
        &self.descriptors
    }

    pub fn include(
        &mut self,
        numbers: &mut RefNumbers,
        target: ElementTarget,
        descriptor: ElementDescriptor,
    ) -> Ref {
        let reference = numbers.reserve();
        self.refs.push((reference, target));
        self.descriptors.push((reference, descriptor));
        reference
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Published<T> {
    refs: Vec<(Ref, ElementTarget)>,
    descriptors: Vec<(Ref, ElementDescriptor)>,
    view: T,
}

impl<T> Published<T> {
    pub fn view(&self) -> &T {
        &self.view
    }

    pub fn refs(&self) -> &[(Ref, ElementTarget)] {
        &self.refs
    }

    pub fn descriptors(&self) -> &[(Ref, ElementDescriptor)] {
        &self.descriptors
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefStatus<'a> {
    Active(&'a ElementTarget),
    Stale,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Replacement {
    Found(ElementTarget),
    Listing(Vec<DescribedElement>),
}

#[derive(Debug)]
pub struct RefTable {
    id: TableId,
    limits: RefLimits,
    generation: u64,
    active: Ordered<ElementTarget>,
    stale: HashSet<Ref>,
    superseded: Ordered<Supersession>,
    descriptors: HashMap<Ref, ElementDescriptor>,
    current: Ordered<()>,
}

impl Default for RefTable {
    fn default() -> Self {
        Self::new(RefLimits::default())
    }
}

impl RefTable {
    pub fn new(limits: RefLimits) -> Self {
        Self {
            id: TableId::next(),
            limits,
            generation: 0,
            active: Ordered::default(),
            stale: HashSet::new(),
            superseded: Ordered::default(),
            descriptors: HashMap::new(),
            current: Ordered::default(),
        }
    }

    pub fn token(&self) -> LifecycleToken {
        LifecycleToken {
            table: self.id,
            generation: self.generation,
        }
    }

    pub fn issued(&self, token: LifecycleToken) -> bool {
        token.table == self.id
    }

    pub fn held_query(&self, found: &[ElementTarget]) -> Option<HeldQuery> {
        if self.active.is_empty() || found.is_empty() {
            return None;
        }
        let (refs, known) = self
            .active
            .iter()
            .map(|(reference, target)| (reference, target.clone()))
            .unzip();
        Some(HeldQuery {
            refs,
            known,
            found: found.len(),
        })
    }

    pub fn publish<T: Observed>(
        &mut self,
        prepared: Prepared<T>,
    ) -> Result<Published<T>, ObservationError> {
        self.require(prepared.token)?;
        self.current = Ordered::default();
        self.add(prepared)
    }

    pub fn add<T: Observed>(
        &mut self,
        prepared: Prepared<T>,
    ) -> Result<Published<T>, ObservationError> {
        self.require(prepared.token)?;
        for (reference, descriptor) in &prepared.descriptors {
            self.descriptors.insert(*reference, descriptor.clone());
        }
        self.keep(&prepared.refs, T::KIND);
        for (reference, _) in &prepared.refs {
            self.current.assign(*reference, ());
        }
        Ok(Published {
            refs: prepared.refs,
            descriptors: prepared.descriptors,
            view: prepared.view,
        })
    }

    pub fn attach(
        &mut self,
        numbers: &mut RefNumbers,
        token: LifecycleToken,
        elements: &[DescribedElement],
        known: &HeldRefs,
        supersede: bool,
    ) -> Result<Vec<Option<Ref>>, ObservationError> {
        self.require(token)?;
        if supersede {
            self.current = Ordered::default();
        }
        let mut attached: Vec<(Ref, ElementTarget)> = Vec::new();
        let mut refs = Vec::with_capacity(elements.len());
        for (index, element) in elements.iter().enumerate() {
            let Some(target) = &element.target else {
                refs.push(None);
                continue;
            };
            let reference = known
                .get(index)
                .filter(|reference| self.active.contains(reference))
                .filter(|reference| !attached.iter().any(|(taken, _)| taken == reference))
                .unwrap_or_else(|| numbers.reserve());
            attached.push((reference, target.clone()));
            self.descriptors
                .insert(reference, element.descriptor.clone());
            self.current.assign(reference, ());
            refs.push(Some(reference));
        }
        self.keep(&attached, ObservationKind::Attach);
        Ok(refs)
    }

    pub fn replacement(
        &mut self,
        reference: Ref,
        wanted: Option<ElementDescriptor>,
        stale_target: &ElementTarget,
        survey: &PageSurvey,
        listing_limit: usize,
    ) -> Result<Replacement, ObservationError> {
        let fresh: Vec<&DescribedElement> = survey
            .elements
            .iter()
            .filter(|element| {
                element
                    .target
                    .as_ref()
                    .is_some_and(|target| target != stale_target)
            })
            .collect();
        let matches: Vec<&DescribedElement> = match &wanted {
            Some(wanted) if wanted.unique => fresh
                .iter()
                .copied()
                .filter(|element| {
                    element.descriptor.role == wanted.role
                        && element.descriptor.name == wanted.name
                        && (wanted.path.is_none() || element.descriptor.path == wanted.path)
                })
                .collect(),
            Some(_) | None => Vec::new(),
        };
        if let [only] = matches.as_slice()
            && only.descriptor.unique
            && let Some(target) = &only.target
        {
            self.require(survey.token)?;
            self.active.assign(reference, target.clone());
            self.descriptors.insert(reference, only.descriptor.clone());
            self.current.assign(reference, ());
            self.stale.remove(&reference);
            self.superseded.remove(&reference);
            return Ok(Replacement::Found(target.clone()));
        }
        let area = if matches.len() > 1 {
            matches
        } else {
            let reportable: Vec<&DescribedElement> = fresh
                .into_iter()
                .filter(|element| element.reportable)
                .collect();
            match wanted
                .and_then(|wanted| wanted.path)
                .filter(|path| !path.is_empty())
            {
                Some(path) => {
                    let narrowed: Vec<&DescribedElement> = reportable
                        .iter()
                        .copied()
                        .filter(|element| {
                            element
                                .descriptor
                                .path
                                .as_deref()
                                .unwrap_or_default()
                                .starts_with(&path)
                        })
                        .collect();
                    if narrowed.is_empty() {
                        reportable
                    } else {
                        narrowed
                    }
                }
                None => reportable,
            }
        };
        Ok(Replacement::Listing(
            area.into_iter().take(listing_limit).cloned().collect(),
        ))
    }

    pub fn resolve(&self, reference: Ref) -> Result<&ElementTarget, ObservationError> {
        match self.status(reference) {
            RefStatus::Active(target) => Ok(target),
            RefStatus::Stale => Err(ObservationError::StaleRef),
            RefStatus::Unknown => Err(ObservationError::RefNotFound),
        }
    }

    pub fn status(&self, reference: Ref) -> RefStatus<'_> {
        match self.active.get(&reference) {
            Some(target) => RefStatus::Active(target),
            None if self.stale.contains(&reference) => RefStatus::Stale,
            None => RefStatus::Unknown,
        }
    }

    pub fn superseded(&self, reference: Ref) -> Option<&Supersession> {
        self.superseded.get(&reference)
    }

    pub fn descriptor(&self, reference: Ref) -> Option<&ElementDescriptor> {
        self.descriptors.get(&reference)
    }

    pub fn active(&self) -> impl Iterator<Item = (Ref, &ElementTarget)> {
        self.active.iter()
    }

    pub fn current(&self) -> impl Iterator<Item = (Ref, &ElementTarget)> {
        self.current
            .iter()
            .filter_map(|(reference, ())| Some((reference, self.active.get(&reference)?)))
    }

    pub fn expire_ref(&mut self, reference: Ref) {
        if self.active.remove(&reference).is_some() {
            self.stale.insert(reference);
        }
    }

    pub fn expire_target(&mut self, target: &ElementTarget) {
        let expired: Vec<Ref> = self
            .active
            .iter()
            .filter(|(_, retained)| *retained == target)
            .map(|(reference, _)| reference)
            .collect();
        for reference in expired {
            self.active.remove(&reference);
            self.stale.insert(reference);
        }
    }

    pub fn invalidate(&mut self) {
        let active = std::mem::take(&mut self.active);
        self.descriptors.clear();
        self.superseded = Ordered::default();
        self.current = Ordered::default();
        self.stale
            .extend(active.iter().map(|(reference, _)| reference));
        self.generation += 1;
    }

    fn require(&self, token: LifecycleToken) -> Result<(), ObservationError> {
        if token == self.token() {
            Ok(())
        } else {
            Err(ObservationError::StateChanged)
        }
    }

    fn keep(&mut self, refs: &[(Ref, ElementTarget)], observation: ObservationKind) {
        for (reference, target) in refs {
            self.active.push_back(*reference, target.clone());
            self.stale.remove(reference);
            self.superseded.remove(reference);
        }
        let kept = self.limits.kept.get().max(refs.len());
        let evicted: Vec<Ref> = self
            .active
            .iter()
            .take(self.active.len().saturating_sub(kept))
            .map(|(reference, _)| reference)
            .collect();
        for reference in evicted {
            if let Some(target) = self.active.remove(&reference) {
                self.superseded.assign(
                    reference,
                    Supersession {
                        observation,
                        target,
                    },
                );
            }
            self.stale.insert(reference);
            self.descriptors.remove(&reference);
            self.current.remove(&reference);
        }
        let dropped: Vec<Ref> = self
            .superseded
            .iter()
            .take(
                self.superseded
                    .len()
                    .saturating_sub(self.limits.superseded.get()),
            )
            .map(|(reference, _)| reference)
            .collect();
        for reference in dropped {
            self.superseded.remove(&reference);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Ordered<V> {
    entries: HashMap<Ref, (u64, V)>,
    order: BTreeMap<u64, Ref>,
    next: u64,
}

impl<V> Default for Ordered<V> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            order: BTreeMap::new(),
            next: 0,
        }
    }
}

impl<V> Ordered<V> {
    fn get(&self, reference: &Ref) -> Option<&V> {
        self.entries.get(reference).map(|(_, value)| value)
    }

    fn contains(&self, reference: &Ref) -> bool {
        self.entries.contains_key(reference)
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn assign(&mut self, reference: Ref, value: V) {
        match self.entries.get_mut(&reference) {
            Some((_, existing)) => *existing = value,
            None => self.append(reference, value),
        }
    }

    fn push_back(&mut self, reference: Ref, value: V) {
        self.remove(&reference);
        self.append(reference, value);
    }

    fn append(&mut self, reference: Ref, value: V) {
        self.order.insert(self.next, reference);
        self.entries.insert(reference, (self.next, value));
        self.next += 1;
    }

    fn remove(&mut self, reference: &Ref) -> Option<V> {
        let (position, value) = self.entries.remove(reference)?;
        self.order.remove(&position);
        Some(value)
    }

    fn iter(&self) -> impl Iterator<Item = (Ref, &V)> {
        self.order.values().filter_map(|reference| {
            self.entries
                .get(reference)
                .map(|(_, value)| (*reference, value))
        })
    }
}
