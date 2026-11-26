pub(crate) fn fsum(values: impl IntoIterator<Item = f64>) -> f64 {
    let mut partials: Vec<f64> = Vec::new();
    for value in values {
        let mut x = value;
        let mut kept = 0;
        for index in 0..partials.len() {
            let mut y = partials.get(index).copied().unwrap_or_default();
            if x.abs() < y.abs() {
                std::mem::swap(&mut x, &mut y);
            }
            let high = x + y;
            let low = y - (high - x);
            if low != 0.0 {
                if let Some(slot) = partials.get_mut(kept) {
                    *slot = low;
                }
                kept += 1;
            }
            x = high;
        }
        partials.truncate(kept);
        if x != 0.0 {
            partials.push(x);
        }
    }
    let Some(mut high) = partials.pop() else {
        return 0.0;
    };
    let mut low = 0.0;
    while let Some(y) = partials.pop() {
        let x = high;
        high = x + y;
        low = y - (high - x);
        if low != 0.0 {
            break;
        }
    }
    if let Some(&next) = partials.last()
        && ((low < 0.0 && next < 0.0) || (low > 0.0 && next > 0.0))
    {
        let y = low * 2.0;
        let x = high + y;
        if y == x - high {
            high = x;
        }
    }
    high
}

pub(crate) fn sum(values: impl IntoIterator<Item = f64>) -> f64 {
    let mut values = values.into_iter();
    let Some(first) = values.next() else {
        return 0.0;
    };
    let mut total = 0.0 + first;
    let mut compensation = 0.0;
    for x in values {
        let next = total + x;
        if total.abs() >= x.abs() {
            compensation += (total - next) + x;
        } else {
            compensation += (x - next) + total;
        }
        total = next;
    }
    if compensation != 0.0 && compensation.is_finite() {
        total += compensation;
    }
    total
}

pub(crate) fn round_to_thousandths(value: f64) -> f64 {
    format!("{value:.3}").parse().unwrap_or(value)
}

pub(crate) fn larger(first: f64, second: f64) -> f64 {
    if second > first { second } else { first }
}

pub(crate) fn smaller(first: f64, second: f64) -> f64 {
    if second < first { second } else { first }
}

#[cfg(test)]
mod tests {
    use super::{fsum, round_to_thousandths, sum};

    #[test]
    fn fsum_rounds_the_exact_total_once() {
        assert_eq!(1.0, fsum([0.1; 10]));
        assert_eq!(1.0000000000000002e16, fsum([1e-16, 1.0, 1e16]));
        assert_eq!(0.0_f64.to_bits(), fsum([-0.0, -0.0]).to_bits());
    }

    #[test]
    fn sum_compensates_as_python_3_12_does() {
        assert_eq!(1.0, sum([0.1; 10]));
        assert_eq!(0.0_f64.to_bits(), sum([-0.0]).to_bits());
    }

    #[test]
    fn rounding_to_thousandths_keeps_the_even_digit_on_an_exact_tie() {
        assert_eq!(0.062, round_to_thousandths(0.0625));
        assert_eq!(2.001, round_to_thousandths(2.0005));
    }
}
