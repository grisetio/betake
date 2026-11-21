use std::collections::HashMap;

use crate::input::ElementTarget;
use crate::page::{Entry, ObservedPage};
use crate::role::Role;
use crate::table::LifecycleToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Page,
    Element,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PathStep {
    pub role: Role,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementDescriptor {
    pub role: Role,
    pub name: Option<String>,
    pub path: Option<Vec<PathStep>>,
    pub unique: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DescribedElement {
    pub descriptor: ElementDescriptor,
    pub target: Option<ElementTarget>,
    pub reportable: bool,
    pub states: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageSurvey {
    pub url: String,
    pub elements: Vec<DescribedElement>,
    pub token: LifecycleToken,
    pub frame_urls: Vec<String>,
}

pub fn survey(token: LifecycleToken, page: &ObservedPage, scope: Scope) -> PageSurvey {
    PageSurvey {
        url: page.url().to_owned(),
        elements: describe(page, scope),
        token,
        frame_urls: page
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                Entry::Frame(frame) => frame.url.clone(),
                Entry::Node(_) => None,
            })
            .collect(),
    }
}

pub(crate) fn describe(page: &ObservedPage, scope: Scope) -> Vec<DescribedElement> {
    let mut collected = Vec::new();
    let mut path: Vec<PathStep> = Vec::new();
    let mut ends: Vec<usize> = Vec::new();
    let mut frames = 0_usize;
    let mut text_at: Option<usize> = None;
    for entry in page.entries() {
        let depth = entry.depth();
        match text_at {
            Some(text) if depth > text => continue,
            Some(_) | None => text_at = None,
        }
        ends.truncate(depth);
        path.truncate(ends.last().copied().unwrap_or_default());
        match entry {
            Entry::Frame(_) => {
                path.push(PathStep {
                    role: Role::frame(),
                    name: frames.to_string(),
                });
                frames += 1;
            }
            Entry::Node(node) if node.role.is_text() => {
                text_at = Some(depth);
                continue;
            }
            Entry::Node(node) => {
                if node.target.is_some() || node.interactive || node.role.is_dialog() {
                    collected.push((node, path.clone()));
                }
                if let Some(name) = node.name.as_ref().filter(|_| !node.role.is_document()) {
                    path.push(PathStep {
                        role: node.role.clone(),
                        name: name.clone(),
                    });
                }
            }
        }
        ends.push(path.len());
    }
    let mut counts: HashMap<(&Role, Option<&str>, &[PathStep]), usize> = HashMap::new();
    for (node, path) in &collected {
        *counts
            .entry((&node.role, node.name.as_deref(), path.as_slice()))
            .or_default() += 1;
    }
    let unique: Vec<bool> = collected
        .iter()
        .map(|(node, path)| {
            scope == Scope::Page
                && counts.get(&(&node.role, node.name.as_deref(), path.as_slice())) == Some(&1)
        })
        .collect();
    collected
        .into_iter()
        .zip(unique)
        .map(|((node, path), unique)| DescribedElement {
            descriptor: ElementDescriptor {
                role: node.role.clone(),
                name: node.name.clone(),
                path: Some(path),
                unique,
            },
            target: node.target.clone(),
            reportable: node.interactive || node.role.is_dialog(),
            states: node.states.clone(),
        })
        .collect()
}
