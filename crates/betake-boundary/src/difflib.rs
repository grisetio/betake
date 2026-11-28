use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tag {
    Equal,
    Replace,
    Delete,
    Insert,
}

pub type Opcode = (Tag, usize, usize, usize, usize);

pub struct SequenceMatcher<'a> {
    a: &'a [String],
    b: &'a [String],
    b2j: HashMap<&'a str, Vec<usize>>,
}

impl<'a> SequenceMatcher<'a> {
    pub fn new(a: &'a [String], b: &'a [String], autojunk: bool) -> Self {
        let mut b2j: HashMap<&str, Vec<usize>> = HashMap::new();
        for (index, element) in b.iter().enumerate() {
            b2j.entry(element.as_str()).or_default().push(index);
        }
        if autojunk && b.len() >= 200 {
            let test = b.len() / 100 + 1;
            let popular: HashSet<&str> = b2j
                .iter()
                .filter(|(_, indices)| indices.len() > test)
                .map(|(element, _)| *element)
                .collect();
            for element in popular {
                b2j.remove(element);
            }
        }
        Self { a, b, b2j }
    }

    fn same(&self, i: usize, j: usize) -> bool {
        self.a
            .get(i)
            .is_some_and(|left| self.b.get(j) == Some(left))
    }

    fn longest_match(
        &self,
        alo: usize,
        ahi: usize,
        blo: usize,
        bhi: usize,
    ) -> (usize, usize, usize) {
        let (mut besti, mut bestj, mut bestsize) = (alo, blo, 0);
        let mut j2len: HashMap<usize, usize> = HashMap::new();
        for i in alo..ahi {
            let mut next: HashMap<usize, usize> = HashMap::new();
            let found = self
                .a
                .get(i)
                .and_then(|element| self.b2j.get(element.as_str()));
            for &j in found.into_iter().flatten() {
                if j < blo {
                    continue;
                }
                if j >= bhi {
                    break;
                }
                let k = j
                    .checked_sub(1)
                    .and_then(|before| j2len.get(&before))
                    .copied()
                    .unwrap_or(0)
                    + 1;
                next.insert(j, k);
                if k > bestsize {
                    besti = i + 1 - k;
                    bestj = j + 1 - k;
                    bestsize = k;
                }
            }
            j2len = next;
        }
        while besti > alo && bestj > blo && self.same(besti - 1, bestj - 1) {
            besti -= 1;
            bestj -= 1;
            bestsize += 1;
        }
        while besti + bestsize < ahi
            && bestj + bestsize < bhi
            && self.same(besti + bestsize, bestj + bestsize)
        {
            bestsize += 1;
        }
        (besti, bestj, bestsize)
    }

    fn matching_blocks(&self) -> Vec<(usize, usize, usize)> {
        let mut queue = vec![(0, self.a.len(), 0, self.b.len())];
        let mut blocks = Vec::new();
        while let Some((alo, ahi, blo, bhi)) = queue.pop() {
            let (i, j, k) = self.longest_match(alo, ahi, blo, bhi);
            if k > 0 {
                blocks.push((i, j, k));
                if alo < i && blo < j {
                    queue.push((alo, i, blo, j));
                }
                if i + k < ahi && j + k < bhi {
                    queue.push((i + k, ahi, j + k, bhi));
                }
            }
        }
        blocks.sort_unstable();
        let (mut i1, mut j1, mut k1) = (0, 0, 0);
        let mut collapsed = Vec::new();
        for (i2, j2, k2) in blocks {
            if i1 + k1 == i2 && j1 + k1 == j2 {
                k1 += k2;
            } else {
                if k1 > 0 {
                    collapsed.push((i1, j1, k1));
                }
                (i1, j1, k1) = (i2, j2, k2);
            }
        }
        if k1 > 0 {
            collapsed.push((i1, j1, k1));
        }
        collapsed.push((self.a.len(), self.b.len(), 0));
        collapsed
    }

    pub fn opcodes(&self) -> Vec<Opcode> {
        let (mut i, mut j) = (0, 0);
        let mut answer = Vec::new();
        for (ai, bj, size) in self.matching_blocks() {
            let tag = match (i < ai, j < bj) {
                (true, true) => Some(Tag::Replace),
                (true, false) => Some(Tag::Delete),
                (false, true) => Some(Tag::Insert),
                (false, false) => None,
            };
            if let Some(tag) = tag {
                answer.push((tag, i, ai, j, bj));
            }
            (i, j) = (ai + size, bj + size);
            if size > 0 {
                answer.push((Tag::Equal, ai, i, bj, j));
            }
        }
        answer
    }

