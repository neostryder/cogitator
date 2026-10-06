/// The memory ledger: what is loaded, what it costs, and what may be evicted to admit something new.
/// Lower `priority` numbers are more important. A model with requests in flight is never evicted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub mb: u64,
    pub priority: u8,
    pub last_used: u64,
    pub in_flight: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Admission {
    Fits,
    Evict(Vec<String>),
    NoCapacity,
}

#[derive(Debug, Default)]
pub struct Ledger {
    budget_mb: u64,
    entries: Vec<Entry>,
}

impl Ledger {
    pub fn new(budget_mb: u64) -> Self {
        Self { budget_mb, entries: Vec::new() }
    }

    pub fn budget_mb(&self) -> u64 {
        self.budget_mb
    }

    pub fn used_mb(&self) -> u64 {
        self.entries.iter().map(|e| e.mb).sum()
    }

    pub fn free_mb(&self) -> u64 {
        self.budget_mb.saturating_sub(self.used_mb())
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|e| e.id == id)
    }

    /// Decides whether `mb` fits now, or which loaded models would have to go first.
    /// Only models that are no more important than the newcomer and idle are candidates;
    /// the least important go first, and among equals the least recently used.
    pub fn plan(&self, id: &str, mb: u64, priority: u8) -> Admission {
        if self.entries.iter().any(|e| e.id == id) {
            return Admission::Fits;
        }
        if mb > self.budget_mb {
            return Admission::NoCapacity;
        }
        let mut free = self.free_mb();
        if free >= mb {
            return Admission::Fits;
        }
        let mut candidates: Vec<&Entry> = self
            .entries
            .iter()
            .filter(|e| e.in_flight == 0 && e.priority >= priority)
            .collect();
        candidates.sort_by(|a, b| b.priority.cmp(&a.priority).then(a.last_used.cmp(&b.last_used)));
        let mut evict = Vec::new();
        for c in candidates {
            evict.push(c.id.clone());
            free += c.mb;
            if free >= mb {
                return Admission::Evict(evict);
            }
        }
        Admission::NoCapacity
    }

    pub fn add(&mut self, entry: Entry) {
        self.entries.retain(|e| e.id != entry.id);
        self.entries.push(entry);
    }

    pub fn remove(&mut self, id: &str) {
        self.entries.retain(|e| e.id != id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(id: &str, mb: u64, priority: u8, last_used: u64) -> Entry {
        Entry { id: id.into(), mb, priority, last_used, in_flight: 0 }
    }

    #[test]
    fn fits_when_free() {
        let mut l = Ledger::new(7000);
        l.add(e("a", 3000, 1, 1));
        assert_eq!(l.plan("b", 3000, 1), Admission::Fits);
        assert_eq!(l.free_mb(), 4000);
    }

    #[test]
    fn evicts_least_important_then_oldest() {
        let mut l = Ledger::new(7000);
        l.add(e("chat", 4000, 0, 5));
        l.add(e("embed", 1500, 1, 3));
        l.add(e("whisper", 1500, 1, 9));
        assert_eq!(l.plan("image", 3000, 2), Admission::NoCapacity);
        assert_eq!(l.plan("big", 3000, 1), Admission::Evict(vec!["embed".into(), "whisper".into()]));
    }

    #[test]
    fn never_evicts_busy_or_more_important() {
        let mut l = Ledger::new(6000);
        l.add(e("chat", 3000, 0, 1));
        let mut busy = e("batch", 3000, 2, 1);
        busy.in_flight = 1;
        l.add(busy);
        assert_eq!(l.plan("x", 2000, 1), Admission::NoCapacity);
        l.get_mut("batch").unwrap().in_flight = 0;
        assert_eq!(l.plan("x", 2000, 1), Admission::Evict(vec!["batch".into()]));
    }

    #[test]
    fn rejects_larger_than_budget() {
        let l = Ledger::new(4000);
        assert_eq!(l.plan("huge", 5000, 0), Admission::NoCapacity);
    }
}
