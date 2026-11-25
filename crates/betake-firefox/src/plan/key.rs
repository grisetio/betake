#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    pub key: String,
    pub code: String,
    pub key_code: u32,
    pub location: u8,
    pub shift: bool,
}

pub trait Keyboard {
    fn printable(&self, character: char) -> Option<Key>;

    fn shift(&self) -> Key;

    fn paste(&self) -> Vec<Key>;
}
