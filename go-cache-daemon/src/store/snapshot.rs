use super::Store;
use crate::json::Object;

/// Declares the counters and writes each under its field name, so the two
/// cannot drift apart.
macro_rules! counters {
    ($($name:ident),* $(,)?) => {
        #[derive(Default, Clone, Copy, Debug)]
        pub struct Counters {
            $(pub $name: i64,)*
        }

        impl Counters {
            fn write_fields(&self, object: &mut Object) {
                $(object.int(stringify!($name), self.$name);)*
            }
        }
    };
}

counters!(
    ram_peak_bytes,
    disk_peak_bytes,
    disk_bytes_written,
    disk_files_written,
    spill_count,
    spill_bytes,
    ram_bytes_written,
    gets,
    hits_ram,
    hits_disk,
    misses,
    puts,
    put_bytes,
    dedup_puts,
    evictions_ram,
    admitted_to_disk,
    dropped_on_evict,
    dropped_on_evict_bytes,
    evictions_disk,
    hint_dropped,
    hint_demoted,
    hint_kept_shared,
    wrong_drop_gets,
    wrong_drop_bytes,
    pinned_bytes_peak,
);

#[derive(Debug)]
pub struct Snapshot {
    pub ram_bytes: i64,
    pub ram_entries: i64,
    pub disk_bytes: i64,
    pub disk_entries: i64,
    pub ram_over_soft_seconds: f64,
    pub ram_hard_peak_bytes: i64,
    pub ram_soft_max: i64,
    pub ram_hard_max: i64,
    pub pinned_bytes: i64,
    pub counters: Counters,
}

impl Snapshot {
    pub fn write_fields(&self, object: &mut Object) {
        object.int("ram_bytes", self.ram_bytes);
        object.int("ram_entries", self.ram_entries);
        object.int("disk_bytes", self.disk_bytes);
        object.int("disk_entries", self.disk_entries);
        object.float("ram_over_soft_seconds", self.ram_over_soft_seconds);
        object.int("ram_hard_peak_bytes", self.ram_hard_peak_bytes);
        object.int("ram_soft_max", self.ram_soft_max);
        object.int("ram_hard_max", self.ram_hard_max);
        object.int("pinned_bytes", self.pinned_bytes);
        self.counters.write_fields(object);
    }
}

impl Store {
    pub fn snapshot(&self) -> Snapshot {
        let locked = self.lock();
        let count = |in_tier: fn(&super::state::Output) -> bool| {
            locked.entries.values().filter(|e| in_tier(&locked.outputs[&e.output])).count() as i64
        };
        Snapshot {
            ram_bytes: locked.ram_bytes,
            ram_entries: count(|output| output.in_ram),
            disk_bytes: locked.disk_bytes,
            disk_entries: count(|output| output.on_disk),
            ram_over_soft_seconds: locked.over_soft.duration().as_secs_f64(),
            ram_hard_peak_bytes: locked.over_soft.peak,
            ram_soft_max: locked.store.ram_max,
            ram_hard_max: locked.store.ram_hard_max,
            pinned_bytes: locked.pinned_bytes,
            counters: locked.counters,
        }
    }
}
