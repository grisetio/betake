use betake_protocol::JsonString;

const SPACE: &[(u32, u32)] = &[
    (0x0009, 0x000d),
    (0x001c, 0x0020),
    (0x0085, 0x0085),
    (0x00a0, 0x00a0),
    (0x1680, 0x1680),
    (0x2000, 0x200a),
    (0x2028, 0x2029),
    (0x202f, 0x202f),
    (0x205f, 0x205f),
    (0x3000, 0x3000),
];

fn within(ranges: &[(u32, u32)], code_point: u32) -> bool {
    let index = ranges.partition_point(|&(_, last)| last < code_point);
    ranges
        .get(index)
        .is_some_and(|&(first, _)| first <= code_point)
}

pub fn is_space(code_point: u32) -> bool {
    within(SPACE, code_point)
}

pub fn code_points(text: &JsonString) -> impl Iterator<Item = u32> {
    char::decode_utf16(text.units().iter().copied()).map(|decoded| {
        decoded.map_or_else(
            |unpaired| u32::from(unpaired.unpaired_surrogate()),
            u32::from,
        )
    })
}
