use std::collections::{HashMap, HashSet};

use crate::error::LoadError;

const DATA: &str = include_str!("../data/python-unicode.txt");
const UNICODE_VERSION: &str = "15.0.0";
const MAX_CODE_POINT: u32 = 0x10_FFFF;
const SURROGATES: (u32, u32) = (0xD800, 0xDFFF);

const HANGUL_S_BASE: u32 = 0xAC00;
const HANGUL_L_BASE: u32 = 0x1100;
const HANGUL_V_BASE: u32 = 0x1161;
const HANGUL_T_BASE: u32 = 0x11A7;
const HANGUL_L_COUNT: u32 = 19;
const HANGUL_V_COUNT: u32 = 21;
const HANGUL_T_COUNT: u32 = 28;
const HANGUL_N_COUNT: u32 = HANGUL_V_COUNT * HANGUL_T_COUNT;
const HANGUL_S_COUNT: u32 = HANGUL_L_COUNT * HANGUL_N_COUNT;

const CAPITAL_SIGMA: char = '\u{03A3}';
const SMALL_SIGMA: char = '\u{03C3}';
const FINAL_SIGMA: char = '\u{03C2}';

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnicodeVersion {
    Current,
    Unicode32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CodePointSet {
    ranges: Vec<(u32, u32)>,
}

impl CodePointSet {
    pub fn contains(&self, character: char) -> bool {
        let code = u32::from(character);
        self.ranges
            .binary_search_by(|&(first, last)| {
                if last < code {
                    std::cmp::Ordering::Less
                } else if first > code {
                    std::cmp::Ordering::Greater
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .is_ok()
    }

    pub fn scalar_ranges(&self) -> Vec<(char, char)> {
        self.ranges
            .iter()
            .flat_map(|&(first, last)| split_around_surrogates(first, last))
            .collect()
    }

    pub fn complement(&self) -> Self {
        let mut ranges = Vec::new();
        let mut next = 0;
        for &(first, last) in &self.ranges {
            if first > next {
                ranges.push((next, first - 1));
            }
            next = last + 1;
        }
        if next <= MAX_CODE_POINT {
            ranges.push((next, MAX_CODE_POINT));
        }
        Self { ranges }
    }

    pub fn from_ranges(mut ranges: Vec<(u32, u32)>) -> Self {
        ranges.sort_unstable();
        let mut merged: Vec<(u32, u32)> = Vec::with_capacity(ranges.len());
        for (first, last) in ranges {
            match merged.last_mut() {
                Some(previous) if first <= previous.1.saturating_add(1) => {
                    previous.1 = previous.1.max(last);
                }
                Some(_) | None => merged.push((first, last)),
            }
        }
        Self { ranges: merged }
    }

    pub fn union(&self, other: &Self) -> Self {
        Self::from_ranges(self.ranges.iter().chain(&other.ranges).copied().collect())
    }

    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }
}

fn split_around_surrogates(first: u32, last: u32) -> Vec<(char, char)> {
    let pieces = [
        (first, last.min(SURROGATES.0 - 1)),
        (first.max(SURROGATES.1 + 1), last),
    ];
    pieces
        .into_iter()
        .filter(|&(low, high)| low <= high)
        .filter_map(|(low, high)| Some((char::from_u32(low)?, char::from_u32(high)?)))
        .collect()
}

#[derive(Debug)]
pub struct UnicodeData {
    lower: HashMap<char, Vec<char>>,
    sigma_cased: CodePointSet,
    sigma_ignorable: CodePointSet,
    nfkd: HashMap<char, Vec<char>>,
    combining_classes: Vec<(u32, u32, u8)>,
    compositions: HashMap<(char, char), char>,
    composition_firsts: HashSet<char>,
    assigned_3_2: CodePointSet,
    nfkd_3_2: HashMap<char, Vec<char>>,
    nameprep_map: HashMap<char, Vec<char>>,
    pub nameprep_prohibited: CodePointSet,
    pub randal_3_2: CodePointSet,
    pub l_3_2: CodePointSet,
    pub decimal: CodePointSet,
    pub word: CodePointSet,
    pub space: CodePointSet,
    ignorecase: HashMap<char, Vec<char>>,
}

#[derive(Default)]
struct RangeLists {
    sigma_cased: Vec<(u32, u32)>,
    sigma_ignorable: Vec<(u32, u32)>,
    assigned_3_2: Vec<(u32, u32)>,
    nameprep_prohibited: Vec<(u32, u32)>,
    randal_3_2: Vec<(u32, u32)>,
    l_3_2: Vec<(u32, u32)>,
    decimal: Vec<(u32, u32)>,
    word: Vec<(u32, u32)>,
    space: Vec<(u32, u32)>,
}

impl UnicodeData {
    pub fn load() -> Result<Self, LoadError> {
        let mut lower = HashMap::new();
        let mut nfkd = HashMap::new();
        let mut combining_classes = Vec::new();
        let mut compositions = HashMap::new();
        let mut nfkd_3_2 = HashMap::new();
        let mut nameprep_map = HashMap::new();
        let mut ignorecase = HashMap::new();
        let mut lists = RangeLists::default();
        let mut version_seen = false;
        for (index, line) in DATA.lines().enumerate() {
            let malformed = || LoadError::UnicodeData { line: index + 1 };
            let mut fields = line.split(' ');
            let kind = fields.next().ok_or_else(malformed)?;
            let rest: Vec<&str> = fields.collect();
            match kind {
                "unicode" => {
                    if rest != [UNICODE_VERSION] {
                        return Err(malformed());
                    }
                    version_seen = true;
                }
                "lower" | "nfkd" | "nfkd_3_2" | "nameprep_map" => {
                    let (key, mapped) = rest.split_first().ok_or_else(malformed)?;
                    let key = scalar(key).ok_or_else(malformed)?;
                    let mapped = scalars(mapped).ok_or_else(malformed)?;
                    let table = match kind {
                        "lower" => &mut lower,
                        "nfkd" => &mut nfkd,
                        "nfkd_3_2" => &mut nfkd_3_2,
                        _ => &mut nameprep_map,
                    };
                    table.insert(key, mapped);
                }
                "ccc" => {
                    let [first, last, class] = rest[..] else {
                        return Err(malformed());
                    };
                    let class = class.parse().map_err(|_| malformed())?;
                    combining_classes.push((
                        code(first).ok_or_else(malformed)?,
                        code(last).ok_or_else(malformed)?,
                        class,
                    ));
                }
                "compose" => {
                    let parts = scalars(&rest).ok_or_else(malformed)?;
                    let [first, second, composite] = parts[..] else {
                        return Err(malformed());
                    };
                    compositions.insert((first, second), composite);
                }
                "ignorecase" => {
                    let (letter, variants) = rest.split_first().ok_or_else(malformed)?;
                    let mut letter_chars = letter.chars();
                    let (Some(letter), None) = (letter_chars.next(), letter_chars.next()) else {
                        return Err(malformed());
                    };
                    ignorecase.insert(letter, scalars(variants).ok_or_else(malformed)?);
                }
                _ => {
                    let [first, last] = rest[..] else {
                        return Err(malformed());
                    };
                    let range = (
                        code(first).ok_or_else(malformed)?,
                        code(last).ok_or_else(malformed)?,
                    );
                    let list = match kind {
                        "sigma_cased" => &mut lists.sigma_cased,
                        "sigma_ignorable" => &mut lists.sigma_ignorable,
                        "assigned_3_2" => &mut lists.assigned_3_2,
                        "nameprep_prohibited" => &mut lists.nameprep_prohibited,
                        "randal_3_2" => &mut lists.randal_3_2,
                        "l_3_2" => &mut lists.l_3_2,
                        "decimal" => &mut lists.decimal,
                        "word" => &mut lists.word,
                        "space" => &mut lists.space,
                        _ => return Err(malformed()),
                    };
                    list.push(range);
                }
            }
        }
        if !version_seen || ignorecase.len() != 26 {
            return Err(LoadError::UnicodeData { line: 0 });
        }
        let composition_firsts = compositions.keys().map(|&(first, _)| first).collect();
        Ok(Self {
            lower,
            sigma_cased: CodePointSet::from_ranges(lists.sigma_cased),
            sigma_ignorable: CodePointSet::from_ranges(lists.sigma_ignorable),
            nfkd,
            combining_classes,
            compositions,
            composition_firsts,
            assigned_3_2: CodePointSet::from_ranges(lists.assigned_3_2),
            nfkd_3_2,
            nameprep_map,
            nameprep_prohibited: CodePointSet::from_ranges(lists.nameprep_prohibited),
            randal_3_2: CodePointSet::from_ranges(lists.randal_3_2),
            l_3_2: CodePointSet::from_ranges(lists.l_3_2),
            decimal: CodePointSet::from_ranges(lists.decimal),
            word: CodePointSet::from_ranges(lists.word),
            space: CodePointSet::from_ranges(lists.space),
            ignorecase,
        })
    }

    pub fn lower(&self, text: &str) -> String {
        let characters: Vec<char> = text.chars().collect();
        let mut lowered = String::with_capacity(text.len());
        for (index, &character) in characters.iter().enumerate() {
            if character == CAPITAL_SIGMA {
                lowered.push(if self.final_sigma(&characters, index) {
                    FINAL_SIGMA
                } else {
                    SMALL_SIGMA
                });
            } else if let Some(mapped) = self.lower.get(&character) {
                lowered.extend(mapped);
            } else {
                lowered.push(character);
            }
        }
        lowered
    }

    fn final_sigma(&self, characters: &[char], index: usize) -> bool {
        let before = characters
            .iter()
            .take(index)
            .rev()
            .find(|&&character| !self.sigma_ignorable.contains(character));
        let Some(&before) = before else {
            return false;
        };
        if !self.sigma_cased.contains(before) {
            return false;
        }
        characters
            .iter()
            .skip(index + 1)
            .find(|&&character| !self.sigma_ignorable.contains(character))
            .is_none_or(|&after| !self.sigma_cased.contains(after))
    }

    pub fn rstrip_space<'text>(&self, text: &'text str) -> &'text str {
        text.trim_end_matches(|character| self.space.contains(character))
    }

    pub fn ignorecase_variants(&self, letter: char) -> Option<&[char]> {
        self.ignorecase.get(&letter).map(Vec::as_slice)
    }

    pub fn nameprep_mapping(&self, character: char) -> Option<&[char]> {
        self.nameprep_map.get(&character).map(Vec::as_slice)
    }

    pub fn lower_char(&self, character: char) -> Option<&[char]> {
        self.lower.get(&character).map(Vec::as_slice)
    }

    pub fn combining_class(&self, character: char) -> u8 {
        let code = u32::from(character);
        let index = self
            .combining_classes
            .partition_point(|&(_, last, _)| last < code);
        match self.combining_classes.get(index) {
            Some(&(first, _, class)) if first <= code => class,
            Some(_) | None => 0,
        }
    }

    pub fn nfkc(&self, text: &str, version: UnicodeVersion) -> String {
        let mut decomposed = Vec::with_capacity(text.len());
        for character in text.chars() {
            self.decompose(character, version, &mut decomposed);
        }
        self.reorder(&mut decomposed);
        self.compose(&decomposed).into_iter().collect()
    }

    fn decompose(&self, character: char, version: UnicodeVersion, output: &mut Vec<char>) {
        if version == UnicodeVersion::Unicode32 && !self.assigned_3_2.contains(character) {
            output.push(character);
            return;
        }
        let code = u32::from(character);
        if (HANGUL_S_BASE..HANGUL_S_BASE + HANGUL_S_COUNT).contains(&code) {
            let index = code - HANGUL_S_BASE;
            let jamo = [
                Some(HANGUL_L_BASE + index / HANGUL_N_COUNT),
                Some(HANGUL_V_BASE + (index % HANGUL_N_COUNT) / HANGUL_T_COUNT),
                (!index.is_multiple_of(HANGUL_T_COUNT))
                    .then(|| HANGUL_T_BASE + index % HANGUL_T_COUNT),
            ];
            output.extend(jamo.into_iter().flatten().filter_map(char::from_u32));
            return;
        }
        let mapped = match version {
            UnicodeVersion::Unicode32 => self
                .nfkd_3_2
                .get(&character)
                .or_else(|| self.nfkd.get(&character)),
            UnicodeVersion::Current => self.nfkd.get(&character),
        };
        match mapped {
            Some(mapped) => output.extend(mapped),
            None => output.push(character),
        }
    }

    fn reorder(&self, characters: &mut [char]) {
        let Some(&first) = characters.first() else {
            return;
        };
        let mut previous = self.combining_class(first);
        for index in 1..characters.len() {
            let current = self.combining_class(characters[index]);
            if previous == 0 || current == 0 || previous <= current {
                previous = current;
                continue;
            }
            let mut position = index;
            while position > 0 {
                characters.swap(position - 1, position);
                position -= 1;
                if position == 0 {
                    break;
                }
                let before = self.combining_class(characters[position - 1]);
                if before == 0 || before <= current {
                    break;
                }
            }
            previous = self.combining_class(characters[index]);
        }
    }

    fn compose(&self, input: &[char]) -> Vec<char> {
        let mut output = Vec::with_capacity(input.len());
        let mut skipped: Vec<usize> = Vec::new();
        let mut index = 0;
        while let Some(&character) = input.get(index) {
            if skipped.first() == Some(&index) {
                skipped.remove(0);
                index += 1;
                continue;
            }
            if let Some((syllable, consumed)) = hangul_syllable(&input[index..]) {
                output.push(syllable);
                index += consumed;
                continue;
            }
            let mut current = character;
            if self.composition_firsts.contains(&current) {
                let mut blocking_class = 0;
                for (next_index, &next) in input.iter().enumerate().skip(index + 1) {
                    let next_class = self.combining_class(next);
                    if blocking_class != 0 {
                        if next_class == 0 {
                            break;
                        }
                        if blocking_class >= next_class {
                            continue;
                        }
                    }
                    if let Some(&composite) = self.compositions.get(&(current, next)) {
                        current = composite;
                        skipped.push(next_index);
                        if !self.composition_firsts.contains(&current) {
                            break;
                        }
                        continue;
                    }
                    if next_class == 0 {
                        break;
                    }
                    blocking_class = next_class;
                }
            }
            output.push(current);
            index += 1;
        }
        output
    }
}

fn hangul_syllable(input: &[char]) -> Option<(char, usize)> {
    let leading = u32::from(*input.first()?);
    let vowel = u32::from(*input.get(1)?);
    if !(HANGUL_L_BASE..HANGUL_L_BASE + HANGUL_L_COUNT).contains(&leading)
        || !(HANGUL_V_BASE..HANGUL_V_BASE + HANGUL_V_COUNT).contains(&vowel)
    {
        return None;
    }
    let mut syllable = HANGUL_S_BASE
        + ((leading - HANGUL_L_BASE) * HANGUL_V_COUNT + (vowel - HANGUL_V_BASE)) * HANGUL_T_COUNT;
    let mut consumed = 2;
    if let Some(&trailing) = input.get(2) {
        let trailing = u32::from(trailing);
        if HANGUL_T_BASE < trailing && trailing < HANGUL_T_BASE + HANGUL_T_COUNT {
            syllable += trailing - HANGUL_T_BASE;
            consumed = 3;
        }
    }
    Some((char::from_u32(syllable)?, consumed))
}

fn code(field: &str) -> Option<u32> {
    u32::from_str_radix(field, 16)
        .ok()
        .filter(|&code| code <= MAX_CODE_POINT)
}

fn scalar(field: &str) -> Option<char> {
    char::from_u32(code(field)?)
}

fn scalars(fields: &[&str]) -> Option<Vec<char>> {
    fields.iter().map(|field| scalar(field)).collect()
}
