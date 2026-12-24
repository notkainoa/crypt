//! The store's condition as this process knows it: Fault::Storage's words and the directory's flags
//! read it. A client of the service has no store: it sets DISK_FULL from DirectoryPage.disk_full.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Set when a write failed because the disk is full; cleared by the next sync round that
/// saves. Reported as `DirectoryPage.disk_full`.
pub static DISK_FULL: AtomicBool = AtomicBool::new(false);
/// The profile's database was found damaged while running: reported as DirectoryPage.damaged;
/// the next start checks and repairs it.
pub static DAMAGED: AtomicBool = AtomicBool::new(false);
static DAMAGE_NOTED: AtomicBool = AtomicBool::new(false);
static ON_DAMAGE: OnceLock<fn()> = OnceLock::new();

/// What to do when damage is first noted (the engine writes the check marker in its profile).
/// The first call stays.
pub fn on_damage(f: fn()) {
    ON_DAMAGE.get_or_init(|| f);
}
/// The database is damaged: say so (DirectoryPage.damaged) and have the next start check it,
/// even if this run ends at once.
pub fn note_damage() {
    DAMAGED.store(true, Relaxed);
    if !DAMAGE_NOTED.swap(true, Relaxed)
        && let Some(f) = ON_DAMAGE.get()
    {
        f();
    }
}
/// After a repair: damage no longer noted (the check marker is gone with it).
pub fn clear_damage() {
    DAMAGED.store(false, Relaxed);
    DAMAGE_NOTED.store(false, Relaxed);
}
/// What a store failure says: the full disk by name when that is what it was.
pub(crate) fn storage_words() -> &'static str {
    if DISK_FULL.load(Relaxed) {
        "The disk is full: Aplos Mail can't save mail until some space is freed."
    } else {
        "The local database could not complete the request."
    }
}
