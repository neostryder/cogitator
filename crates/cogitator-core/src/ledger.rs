/// The memory ledger: what is loaded, what it costs, and what may be evicted to admit something new.
/// Lower `priority` numbers are more important. Interactive work may displace automated leases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub mb: u64,
    pub priority: u8,
    pub last_used: u64,
    pub in_flight: u32,
    pub interactive_in_flight: u32,
    pub resident: bool,
    /// Kept loaded while nothing needs the memory: idle warm models are victims for any newcomer that is not Low class,
    /// whatever their priority, and the manager brings them back when the pressure passes.
    pub warm: bool,
    pub draining: bool,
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
    residents: Vec<(String, u64)>,
    /// Memory set aside for programs outside the ledger.
    leased_mb: u64,
    /// Engines that use none of the memory set aside.
    lease_exempt: Vec<String>,
}

impl Ledger {
    pub fn new(budget_mb: u64) -> Self {
        Self { budget_mb, entries: Vec::new(), residents: Vec::new(), leased_mb: 0, lease_exempt: Vec::new() }
    }

    pub fn budget_mb(&self) -> u64 {
        self.budget_mb
    }

    pub fn set_leased(&mut self, mb: u64, exempt: Vec<String>) {
        self.leased_mb = mb;
        self.lease_exempt = exempt;
    }

    pub fn leased_mb(&self) -> u64 {
        self.leased_mb
    }

    pub fn set_residents(&mut self, residents: Vec<(String, u64)>) {
        self.residents = residents;
    }

    pub fn residents_mb(&self) -> u64 {
        self.residents.iter().map(|(_, mb)| mb).sum()
    }

    pub fn reserved_mb(&self) -> u64 {
        self.reserved_except("")
    }

    fn reserved_except(&self, id: &str) -> u64 {
        // Resident engines normally have room kept for them even when they are not loaded. A lease suspends that,
        // because the missing engine may be the one that was unloaded to make room for the lease.
        if self.leased_mb > 0 {
            return 0;
        }
        self.residents.iter().filter(|(resident, _)| resident != id && !self.entries.iter().any(|e| &e.id == resident)).map(|(_, mb)| mb).sum()
    }

    pub fn used_mb(&self) -> u64 {
        self.entries.iter().map(|e| e.mb).sum()
    }

