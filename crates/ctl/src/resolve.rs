//! Server and group references: `id:<id>`, then the exact name (case-insensitive), then a bare number as the
//! 1-based index from `list`, then a unique name prefix, then a unique substring. `pool` limits the candidates
//! (`--group`), while indices stay global so they match what `list` printed.

#[derive(Debug, PartialEq)]
pub enum Found {
    One(usize),
    None,
    Many(Vec<usize>),
}

/// `items`: (id, name) in list order.
pub fn resolve(items: &[(&str, &str)], pool: &[usize], q: &str) -> Found {
    let q = q.trim();
    if let Some(id) = q.strip_prefix("id:") {
        return pool.iter().copied().find(|&i| items[i].0 == id).map_or(Found::None, Found::One);
    }
    let lq = q.to_lowercase();
    let pick = |f: &dyn Fn(&str) -> bool| -> Vec<usize> { pool.iter().copied().filter(|&i| f(&items[i].1.to_lowercase())).collect() };
    let one = |v: Vec<usize>| match v.len() {
        0 => None,
        1 => Some(Found::One(v[0])),
        _ => Some(Found::Many(v)),
    };
    if let Some(f) = one(pick(&|n| n == lq)) {
        return f;
    }
    if let Ok(n) = q.parse::<usize>()
        && n >= 1
        && pool.contains(&(n - 1))
    {
        return Found::One(n - 1);
    }
    one(pick(&|n| n.starts_with(&lq))).or_else(|| one(pick(&|n| n.contains(&lq)))).unwrap_or(Found::None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_and_ambiguity() {
        let items = [("1", "Frankfurt 1"), ("2", "Frankfurt 2"), ("3", "Amsterdam"), ("10", "Office"), ("11", "2"), ("12", "frankfurt 1")];
        let all: Vec<usize> = (0..items.len()).collect();
        assert_eq!(resolve(&items, &all, "id:10"), Found::One(3));
        assert_eq!(resolve(&items, &all, "id:99"), Found::None);
        // exact names beat the index; two exact matches (case-insensitive) are ambiguous
        assert_eq!(resolve(&items, &all, "2"), Found::One(4));
        assert_eq!(resolve(&items, &all, "FRANKFURT 1"), Found::Many(vec![0, 5]));
        assert_eq!(resolve(&items, &all, "3"), Found::One(2));
        assert_eq!(resolve(&items, &all, "ams"), Found::One(2));
        assert_eq!(resolve(&items, &all, "frank"), Found::Many(vec![0, 1, 5]));
        assert_eq!(resolve(&items, &all, "ffice"), Found::One(3));
        assert_eq!(resolve(&items, &all, "tokyo"), Found::None);
        // a group scope narrows names; an index outside it doesn't resolve
        assert_eq!(resolve(&items, &[1, 2], "frank"), Found::One(1));
        assert_eq!(resolve(&items, &[1, 2], "4"), Found::None);
        assert_eq!(resolve(&items, &all, "0"), Found::None);
    }
}
