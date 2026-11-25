use crate::error::ImageError;

pub(crate) fn reserved<T>(len: usize) -> Result<Vec<T>, ImageError> {
    let mut items = Vec::new();
    items
        .try_reserve_exact(len)
        .map_err(|_| ImageError::TooLarge)?;
    Ok(items)
}

pub(crate) fn room(bytes: usize) -> Result<(), ImageError> {
    reserved::<u8>(bytes).map(drop)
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

pub(crate) fn collected<T>(
    len: usize,
    items: impl IntoIterator<Item = T>,
) -> Result<Vec<T>, ImageError> {
    let mut out = reserved(len)?;
    out.extend(items.into_iter().take(len));
    Ok(out)
}

pub(crate) fn copied<T: Clone>(items: &[T]) -> Result<Vec<T>, ImageError> {
    let mut out = reserved(items.len())?;
    out.extend_from_slice(items);
    Ok(out)
}

pub(crate) fn sized<T: Clone>(items: &mut Vec<T>, len: usize, value: T) -> Result<(), ImageError> {
    items
        .try_reserve_exact(len.saturating_sub(items.len()))
        .map_err(|_| ImageError::TooLarge)?;
    items.resize(len, value);
    Ok(())
}

pub(crate) fn at_least<T: Clone>(
    items: &mut Vec<T>,
    len: usize,
    value: T,
) -> Result<(), ImageError> {
    if items.len() < len {
        sized(items, len, value)?;
    }
    Ok(())
}

pub(crate) fn pushed<T>(items: &mut Vec<T>, item: T) -> Result<(), ImageError> {
    items.try_reserve(1).map_err(|_| ImageError::TooLarge)?;
    items.push(item);
    Ok(())
}
