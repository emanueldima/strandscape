use std::{collections::VecDeque, rc::Rc};

pub(super) struct Cache<K, V> {
    capacity: usize,
    entries: VecDeque<(K, Rc<V>)>,
}

impl<K: PartialEq, V> Cache<K, V> {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            capacity,
            entries: VecDeque::new(),
        }
    }

    pub(super) fn get(&mut self, key: &K) -> Option<Rc<V>> {
        let index = self.entries.iter().position(|(entry, _)| entry == key)?;
        let entry = self.entries.remove(index)?;
        let value = Rc::clone(&entry.1);
        self.entries.push_back(entry);
        Some(value)
    }

    pub(super) fn insert(&mut self, key: K, value: Rc<V>) {
        self.entries.retain(|(entry, _)| entry != &key);
        self.entries.push_back((key, value));

        // Keep recent entries; callers can retain evicted values through Rc.
        while self.entries.len() > self.capacity {
            self.entries.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retains_recent_entries() {
        let mut cache = Cache::new(2);
        let first = Rc::new(10);
        cache.insert(1, Rc::clone(&first));
        cache.insert(2, Rc::new(20));
        assert!(Rc::ptr_eq(&cache.get(&1).unwrap(), &first));
        cache.insert(3, Rc::new(30));
        assert!(cache.get(&2).is_none());
        assert_eq!(*first, 10);

        cache.insert(1, Rc::new(11));
        assert_eq!(*cache.get(&1).unwrap(), 11);
        assert_eq!(*cache.get(&3).unwrap(), 30);
    }
}
