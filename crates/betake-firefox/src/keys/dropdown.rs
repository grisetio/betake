use std::iter::repeat_n;

use super::Key;
use super::text::folded_starts_with_ascii;

const EDGE_SAVING: usize = 8;

#[must_use]
pub fn dropdown_keys(order: &[i64], active: Option<i64>, goal: i64) -> Option<Vec<Key>> {
    let rank = order.iter().position(|index| *index == goal)?;
    let from_end = order.len() - 1 - rank;
    let edge: Vec<Key> = if rank <= from_end {
        [Key::HOME]
            .into_iter()
            .chain(repeat_n(Key::ARROW_DOWN, rank))
            .collect()
    } else {
        [Key::END]
            .into_iter()
            .chain(repeat_n(Key::ARROW_UP, from_end))
            .collect()
    };
    let Some(active) = active else {
        return Some(edge);
    };
    let below = order
        .iter()
        .filter(|index| active < **index && **index <= goal)
        .count();
    let above = order
        .iter()
        .filter(|index| goal <= **index && **index < active)
        .count();
    if below + above <= edge.len() + EDGE_SAVING {
        Some(
            repeat_n(Key::ARROW_DOWN, below)
                .chain(repeat_n(Key::ARROW_UP, above))
                .collect(),
        )
    } else {
        Some(edge)
    }
}

#[must_use]
pub fn typeahead_prefix(choices: &[(i64, &str)], goal: i64) -> Option<String> {
    let (_, label) = choices.iter().rev().find(|(index, _)| *index == goal)?;
    let typable = |character: char| {
        Key::printable(character).is_some() && !matches!(character, '\t' | '\n' | '\r')
    };
    if !label.chars().all(typable) {
        return None;
    }
    let mut prefix = String::new();
    let mut folded = String::new();
    for character in label.chars() {
        prefix.push(character);
        folded.push(character.to_ascii_lowercase());
        let shared = choices
            .iter()
            .any(|(index, other)| *index != goal && folded_starts_with_ascii(other, &folded));
        if !shared {
            return Some(prefix);
        }
    }
    None
}
