use crate::buffer::collected;
use crate::error::ImageError;

const SMALL_QUICKSORT: usize = 15;

pub(crate) fn python_sum(values: &[f64]) -> f64 {
    let Some((&first, rest)) = values.split_first() else {
        return 0.0;
    };
    let mut total = 0.0 + first;
    let mut compensation = 0.0;
    for &value in rest {
        let next = total + value;
        if total.abs() >= value.abs() {
            compensation += (total - next) + value;
        } else {
            compensation += (value - next) + total;
        }
        total = next;
    }
    if compensation != 0.0 && compensation.is_finite() {
        total += compensation;
    }
    total
}

fn less(first: f64, second: f64) -> bool {
    first < second || (second.is_nan() && !first.is_nan())
}

fn most_significant_bit(mut count: usize) -> usize {
    let mut bit = 0;
    while count > 1 {
        count >>= 1;
        bit += 1;
    }
    bit
}

fn heap_argsort(values: &[f64], order: &mut [usize]) {
    let n = order.len();
    let at = |k: usize| k - 1;
    let mut l = n >> 1;
    while l > 0 {
        let held = order[at(l)];
        let mut i = l;
        let mut j = l << 1;
        while j <= n {
            if j < n && less(values[order[at(j)]], values[order[at(j + 1)]]) {
                j += 1;
            }
            if less(values[held], values[order[at(j)]]) {
                order[at(i)] = order[at(j)];
                i = j;
                j += j;
            } else {
                break;
            }
        }
        order[at(i)] = held;
        l -= 1;
    }
    let mut n = n;
    while n > 1 {
        let held = order[at(n)];
        order[at(n)] = order[at(1)];
        n -= 1;
        let mut i = 1;
        let mut j = 2;
        while j <= n {
            if j < n && less(values[order[at(j)]], values[order[at(j + 1)]]) {
                j += 1;
            }
            if less(values[held], values[order[at(j)]]) {
                order[at(i)] = order[at(j)];
                i = j;
                j += j;
            } else {
                break;
            }
        }
        order[at(i)] = held;
    }
}

pub(crate) fn numpy_argsort(values: &[f64]) -> Result<Vec<usize>, ImageError> {
    let mut order = collected(values.len(), 0..values.len())?;
    if values.len() < 2 {
        return Ok(order);
    }
    let mut pl = 0_usize;
    let mut pr = values.len() - 1;
    let mut stack: Vec<(usize, usize, isize)> = Vec::new();
    let mut depth = 2 * most_significant_bit(values.len()) as isize;
    loop {
        if depth < 0 {
            heap_argsort(values, &mut order[pl..=pr]);
        } else {
            while pr - pl > SMALL_QUICKSORT {
                let pm = pl + ((pr - pl) >> 1);
                if less(values[order[pm]], values[order[pl]]) {
                    order.swap(pm, pl);
                }
                if less(values[order[pr]], values[order[pm]]) {
                    order.swap(pr, pm);
                }
                if less(values[order[pm]], values[order[pl]]) {
                    order.swap(pm, pl);
                }
                let pivot = values[order[pm]];
                let mut pi = pl;
                let mut pj = pr - 1;
                order.swap(pm, pj);
                loop {
                    pi += 1;
                    while less(values[order[pi]], pivot) {
                        pi += 1;
                    }
                    pj -= 1;
                    while less(pivot, values[order[pj]]) {
                        pj -= 1;
                    }
                    if pi >= pj {
                        break;
                    }
                    order.swap(pi, pj);
                }
                order.swap(pi, pr - 1);
                depth -= 1;
                if pi - pl < pr - pi {
                    stack.push((pi + 1, pr, depth));
                    pr = pi - 1;
                } else {
                    stack.push((pl, pi - 1, depth));
                    pl = pi + 1;
                }
            }
            for pi in pl + 1..=pr {
                let held = order[pi];
                let pivot = values[held];
                let mut pj = pi;
                while pj > pl && less(pivot, values[order[pj - 1]]) {
                    order[pj] = order[pj - 1];
                    pj -= 1;
                }
                order[pj] = held;
            }
        }
        let Some((left, right, saved)) = stack.pop() else {
            break;
        };
        pl = left;
        pr = right;
        depth = saved;
    }
    Ok(order)
}

#[cfg(test)]
mod tests {
    use super::{numpy_argsort, python_sum};
    use crate::error::ImageError;

    #[test]
    fn tied_keys_keep_numpy_quicksort_order() -> Result<(), ImageError> {
        let values: Vec<f64> = (0..40_u32).map(|i| f64::from((i * 7) % 3)).collect();
        assert_eq!(
            vec![
                0, 36, 33, 30, 27, 24, 21, 18, 15, 12, 39, 9, 3, 6, 25, 37, 1, 34, 31, 28, 4, 10,
                19, 16, 13, 7, 22, 14, 35, 8, 2, 32, 23, 29, 38, 26, 20, 5, 17, 11,
            ],
            numpy_argsort(&values)?
        );
        Ok(())
    }

    #[test]
    fn sum_compensates_like_cpython() {
        assert_eq!(0.2, python_sum(&[0.05, 0.1, 0.05000000000000001]));
        assert_eq!(0.0, python_sum(&[]));
        assert_eq!(1.0, python_sum(&[1e100, 1.0, -1e100]));
    }
}
