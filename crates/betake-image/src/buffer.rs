use crate::error::ImageError;

pub(crate) fn reserved<T>(len: usize) -> Result<Vec<T>, ImageError> {
    let mut items = Vec::new();
    items
        .try_reserve_exact(len)
        .map_err(|_| ImageError::TooLarge)?;
    Ok(items)
}

pub(crate) fn filled<T: Clone>(len: usize, value: T) -> Result<Vec<T>, ImageError> {
    let mut items = reserved(len)?;
    items.resize(len, value);
    Ok(items)
}

pub(crate) fn product(sides: &[usize]) -> Result<usize, ImageError> {
    sides
        .iter()
        .try_fold(1_usize, |total, &side| total.checked_mul(side))
        .ok_or(ImageError::TooLarge)
}
