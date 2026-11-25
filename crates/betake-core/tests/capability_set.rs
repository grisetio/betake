use betake_core::{Capability, CapabilitySet};

#[test]
fn a_capability_set_holds_exactly_the_capabilities_it_was_given() {
    let set: CapabilitySet = [Capability::Input, Capability::Core, Capability::Input]
        .into_iter()
        .collect();
    assert_eq!(
        vec![Capability::Core, Capability::Input],
        set.iter().collect::<Vec<_>>()
    );
    assert_eq!(2, set.len());
    assert!(!set.contains(Capability::PrivateJars));
    assert!(set.intersects(CapabilitySet::EMPTY.with(Capability::Input)));
    assert!(!set.intersects(CapabilitySet::EMPTY.with(Capability::View)));
    assert!(CapabilitySet::EMPTY.is_empty());
    let all: CapabilitySet = Capability::ALL.into_iter().collect();
    assert_eq!(Capability::ALL.to_vec(), all.iter().collect::<Vec<_>>());
    for capability in Capability::ALL {
        assert_eq!(Some(capability), Capability::parse(capability.as_str()));
    }
}

#[test]
fn capabilities_are_the_adapter_schema_capabilities() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schema/adapter.json");
    let schema: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let names: Vec<&str> = schema["types"]["Capability"]["values"]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap())
        .collect();
    let ours: Vec<&str> = Capability::ALL
        .iter()
        .map(|capability| capability.as_str())
        .collect();
    assert_eq!(names, ours);
}
