use super::{Editing, Key};
use crate::launch::Platform;
use crate::plan;

impl From<Key> for plan::Key {
    fn from(key: Key) -> Self {
        Self {
            key: key.key.to_owned(),
            code: key.code.to_owned(),
            key_code: u32::from(key.key_code),
            location: key.location,
            shift: key.shift,
        }
    }
}

impl Editing {
    #[must_use]
    pub const fn of(platform: Platform) -> Self {
        match platform {
            Platform::MacOs => Self::Macos,
            Platform::Linux => Self::Linux,
        }
    }
}

impl plan::Keyboard for Editing {
    fn printable(&self, character: char) -> Option<plan::Key> {
        Key::printable(character).map(plan::Key::from)
    }

    fn shift(&self) -> plan::Key {
        Key::SHIFT.into()
    }

    fn paste(&self) -> Vec<plan::Key> {
        Editing::paste(*self).map(plan::Key::from).to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::Keyboard;

    #[test]
    fn the_planner_types_with_the_key_table_and_the_platform_paste() {
        let typed = Editing::Linux.printable('A').unwrap();
        assert_eq!(
            (typed.key.as_str(), typed.code.as_str(), typed.key_code),
            ("A", "KeyA", 65)
        );
        assert!(typed.shift);
        assert_eq!(Editing::Linux.printable('é'), None);
        assert_eq!(Editing::Macos.shift().code, "ShiftLeft");
        let paste: Vec<String> = Keyboard::paste(&Editing::Macos)
            .into_iter()
            .map(|key| key.key)
            .collect();
        assert_eq!(paste, ["Meta", "v"]);
        assert_eq!(Editing::of(Platform::Linux), Editing::Linux);
    }
}