    pub fn free_mb(&self) -> u64 {
        self.budget_mb.saturating_sub(self.used_mb()).saturating_sub(self.leased_mb)
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|e| e.id == id)
    }

    /// Decides whether `mb` fits now, or which loaded models would have to go first.
    /// Normal admission only considers idle models that are no more important than the newcomer.
    pub fn plan(&self, id: &str, mb: u64, priority: u8) -> Admission {
        self.plan_for(id, mb, priority, crate::keys::Class::Normal)
    }

    pub fn plan_for(&self, id: &str, mb: u64, priority: u8, class: crate::keys::Class) -> Admission {
        self.plan_reclaiming(id, mb, priority, class, 0)
    }

    /// Like `plan_for`, and when the card holds less than the ledger believes (a desktop, a game, another program), also
    /// frees at least `reclaim_mb` more by evicting idle models in the usual order. That part is best effort: when the
    /// victims cannot cover it the plan still stands, since the ledger's own accounting says the load fits.
    pub fn plan_reclaiming(&self, id: &str, mb: u64, priority: u8, class: crate::keys::Class, reclaim_mb: u64) -> Admission {
        use crate::keys::Class;
        if self.entries.iter().any(|e| e.id == id) {
            return Admission::Fits;
        }
        let leased = if self.lease_exempt.iter().any(|e| e == id) { 0 } else { self.leased_mb };
        let reserved = self.reserved_except(id).saturating_add(leased);
        if mb > self.budget_mb.saturating_sub(reserved) || reserved > self.budget_mb {
            return Admission::NoCapacity;
        }
        let needed = self.used_mb().saturating_add(reserved).saturating_add(mb).saturating_sub(self.budget_mb);
        let mut freed = 0;
        if needed == 0 && (reclaim_mb == 0 || class == Class::Low) {
            return Admission::Fits;
        }
        if class == Class::Low {
            return Admission::NoCapacity;
        }
        let mut candidates: Vec<&Entry> = self
            .entries
            .iter()
            .filter(|e| !e.resident && !e.draining && if e.in_flight == 0 { e.warm || e.priority >= priority } else { class == Class::Interactive && e.interactive_in_flight == 0 })
            .collect();
        candidates.sort_by(|a, b| {
            (a.in_flight > 0).cmp(&(b.in_flight > 0)).then(a.warm.cmp(&b.warm)).then(b.priority.cmp(&a.priority)).then(a.last_used.cmp(&b.last_used))
        });
        let mut evict = Vec::new();
        for c in candidates {
            if freed >= needed && freed >= reclaim_mb {
                break;
            }
            evict.push(c.id.clone());
            freed += c.mb;
        }
        match (freed >= needed, evict.is_empty()) {
            (true, true) => Admission::Fits,
            (true, false) => Admission::Evict(evict),
            (false, _) => Admission::NoCapacity,
        }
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
        Entry { id: id.into(), mb, priority, last_used, in_flight: 0, interactive_in_flight: 0, resident: false, warm: false, draining: false }
    }

    #[test]
    fn leased_memory_is_set_aside_and_what_still_fits_loads() {
        let mut l = Ledger::new(7000);
        l.set_leased(5000, vec!["cpu".into()]);
        assert_eq!(l.leased_mb(), 5000);
        assert_eq!(l.free_mb(), 2000);
        assert_eq!(l.plan("small", 2000, 1), Admission::Fits);
        assert_eq!(l.plan("big", 3000, 0), Admission::NoCapacity);
        assert_eq!(l.plan("cpu", 6000, 1), Admission::Fits);
        l.add(e("small", 2000, 1, 0));
        assert_eq!(l.plan("other", 1000, 1), Admission::Evict(vec!["small".into()]));
        l.set_leased(0, Vec::new());
        assert_eq!(l.plan("big", 3000, 0), Admission::Fits);
    }

    #[test]
    fn missing_residents_reserve_memory_for_every_class() {
        let mut l = Ledger::new(7000);
        l.set_residents(vec![("essential".into(), 5000)]);
        for class in [crate::keys::Class::Low, crate::keys::Class::Normal, crate::keys::Class::Interactive] {
            assert_eq!(l.plan_for("new", 3000, 0, class), Admission::NoCapacity);
            assert_eq!(l.plan_for("small", 2000, 9, class), Admission::Fits);
            assert_eq!(l.plan_for("essential", 5000, 9, class), Admission::Fits);
        }
        assert_eq!(l.residents_mb(), 5000);
        assert_eq!(l.reserved_mb(), 5000);
        let mut resident = e("essential", 5000, 9, 0);
        resident.resident = true;
        l.add(resident);
        assert_eq!(l.reserved_mb(), 0);
        assert_eq!(l.plan("small", 2000, 9), Admission::Fits);
        assert_eq!(l.plan("new", 3000, 0), Admission::NoCapacity);
        l.remove("essential");
        assert_eq!(l.reserved_mb(), 5000);
    }

    #[test]
    fn reservations_remain_taken_when_victims_are_reclaimed() {
        let mut l = Ledger::new(7000);
        l.add(e("optional", 6000, 9, 0));
        l.set_residents(vec![("essential".into(), 5000)]);
        assert_eq!(l.plan("new", 3000, 0), Admission::NoCapacity);
        assert_eq!(l.plan("small", 2000, 0), Admission::Evict(vec!["optional".into()]));
        assert_eq!(l.plan("essential", 5000, 9), Admission::Evict(vec!["optional".into()]));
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

    #[test]
    fn interactive_picks_idle_before_busy_automated_victims() {
        use crate::keys::Class;
        let mut l = Ledger::new(7000);
        let mut busy = e("busy", 3000, 9, 0);
        busy.in_flight = 2;
        l.add(busy);
        l.add(e("idle", 2000, 1, 5));
        l.add(e("important", 2000, 0, 0));
        assert_eq!(l.plan_for("new", 4000, 1, Class::Interactive), Admission::Evict(vec!["idle".into(), "busy".into()]));
    }

    #[test]
    fn interactive_never_picks_an_interactive_lease() {
        let mut l = Ledger::new(4000);
        let mut busy = e("user", 4000, 9, 0);
        busy.in_flight = 2;
        busy.interactive_in_flight = 1;
        l.add(busy);
        assert_eq!(l.plan_for("new", 2000, 0, crate::keys::Class::Interactive), Admission::NoCapacity);
    }

    #[test]
    fn normal_and_low_never_pick_busy_victims() {
        let mut l = Ledger::new(4000);
        let mut busy = e("batch", 4000, 9, 0);
        busy.in_flight = 1;
        l.add(busy);
        for class in [crate::keys::Class::Normal, crate::keys::Class::Low] {
            assert_eq!(l.plan_for("new", 2000, 0, class), Admission::NoCapacity);
        }
    }

    #[test]
    fn resident_and_draining_engines_are_never_victims() {
        let mut l = Ledger::new(4000);
        let mut resident = e("resident", 2000, 9, 0);
        resident.resident = true;
        l.add(resident);
        let mut draining = e("draining", 2000, 9, 0);
        draining.draining = true;
        l.add(draining);
        for class in [crate::keys::Class::Interactive, crate::keys::Class::Normal, crate::keys::Class::Low] {
            assert_eq!(l.plan_for("new", 2000, 0, class), Admission::NoCapacity);
        }
    }

    #[test]
    fn a_card_smaller_than_the_ledger_believes_makes_idle_models_go_too() {
        use crate::keys::Class;
        let mut l = Ledger::new(14000);
        let mut warm = e("gemma", 7000, 0, 1);
        warm.warm = true;
        l.add(warm);
        // The ledger sees room (7000 free), but the desktop holds memory the ledger cannot see: 2200 more must come back.
        assert_eq!(l.plan_reclaiming("humanizer", 3500, 0, Class::Normal, 0), Admission::Fits);
        assert_eq!(l.plan_reclaiming("humanizer", 3500, 0, Class::Normal, 2200), Admission::Evict(vec!["gemma".into()]));
        assert_eq!(l.plan_reclaiming("humanizer", 3500, 0, Class::Low, 2200), Admission::Fits, "background callers never evict");
        let mut busy = e("busy", 7000, 0, 1);
        busy.in_flight = 1;
        let mut l = Ledger::new(14000);
        l.add(busy);
        assert_eq!(l.plan_reclaiming("humanizer", 3500, 0, Class::Normal, 2200), Admission::Fits, "when no victim can cover it, the load still goes ahead");
    }

    #[test]
    fn idle_warm_models_yield_to_any_newcomer_but_low() {
        use crate::keys::Class;
        let mut l = Ledger::new(6000);
        let mut warm = e("humanizer", 3000, 0, 1);
        warm.warm = true;
        l.add(warm);
        l.add(e("chat", 3000, 0, 2));
        // priority 5 is far less important than the warm model, yet an idle warm model is a victim for it
        assert_eq!(l.plan_for("game", 3000, 5, Class::Normal), Admission::Evict(vec!["humanizer".into()]));
        assert_eq!(l.plan_for("game", 3000, 5, Class::Interactive), Admission::Evict(vec!["humanizer".into()]));
        assert_eq!(l.plan_for("game", 3000, 5, Class::Low), Admission::NoCapacity);
    }

    #[test]
    fn non_warm_victims_go_before_warm_ones() {
        let mut l = Ledger::new(6000);
        let mut warm = e("warm", 3000, 9, 0);
        warm.warm = true;
        l.add(warm);
        l.add(e("plain", 3000, 1, 9));
        assert_eq!(l.plan("x", 3000, 1), Admission::Evict(vec!["plain".into()]));
        assert_eq!(l.plan("x", 6000, 1), Admission::Evict(vec!["plain".into(), "warm".into()]));
    }

    #[test]
    fn busy_warm_models_are_not_victims_for_normal_work() {
        let mut l = Ledger::new(3000);
        let mut warm = e("warm", 3000, 9, 0);
        warm.warm = true;
        warm.in_flight = 1;
        l.add(warm);
        assert_eq!(l.plan("x", 2000, 1), Admission::NoCapacity);
    }

    #[test]
    fn busy_victims_sort_by_importance_then_last_use() {
        let mut l = Ledger::new(6000);
        for (id, priority, last_used) in [("important", 0, 0), ("recent", 2, 9), ("old", 2, 1)] {
            let mut busy = e(id, 2000, priority, last_used);
            busy.in_flight = 1;
            l.add(busy);
        }
        assert_eq!(l.plan_for("new", 4000, 9, crate::keys::Class::Interactive), Admission::Evict(vec!["old".into(), "recent".into()]));
        assert_eq!(l.plan_for("huge", 7000, 0, crate::keys::Class::Interactive), Admission::NoCapacity);
    }
}
