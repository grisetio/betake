use std::collections::{HashMap, HashSet};

use betake_observation::{
    DescribedElement, ElementDescriptor, ElementTarget, HeldRefs, LifecycleToken, PageSurvey, Ref,
    RefNumbers, RefTable, Role,
};

use crate::error::ImageError;
use crate::look_image::scale_view;
use crate::types::{ImageRef, LookImage, ScaleOptions, View, ViewBox};

pub const VISUAL_REF_ROLE: &str = "clickable";
pub const LOOK_MAX_EDGE: u32 = 1280;
pub const LOOK_MAX_ZOOM: f64 = 4.0;
pub const LOOK_ZOOM_EDGE: u32 = 640;
pub const READ_REF_LIMIT: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookScope {
    Page,
    Region,
    Element { target_ref: Option<Ref> },
    ElementRegion { target_ref: Option<Ref> },
}

impl LookScope {
    pub const fn is_plain_page(self) -> bool {
        matches!(self, Self::Page)
    }

    pub const fn target_ref(self) -> Option<Ref> {
        match self {
            Self::Page | Self::Region => None,
            Self::Element { target_ref } | Self::ElementRegion { target_ref } => target_ref,
        }
    }

    pub const fn has_target(self) -> bool {
        matches!(self, Self::Element { .. } | Self::ElementRegion { .. })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LookPlan {
    survey_token: Option<LifecycleToken>,
    controls: Vec<DescribedElement>,
    media: Vec<DescribedElement>,
}

impl LookPlan {
    pub fn from_survey(survey: Option<&PageSurvey>) -> Self {
        let Some(survey) = survey else {
            return Self {
                survey_token: None,
                controls: Vec::new(),
                media: Vec::new(),
            };
        };
        let candidates: Vec<&DescribedElement> = survey
            .elements
            .iter()
            .filter(|element| element.target.is_some())
            .collect();
        let controls = candidates
            .iter()
            .copied()
            .filter(|element| element.descriptor.role.is_interactive())
            .cloned()
            .collect();
        let media = candidates
            .into_iter()
            .filter(|element| {
                element
                    .descriptor
                    .role
                    .may_show_media(element.descriptor.name.as_deref())
            })
            .cloned()
            .collect();
        Self {
            survey_token: Some(survey.token),
            controls,
            media,
        }
    }

    pub fn mark_targets(&self) -> Vec<ElementTarget> {
        self.controls
            .iter()
            .filter_map(|element| element.target.clone())
            .collect()
    }

    pub fn media_targets(&self) -> Vec<ElementTarget> {
        self.media
            .iter()
            .filter_map(|element| element.target.clone())
            .collect()
    }

    pub fn controls(&self) -> &[DescribedElement] {
        &self.controls
    }

    pub fn media(&self) -> &[DescribedElement] {
        &self.media
    }

    pub fn after_capture(self, view: View, scope: LookScope) -> Result<CapturedLook, ImageError> {
        if view.marks.len() != self.controls.len() || view.media.len() != self.media.len() {
            return Err(ImageError::MismatchedViewCounts);
        }
        let visible_controls: Vec<DescribedElement> = self
            .controls
            .iter()
            .zip(&view.marks)
            .filter(|(_, bounds)| bounds.is_some())
            .map(|(element, _)| element.clone())
            .collect();
        let media_budget = READ_REF_LIMIT.saturating_sub(visible_controls.len());
        let shown_media: Vec<DescribedElement> = self
            .media
            .iter()
            .zip(&view.media)
            .filter(|(_, bounds)| bounds.is_some())
            .take(media_budget)
            .map(|(element, _)| element.clone())
            .collect();

        let kept_media: HashSet<ElementTarget> = shown_media
            .iter()
            .filter_map(|element| element.target.clone())
            .collect();
        let mut visible = Vec::with_capacity(visible_controls.len() + shown_media.len());
        visible.extend(visible_controls);
        visible.extend(shown_media);

        let mut elements = Vec::with_capacity(self.controls.len() + self.media.len());
        elements.extend(self.controls.iter().cloned());
        elements.extend(self.media.iter().cloned());

        let mut boxes =
            Vec::with_capacity(view.marks.len() + view.media.len() + view.clickables.len());
        boxes.extend(view.marks.iter().copied());
        for (element, bounds) in self.media.iter().zip(&view.media) {
            let keep = element
                .target
                .as_ref()
                .is_some_and(|target| kept_media.contains(target));
            boxes.push(if keep { *bounds } else { None });
        }
        for clickable in &view.clickables {
            boxes.push(Some(clickable.bounds));
        }

        let clickable_role = Role::new(VISUAL_REF_ROLE).ok_or(ImageError::InvalidDimensions)?;
        let clickables: Vec<DescribedElement> = view
            .clickables
            .iter()
            .map(|clickable| DescribedElement {
                descriptor: ElementDescriptor {
                    role: clickable_role.clone(),
                    name: clickable.name.clone(),
                    path: None,
                    unique: false,
                },
                target: Some(clickable.target.clone()),
                reportable: false,
                states: Vec::new(),
            })
            .collect();

        let mut attached = Vec::with_capacity(visible.len() + clickables.len());
        attached.extend(visible.iter().cloned());
        attached.extend(clickables.iter().cloned());

        let listed = View {
            image: view.image,
            width: view.width,
            height: view.height,
            marks: boxes,
            clickables: Vec::new(),
            origin: view.origin,
            scroll: view.scroll,
            media: Vec::new(),
        };

        Ok(CapturedLook {
            survey_token: self.survey_token,
            scope,
            visible,
            elements,
            clickables,
            attached,
            listed,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CapturedLook {
    survey_token: Option<LifecycleToken>,
    scope: LookScope,
    visible: Vec<DescribedElement>,
    elements: Vec<DescribedElement>,
    clickables: Vec<DescribedElement>,
    attached: Vec<DescribedElement>,
    listed: View,
}

impl CapturedLook {
    pub fn needs_attach(&self) -> bool {
        self.survey_token.is_some() && !self.attached.is_empty()
    }

    pub fn survey_token(&self) -> Option<LifecycleToken> {
        self.survey_token
    }

    pub fn supersede(&self) -> bool {
        self.scope.is_plain_page()
    }

    pub fn attach_elements(&self) -> &[DescribedElement] {
        &self.attached
    }

    pub fn attach_targets(&self) -> Vec<ElementTarget> {
        self.attached
            .iter()
            .filter_map(|element| element.target.clone())
            .collect()
    }

    pub fn finish_with_table(
        self,
        table: &mut RefTable,
        numbers: &mut RefNumbers,
        held: &HeldRefs,
    ) -> Result<LookImage, ImageError> {
        let refs = match self.survey_token {
            Some(token) if !self.attached.is_empty() => {
                table.attach(numbers, token, &self.attached, held, self.supersede())?
            }
            Some(_) | None => Vec::new(),
        };
        let requested = self
            .scope
            .target_ref()
            .filter(|_| self.scope.has_target())
            .and_then(|target_ref| {
                table
                    .descriptor(target_ref)
                    .cloned()
                    .map(|descriptor| (target_ref, descriptor))
            });
        self.finish(&refs, requested)
    }

    pub fn finish(
        self,
        attached_refs: &[Option<Ref>],
        requested: Option<(Ref, ElementDescriptor)>,
    ) -> Result<LookImage, ImageError> {
        let mut by_target: HashMap<&ElementTarget, Option<Ref>> = HashMap::new();
        for (element, &reference) in self.visible.iter().zip(attached_refs) {
            if let Some(target) = element.target.as_ref() {
                by_target.insert(target, reference);
            }
        }
        let mut all_labels: Vec<Option<Ref>> =
            Vec::with_capacity(self.elements.len() + self.clickables.len());
        for element in &self.elements {
            let label = element
                .target
                .as_ref()
                .and_then(|target| by_target.get(target).copied().flatten());
            all_labels.push(label);
        }
        let tail = attached_refs.get(self.visible.len()..).unwrap_or_default();
        if tail.is_empty() {
            all_labels.resize(self.elements.len() + self.clickables.len(), None);
        } else {
            all_labels.extend_from_slice(tail);
        }

        let options = ScaleOptions {
            max_edge: LOOK_MAX_EDGE,
            max_zoom: if self.scope.is_plain_page() {
                1.0
            } else {
                LOOK_MAX_ZOOM
            },
            zoom_edge: Some(LOOK_ZOOM_EDGE),
        };
        let mut image = scale_view(&self.listed, options)?;

        let target_ref = self.scope.target_ref();
        let mut refs = Vec::new();
        if let Some((reference, descriptor)) = requested {
            refs.push(ImageRef {
                reference,
                role: descriptor.role,
                name: descriptor.name,
                bounds: ViewBox {
                    x: 0.0,
                    y: 0.0,
                    width: f64::from(image.width),
                    height: f64::from(image.height),
                },
            });
        }

        let descriptors = self
            .elements
            .into_iter()
            .chain(self.clickables)
            .map(|element| element.descriptor);
        for ((label, descriptor), bounds) in
            all_labels.into_iter().zip(descriptors).zip(&image.boxes)
        {
            if let (Some(reference), Some(bounds)) = (label, bounds)
                && Some(reference) != target_ref
            {
                refs.push(ImageRef {
                    reference,
                    role: descriptor.role,
                    name: descriptor.name,
                    bounds: *bounds,
                });
            }
        }
        image.refs = refs;
        Ok(image)
    }
}