    pub fn grouped_opcodes(&self, n: usize) -> Vec<Vec<Opcode>> {
        let mut codes = self.opcodes();
        if codes.is_empty() {
            codes.push((Tag::Equal, 0, 1, 0, 1));
        }
        if let Some(first) = codes.first_mut()
            && first.0 == Tag::Equal
        {
            let (tag, i1, i2, j1, j2) = *first;
            *first = (
                tag,
                i1.max(i2.saturating_sub(n)),
                i2,
                j1.max(j2.saturating_sub(n)),
                j2,
            );
        }
        if let Some(last) = codes.last_mut()
            && last.0 == Tag::Equal
        {
            let (tag, i1, i2, j1, j2) = *last;
            *last = (tag, i1, i2.min(i1 + n), j1, j2.min(j1 + n));
        }
        let mut groups = Vec::new();
        let mut group = Vec::new();
        for (tag, mut i1, i2, mut j1, j2) in codes {
            if tag == Tag::Equal && i2 - i1 > 2 * n {
                group.push((tag, i1, i2.min(i1 + n), j1, j2.min(j1 + n)));
                groups.push(std::mem::take(&mut group));
                i1 = i1.max(i2.saturating_sub(n));
                j1 = j1.max(j2.saturating_sub(n));
            }
            group.push((tag, i1, i2, j1, j2));
        }
        if !group.is_empty()
            && !(group.len() == 1 && group.first().is_some_and(|code| code.0 == Tag::Equal))
        {
            groups.push(group);
        }
        groups
    }
}

fn unified_range(start: usize, stop: usize) -> String {
    let length = stop - start;
    let beginning = start + 1;
    match length {
        1 => beginning.to_string(),
        0 => format!("{},0", beginning - 1),
        _ => format!("{beginning},{length}"),
    }
}

pub fn unified_diff(a: &[String], b: &[String], n: usize, lineterm: &str) -> Vec<String> {
    let mut lines = Vec::new();
    for group in SequenceMatcher::new(a, b, true).grouped_opcodes(n) {
        if lines.is_empty() {
            lines.push(format!("--- {lineterm}"));
            lines.push(format!("+++ {lineterm}"));
        }
        let (Some(first), Some(last)) = (group.first(), group.last()) else {
            continue;
        };
        lines.push(format!(
            "@@ -{} +{} @@{lineterm}",
            unified_range(first.1, last.2),
            unified_range(first.3, last.4)
        ));
        for (tag, i1, i2, j1, j2) in group {
            let left = a.get(i1..i2).unwrap_or_default();
            let right = b.get(j1..j2).unwrap_or_default();
            match tag {
                Tag::Equal => lines.extend(left.iter().map(|line| format!(" {line}"))),
                Tag::Delete => lines.extend(left.iter().map(|line| format!("-{line}"))),
                Tag::Insert => lines.extend(right.iter().map(|line| format!("+{line}"))),
                Tag::Replace => {
                    lines.extend(left.iter().map(|line| format!("-{line}")));
                    lines.extend(right.iter().map(|line| format!("+{line}")));
                }
            }
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::unified_diff;

    fn lines(text: &str) -> Vec<String> {
        text.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn the_diff_matches_python_difflib() {
        assert_eq!(
            unified_diff(
                &lines("a b c d e f g h"),
                &lines("a b x d e f g y h"),
                1,
                ""
            ),
            [
                "--- ",
                "+++ ",
                "@@ -2,3 +2,3 @@",
                " b",
                "-c",
                "+x",
                " d",
                "@@ -7,2 +7,3 @@",
                " g",
                "+y",
                " h"
            ]
        );
        assert!(unified_diff(&lines("a b"), &lines("a b"), 1, "").is_empty());
        assert_eq!(
            unified_diff(&lines("a"), &[], 1, "\n"),
            ["--- \n", "+++ \n", "@@ -1 +0,0 @@\n", "-a"]
        );
    }

    #[test]
    fn popular_lines_are_junk_only_in_long_sequences() {
        let mut a: Vec<String> = (0..250).map(|_| "x".to_owned()).collect();
        let mut b = a.clone();
        a.push("end".to_owned());
        b.insert(0, "start".to_owned());
        let diff = unified_diff(&a, &b, 1, "");
        assert_eq!(diff.get(2).map(String::as_str), Some("@@ -1,251 +1,251 @@"));
    }
}
