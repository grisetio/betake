use betake_journal::Uuid;

const VERSION_BYTE: usize = 6;
const VARIANT_BYTE: usize = 8;

pub fn random_uuid() -> Result<Uuid, getrandom::Error> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes)?;
    bytes[VERSION_BYTE] = (bytes[VERSION_BYTE] & 0x0f) | 0x40;
    bytes[VARIANT_BYTE] = (bytes[VARIANT_BYTE] & 0x3f) | 0x80;
    Ok(Uuid::from_u128(u128::from_be_bytes(bytes)))
}
