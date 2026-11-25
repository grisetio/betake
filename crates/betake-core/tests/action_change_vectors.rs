#[cfg(test)]
mod vectors;

#[cfg(test)]
mod replay {
    use crate::vectors;
    use std::collections::BTreeMap;

    use betake_core::action_changes::{Change, DiffError, diff_elements};
    use betake_observation::{
        DescribedElement, ElementDescriptor, ElementTarget, ObservedPage, PageSnapshot, PathStep,
        RefTable, Role, Scope, SnapshotDocument, SnapshotEntry, SnapshotFrame, SnapshotNode,
        survey,
    };
    use serde_json::{Value, json};

    fn text(value: &Value) -> String {
        value.as_str().unwrap().to_owned()
    }

    fn optional(value: &Value) -> Option<String> {
        value.as_str().map(str::to_owned)
    }

    fn target(value: &Value) -> Option<ElementTarget> {
        value
            .as_str()
            .map(|token| ElementTarget::new(token).unwrap())
    }

    fn index(value: &Value) -> usize {
        usize::try_from(value.as_u64().unwrap()).unwrap()
    }

    fn element(value: &Value) -> DescribedElement {
        DescribedElement {
            descriptor: ElementDescriptor {
                role: Role::new(text(&value["role"])).unwrap(),
                name: optional(&value["name"]),
                path: value["path"].as_array().map(|steps| {
                    steps
                        .iter()
                        .map(|step| PathStep {
                            role: Role::new(text(&step[0])).unwrap(),
                            name: text(&step[1]),
                        })
                        .collect()
                }),
                unique: value["unique"].as_bool().unwrap(),
            },
            target: target(&value["target"]),
            reportable: value["reportable"].as_bool().unwrap(),
            states: vectors::entries(value, "states").iter().map(text).collect(),
        }
    }

    fn element_entry(element: &DescribedElement) -> Value {
        json!({
            "role": element.descriptor.role.as_str(),
            "name": element.descriptor.name,
            "path": element.descriptor.path.as_ref().map(|path| {
                path.iter()
                    .map(|step| json!([step.role.as_str(), step.name]))
                    .collect::<Vec<_>>()
            }),
            "unique": element.descriptor.unique,
            "reportable": element.reportable,
            "states": element.states,
            "target": element.target.as_ref().map(ElementTarget::as_str),
        })
    }

    fn page(value: &Value) -> PageSnapshot {
        let entries = vectors::entries(&value["document"], "entries")
            .iter()
            .map(|entry| {
                let depth = entry["depth"].as_i64().unwrap();
                if entry["kind"] == "frame" {
                    SnapshotEntry::Frame(SnapshotFrame {
                        depth,
                        loaded: entry["loaded"].as_bool().unwrap(),
                        target: target(&entry["target"]),
                        url: optional(&entry["url"]),
                    })
                } else {
                    SnapshotEntry::Node(SnapshotNode {
                        depth,
                        role: text(&entry["role"]),
                        name: optional(&entry["name"]),
                        states: vectors::entries(entry, "states").iter().map(text).collect(),
                        target: target(&entry["target"]),
                        interactive: entry["interactive"].as_bool().unwrap(),
                    })
                }
            })
            .collect();
        PageSnapshot {
            url: text(&value["url"]),
            document: SnapshotDocument { entries },
        }
    }

    fn changes(changes: &[Change<'_>], elements: &[DescribedElement]) -> Value {
        changes
            .iter()
            .map(|change| {
                let at = elements
                    .iter()
                    .position(|element| std::ptr::eq(element, change.element))
                    .unwrap();
                json!({
                    "index": at,
                    "among": change.among.get(),
                    "restored": change.restored,
                })
            })
            .collect()
    }

    #[test]
    fn diffs_report_what_python_reports() {
        let vectors = vectors::load("action-changes.json").unwrap();
        let cases = vectors::entries(&vectors, "diffs");
        assert!(!cases.is_empty());
        for case in cases {
            let before: Vec<DescribedElement> = vectors::entries(case, "before")
                .iter()
                .map(element)
                .collect();
            let after: Vec<DescribedElement> = vectors::entries(case, "after")
                .iter()
                .map(element)
                .collect();
            let same: BTreeMap<usize, usize> = vectors::entries(case, "same")
                .iter()
                .map(|pair| (index(&pair[0]), index(&pair[1])))
                .collect();
            let diff = diff_elements(&before, &after, &same);
            if case["raises"] == "IndexError" {
                let outside = same
                    .iter()
                    .find(|&(&index, &matched)| index >= after.len() || matched >= before.len())
                    .map(|(&after, &before)| DiffError::PairOutOfRange { after, before });
                assert_eq!(diff.err(), outside, "{}", case["name"]);
                assert!(outside.is_some(), "{}", case["name"]);
                continue;
            }
            let diff = diff.unwrap();
            assert_eq!(
                (
                    changes(&diff.appeared, &after),
                    changes(&diff.disappeared, &before)
                ),
                (case["appeared"].clone(), case["disappeared"].clone()),
                "{}",
                case["name"]
            );
        }
    }

    #[test]
    fn pages_are_described_as_python_describes_them() {
        let vectors = vectors::load("action-changes.json").unwrap();
        let cases = vectors::entries(&vectors, "described");
        assert!(!cases.is_empty());
        for case in cases {
            let observed = ObservedPage::check(page(&case["page"])).unwrap();
            let scope = if case["whole"].as_bool().unwrap() {
                Scope::Page
            } else {
                Scope::Element
            };
            let surveyed = survey(RefTable::default().token(), &observed, scope);
            let described: Vec<Value> = surveyed.elements.iter().map(element_entry).collect();
            assert_eq!(
                Value::Array(described),
                case["elements"],
                "{}",
                case["name"]
            );
        }
    }
}
