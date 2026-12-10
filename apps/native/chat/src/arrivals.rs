use std::collections::HashSet;

#[derive(Default)]
pub struct Arrivals {
    known: HashSet<String>,
    fresh: HashSet<String>,
}

impl Arrivals {
    pub fn update<'a>(&mut self, keys: impl IntoIterator<Item = &'a str>) {
        let keys: Vec<&str> = keys.into_iter().collect();
        let last_known = keys.iter().rposition(|key| self.known.contains(*key));
        let Some(last_known) = last_known else {
            self.known = keys.iter().map(|key| key.to_string()).collect();
            self.fresh.clear();
            return;
        };
        for (ix, key) in keys.iter().enumerate() {
            if self.known.insert(key.to_string()) && ix > last_known {
                self.fresh.insert(key.to_string());
            }
        }
    }

    pub fn is_fresh(&self, key: &str) -> bool {
        self.fresh.contains(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh(arrivals: &Arrivals, keys: &[&str]) -> Vec<String> {
        keys.iter()
            .filter(|key| arrivals.is_fresh(key))
            .map(|key| key.to_string())
            .collect()
    }

    #[test]
    fn the_first_load_and_a_switch_do_not_animate() {
        let mut arrivals = Arrivals::default();
        arrivals.update(["a", "b"]);
        assert!(fresh(&arrivals, &["a", "b"]).is_empty());
        arrivals.update(["x", "y"]);
        assert!(fresh(&arrivals, &["x", "y"]).is_empty());
    }

    #[test]
    fn rows_appended_later_animate_and_stay_marked() {
        let mut arrivals = Arrivals::default();
        arrivals.update(["a", "b"]);
        arrivals.update(["a", "b", "c"]);
        arrivals.update(["a", "b", "c"]);
        assert_eq!(fresh(&arrivals, &["a", "b", "c"]), ["c"]);
    }

    #[test]
    fn older_history_loaded_above_does_not_animate() {
        let mut arrivals = Arrivals::default();
        arrivals.update(["c", "d"]);
        arrivals.update(["a", "b", "c", "d"]);
        assert!(fresh(&arrivals, &["a", "b", "c", "d"]).is_empty());
    }
}
