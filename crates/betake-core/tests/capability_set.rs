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
