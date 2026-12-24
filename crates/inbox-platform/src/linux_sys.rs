//! Linux's answers to the questions `lib.rs` asks: free space, the distribution's name, memory,
//! mains power, sleep and waking, NetworkManager's network path and the region's date conventions.
//! Each is read from the system where it can be (sysfs, `/proc`, `/etc`, D-Bus, the environment)
//! and falls back to the honest answer where it can't: a container has no battery, a
//! systemd-networkd host has no NetworkManager, and a session without a system bus has no logind.

use std::collections::HashMap;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt as _;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use futures_util::StreamExt as _;
use tokio::sync::{oneshot, watch};
use zbus::{Connection, Message, OwnedFd, OwnedVariant, Proxy};

use crate::{NetworkGuard, NetworkState, SleepGuard, SleepHandle};

const NM_NAME: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const NM_INTERFACE: &str = "org.freedesktop.NetworkManager";
const PROPERTIES_INTERFACE: &str = "org.freedesktop.DBus.Properties";

/// `T_FMT` in `<langinfo.h>`, the process's time format. glibc and musl both number it `0x2002A`;
/// libc doesn't name it for Linux.
const T_FMT: libc::nl_item = 0x2002A;

// ---------------------------------------------------------------------------
// Disk, distribution and power
// ---------------------------------------------------------------------------

/// Available bytes on the volume holding `path`, as `df` counts them for the caller.
pub(crate) fn free_bytes(path: &Path) -> Option<u64> {
    // A profile's folder may not be made yet: the volume is the nearest ancestor that exists.
    let mut dir = path;
    while !dir.exists() {
        dir = dir.parent()?;
    }
    let c_path = CString::new(dir.as_os_str().as_bytes()).ok()?;
    // SAFETY: `statvfs` is all integers, so zeroed storage is a valid value for the call to fill.
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c_path` is NUL-terminated and `stat` is writable storage that lives for the call.
    if unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) } != 0 {
        return None;
    }
    Some((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
}

/// The distribution's own name and version ("Ubuntu 24.04.1 LTS"), from `/etc/os-release`.
pub(crate) fn os_version() -> String {
    std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|text| {
            text.lines().find_map(|line| {
                let value = line.strip_prefix("PRETTY_NAME=")?.trim().trim_matches(['"', '\'']);
                (!value.is_empty()).then(|| value.to_owned())
            })
        })
        .unwrap_or_else(|| "Linux".to_owned())
}

/// Whether the machine has the power for background work: not in power-saver, and either on mains
/// or on a battery above half that isn't discharging.
pub(crate) fn scrub_power_ok() -> bool {
    if active_profile().as_deref() == Some("power-saver") {
        return false;
    }
    let Ok(supplies) = std::fs::read_dir("/sys/class/power_supply") else { return true };
    let mut mains_online = false;
    let mut low_battery = false;
    for supply in supplies.flatten() {
        let dir = supply.path();
        match sysfs(&dir.join("type")).as_deref() {
            Some("Mains") if sysfs(&dir.join("online")).as_deref() == Some("1") => mains_online = true,
            Some("Battery") if sysfs(&dir.join("status")).as_deref() == Some("Discharging") => {
                let capacity = sysfs(&dir.join("capacity")).and_then(|v| v.parse::<u32>().ok());
                low_battery |= capacity.is_some_and(|v| v < 50);
            }
            _ => {}
        }
    }
    // Mains if an adapter is in, or nothing is running the machine down (a desktop or a
    // container has no battery at all).
    mains_online || !low_battery
}

/// A sysfs attribute's value, trimmed.
fn sysfs(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|value| value.trim().to_owned())
}

/// power-profiles-daemon's `ActiveProfile`, from whichever of its two D-Bus names answers.
fn active_profile() -> Option<String> {
    let probe = || -> Option<String> {
        const PROFILES: [(&str, &str, &str); 2] = [
            ("org.freedesktop.UPower.PowerProfiles", "/org/freedesktop/UPower/PowerProfiles", "org.freedesktop.UPower.PowerProfiles"),
            ("net.hadess.PowerProfiles", "/net/hadess/PowerProfiles", "net.hadess.PowerProfiles"),
        ];
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
        rt.block_on(async {
            // A session without the daemon, or without a bus, must not hold up the scrub.
            tokio::time::timeout(Duration::from_millis(200), async {
                let conn = Connection::system().await.ok()?;
                for (name, path, iface) in PROFILES {
                    let Ok(proxy) = Proxy::new(&conn, name, path, iface).await else { continue };
                    if let Ok(profile) = proxy.get_property::<String>("ActiveProfile").await {
                        return Some(profile);
                    }
                }
                None
            })
            .await
            .ok()
            .flatten()
        })
    };
    // `power_ok` is called from the engine's async worker loop; run the 200 ms probe on a
    // short-lived thread when a Tokio runtime is active on this thread.
    if tokio::runtime::Handle::try_current().is_ok() {
        std::thread::Builder::new().name("inbox-ppd-probe".into()).spawn(probe).ok()?.join().ok().flatten()
    } else {
        probe()
    }
}

// ---------------------------------------------------------------------------
// Process
// ---------------------------------------------------------------------------

/// The current process's resident set size in KiB, from `VmRSS` in `/proc/self/status`.
pub(crate) fn process_rss_kib() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let kib = status.lines().find_map(|line| line.strip_prefix("VmRSS:"))?;
    kib.split_whitespace().next()?.parse().ok()
}

// ---------------------------------------------------------------------------
// Sleep and wake
// ---------------------------------------------------------------------------

/// Watches logind's `PrepareForSleep` on its own thread, calling `tx` with `true` as the machine
/// starts to sleep and `false` once it is back. A `sleep` delay inhibitor holds the suspend until
/// `allow_sleep` lets it go, or 2.5 s pass; the guard stops the watch.
pub(crate) fn start_sleep_monitor(tx: impl Fn(bool) + Send + Sync + 'static) -> Option<(SleepGuard, SleepHandle)> {
    let (stop, stopped) = oneshot::channel::<()>();
    let (allow_tx, allow_rx) = watch::channel(0u64);
    let spawned = std::thread::Builder::new().name("inbox-linux-sleep".to_owned()).spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
        rt.block_on(watch_sleep(tx, allow_rx, stopped));
    });
    spawned.ok()?;
    Some((
        SleepGuard {
            _stop: Some(Box::new(move || {
                let _ignored = stop.send(());
            })),
        },
        SleepHandle {
            allow: Some(Box::new(move || {
                allow_tx.send_modify(|n| *n = n.wrapping_add(1));
            })),
        },
    ))
}

/// logind's `sleep` delay inhibitor, which holds the suspend until the descriptor is closed. None
/// when logind isn't there, or won't grant one.
async fn take_inhibit(proxy: &Proxy<'_>) -> Option<OwnedFd> {
    proxy.call("Inhibit", &("sleep", "Aplos Mail", "Releasing mail leadership before sleep", "delay")).await.ok()
}

/// Follows logind's `PrepareForSleep`, handing the engine `true` before the machine sleeps and
/// `false` when it is back, with the delay inhibitor held across the gap.
async fn watch_sleep(tx: impl Fn(bool), mut allow: watch::Receiver<u64>, mut stopped: oneshot::Receiver<()>) {
    let Ok(conn) = Connection::system().await else { return };
    let Ok(proxy) = Proxy::new(
        &conn,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
    .await
    else {
        return;
    };
    let mut lock = take_inhibit(&proxy).await;
    let Ok(mut signals) = proxy.receive_signal("PrepareForSleep").await else { return };
    loop {
        tokio::select! {
            _ = &mut stopped => return,
            message = signals.next() => {
                let Some(message) = message else { return };
                let Ok(sleeping) = message.body().deserialize::<bool>() else { continue };
                if sleeping {
                    // Discard any late allow_sleep() from a previous suspend cycle before notifying the engine.
                    let _seen = *allow.borrow_and_update();
                    tx(true);
                    if lock.is_some() {
                        let _waited = tokio::time::timeout(Duration::from_millis(2500), allow.changed()).await;
                    }
                    // Closing the descriptor is what tells logind the delay is over.
                    lock = None;
                } else {
                    lock = take_inhibit(&proxy).await;
                    tx(false);
                }
            }
        }
    }
}

/// Calls `f` when the machine resumes from sleep: logind's `PrepareForSleep` signal, or, where
/// there is no logind, the wall clock having jumped past the monotonic one.
pub(crate) fn on_wake(f: impl Fn() + Send + Sync + 'static) {
    // Both watches can see one resume: one notice, not two, within five seconds.
    let last = Arc::new(Mutex::new(None::<Instant>));
    let fire: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let mut seen = last.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        if seen.is_some_and(|at| now.duration_since(at) < Duration::from_secs(5)) {
            return;
        }
        *seen = Some(now);
        drop(seen);
        f();
    });
    let spawned = std::thread::Builder::new().name("inbox-linux-wake".to_owned()).spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
        rt.block_on(async move {
            tokio::join!(watch_logind(Arc::clone(&fire)), watch_clock(Arc::clone(&fire)));
        });
    });
    // Detached: it lives as long as the process.
    let _detached = spawned;
}

/// Calls `fire` when logind reports that the machine has resumed (`PrepareForSleep(false)`).
async fn watch_logind(fire: Arc<dyn Fn() + Send + Sync>) {
    let Ok(conn) = Connection::system().await else { return };
    let Ok(proxy) = Proxy::new(
        &conn,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
    .await
    else {
        return;
    };
    let Ok(mut signals) = proxy.receive_signal("PrepareForSleep").await else { return };
    while let Some(message) = signals.next().await {
        if let Ok(false) = message.body().deserialize::<bool>() {
            fire();
        }
    }
}

/// Calls `fire` when the wall clock has moved on further than the monotonic one, which is what a
/// suspend looks like from inside the process.
async fn watch_clock(fire: Arc<dyn Fn() + Send + Sync>) {
    let mut ticks = tokio::time::interval(Duration::from_secs(5));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut seen = (SystemTime::now(), Instant::now());
    loop {
        ticks.tick().await;
        let (wall, monotonic) = (SystemTime::now(), Instant::now());
        let wall_step = wall.duration_since(seen.0).unwrap_or_default();
        let monotonic_step = monotonic.duration_since(seen.1);
        seen = (wall, monotonic);
        if wall_step > monotonic_step + Duration::from_secs(10) {
            fire();
        }
    }
}

// ---------------------------------------------------------------------------
// Network path
// ---------------------------------------------------------------------------

/// Starts watching the network path on its own thread; the guard stops it when dropped.
pub(crate) fn start_network_monitor(tx: impl Fn(NetworkState) + Send + Sync + 'static) -> Option<NetworkGuard> {
    let (stop, stopped) = oneshot::channel::<()>();
    let spawned = std::thread::Builder::new().name("inbox-linux-net".to_owned()).spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
        rt.block_on(watch_network(tx, stopped));
    });
    spawned.ok()?;
    Some(NetworkGuard {
        _stop: Some(Box::new(move || {
            let _ignored = stop.send(());
        })),
    })
}

/// Follows NetworkManager, or the kernel's routing table where it isn't running.
async fn watch_network(tx: impl Fn(NetworkState), mut stopped: oneshot::Receiver<()>) {
    if let Ok(conn) = Connection::system().await
        && watch_network_manager(&conn, &tx, &mut stopped).await
    {
        return;
    }
    poll_default_route(&tx, &mut stopped).await;
}

/// Emits NetworkManager's state and follows its `PropertiesChanged`. False when NetworkManager
/// isn't there to follow: no service, or no readable properties.
async fn watch_network_manager(
    conn: &Connection,
    tx: &impl Fn(NetworkState),
    stopped: &mut oneshot::Receiver<()>,
) -> bool {
    let Ok(proxy) = Proxy::new(conn, NM_NAME, NM_PATH, NM_INTERFACE).await else { return false };
    let Ok(properties) = Proxy::new(conn, NM_NAME, NM_PATH, PROPERTIES_INTERFACE).await else { return false };
    let Ok(mut changes) = properties.receive_signal("PropertiesChanged").await else { return false };
    let Some(mut state) = network_manager_state(&proxy).await else { return false };
    tx(state);
    loop {
        tokio::select! {
            _ = &mut *stopped => return true,
            message = changes.next() => {
                let Some(message) = message else { return true };
                if !network_manager_changed(&message) {
                    continue;
                }
                let Some(next) = network_manager_state(&proxy).await else { continue };
                if next != state {
                    state = next;
                    tx(state);
                }
            }
        }
    }
}

/// Whether a `PropertiesChanged` names NetworkManager's own interface and a property the path
/// depends on.
fn network_manager_changed(message: &Message) -> bool {
    let Ok((interface, changed, invalidated)) =
        message.body().deserialize::<(String, HashMap<String, OwnedVariant>, Vec<String>)>()
    else {
        return false;
    };
    interface == NM_INTERFACE
        && (changed.contains_key("Connectivity")
            || changed.contains_key("Metered")
            || invalidated.iter().any(|property| property == "Connectivity" || property == "Metered"))
}

/// NetworkManager's connectivity (1 none, 2 portal, 3 limited, 4 full) and metered property
/// (1 yes, 2 no, 3 guessed yes, 4 guessed no) as a network path; None when they can't be read.
async fn network_manager_state(proxy: &Proxy<'_>) -> Option<NetworkState> {
    let connectivity: u32 = proxy.get_property("Connectivity").await.ok()?;
    let metered: u32 = proxy.get_property("Metered").await.ok()?;
    Some(match connectivity {
        1 => NetworkState::Offline,
        // A portal or a limited connection cannot reach mail servers: treat as offline (matching Windows).
        2 | 3 => NetworkState::Offline,
        4 => match metered {
            1 | 3 => NetworkState::Metered,
            2 | 4 => NetworkState::Unmetered,
            // Unknown cost: the routing table still says whether there is a network.
            _ => route_state(),
        },
        _ => NetworkState::Unknown,
    })
}

/// Follows the kernel's default route every 15 seconds, for systems without NetworkManager (a
/// container, systemd-networkd).
async fn poll_default_route(tx: &impl Fn(NetworkState), stopped: &mut oneshot::Receiver<()>) {
    let mut last = None;
    loop {
        let state = route_state();
        if last != Some(state) {
            tx(state);
            last = Some(state);
        }
        tokio::select! {
            _ = &mut *stopped => return,
            _ = tokio::time::sleep(Duration::from_secs(15)) => {}
        }
    }
}

/// What a routing table alone can tell: a default route is a network, and an unmetered one.
fn route_state() -> NetworkState {
    if default_route() { NetworkState::Unmetered } else { NetworkState::Offline }
}

/// Whether `/proc/net/route` has an up default route (RTF_UP in its flags).
fn default_route() -> bool {
    let Ok(table) = std::fs::read_to_string("/proc/net/route") else { return false };
    table.lines().skip(1).any(|line| {
        let mut fields = line.split_whitespace();
        let (Some(_), Some(destination), Some(_), Some(flags)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return false;
        };
        destination == "00000000" && u32::from_str_radix(flags, 16).is_ok_and(|flags| flags & 0x1 != 0)
    })
}

// ---------------------------------------------------------------------------
// Locale: hour clock, region, first weekday, date patterns
// ---------------------------------------------------------------------------

/// Whether the person's system shows times of day on a 12-hour clock, from the locale's territory
/// or, for a territory this file doesn't name, the C library's time format.
pub(crate) fn hour12() -> Option<bool> {
    let locale = locale()?;
    if let Some(code) = territory(&locale)
        && let Some(twelve) = hour12_region(&code)
    {
        return Some(twelve);
    }
    let format = time_format()?;
    if format.contains("%I") || format.contains("%r") {
        Some(true)
    } else if format.contains("%H") || format.contains("%T") || format.contains("%R") {
        Some(false)
    } else {
        None
    }
}

/// The person's territory, from the locale the session runs in ("en_GB.UTF-8" → "GB").
pub(crate) fn region() -> Option<String> {
    territory(&locale()?)
}

/// The locale the session runs in: the first of `LC_ALL`, `LC_TIME` and `LANG` that names one,
/// skipping the C and POSIX locales (whose date forms are nobody's).
fn locale() -> Option<String> {
    ["LC_ALL", "LC_TIME", "LANG"]
        .into_iter()
        .filter_map(|key| std::env::var(key).ok())
        .map(|value| value.trim().to_owned())
        .find(|value| !value.is_empty() && !c_locale(value))
}

/// Whether a locale name is the C or POSIX locale, its codeset and modifier included.
fn c_locale(locale: &str) -> bool {
    let name = locale.split(['.', '@']).next().unwrap_or(locale);
    name.eq_ignore_ascii_case("C") || name.eq_ignore_ascii_case("POSIX")
}

/// The territory in a locale name: "en_US.UTF-8" → "US", "sr_RS@latin" → "RS", "en" → None.
fn territory(locale: &str) -> Option<String> {
    let (_, code) = locale.split(['.', '@']).next().unwrap_or(locale).rsplit_once(['_', '-'])?;
    (code.len() == 2 && code.bytes().all(|b| b.is_ascii_alphabetic())).then(|| code.to_ascii_uppercase())
}

/// Whether the region keeps times on a 12-hour clock; None for one this file doesn't name, which
/// falls back to the C library's format.
fn hour12_region(region: &str) -> Option<bool> {
    const TWELVE: [&str; 25] = [
        "US", "CA", "AU", "NZ", "PH", "IN", "SG", "MY", "MX", "KR", "TW",
        "SA", "AE", "EG", "JO", "KW", "QA", "BH", "OM", "IQ", "PK", "BD",
        "CO", "VE", "GR",
    ];
    TWELVE.contains(&region).then_some(true)
}

/// The C library's time format for the process's locale, which is the C locale's (`%H:%M:%S`)
/// until something calls `setlocale`. None when it can't be read.
fn time_format() -> Option<String> {
    // SAFETY: `nl_langinfo` returns a NUL-terminated string owned by the C library; it is copied
    // here and not freed.
    let format = unsafe { libc::nl_langinfo(T_FMT) };
    if format.is_null() {
        return None;
    }
    // SAFETY: a non-null `nl_langinfo` result is a NUL-terminated string.
    Some(unsafe { std::ffi::CStr::from_ptr(format) }.to_string_lossy().into_owned())
}

/// The week's first day, 1 for Sunday to 7 for Saturday, for `region` or the person's own.
pub(crate) fn first_weekday(region: Option<&str>) -> Option<u32> {
    let code = region.and_then(|r| crate::region(Some(r))).or_else(self::region)?;
    Some(match code.as_str() {
        "US" | "CA" | "JP" | "KR" | "TW" | "BR" | "MX" | "IL" | "PH" | "ZA" => 1,
        "SA" | "AE" | "EG" | "KW" | "QA" | "BH" | "JO" | "OM" | "IQ" => 7,
        _ => 2,
    })
}

/// The region's date pattern for a CLDR skeleton, in the tokens `inbox_core::time::Formats` draws:
/// its order of day, month and year, with English month and weekday names.
pub(crate) fn date_pattern(skeleton: &str, region: &str) -> Option<String> {
    let code = crate::region(Some(region))?;
    let mdy = matches!(code.as_str(), "US" | "CA" | "PH");
    let ymd = matches!(code.as_str(), "JP" | "CN" | "KR" | "TW" | "HU" | "LT");
    let pattern = match skeleton {
        "j" => if hour12_region(&code) == Some(true) { "h a" } else { "H" },
        "Hmm" => "HH:mm",
        "hmma" => "h:mm a",
        "dMMM" if mdy || ymd => "MMM d",
        "dMMM" => "d MMM",
        "yMMMd" if ymd => "y MMM d",
        "yMMMd" if mdy => "MMM d, y",
        "yMMMd" => "d MMM y",
        "EEEdMMMHmm" if ymd => "y MMM d EEE, HH:mm",
        "EEEdMMMHmm" if mdy => "EEE, MMM d, HH:mm",
        "EEEdMMMHmm" => "EEE d MMM, HH:mm",
        "EEEdMMMhmma" if ymd => "y MMM d EEE, h:mm a",
        "EEEdMMMhmma" if mdy => "EEE, MMM d, h:mm a",
        "EEEdMMMhmma" => "EEE d MMM, h:mm a",
        "yEEEdMMMHmm" if ymd => "y MMM d EEE, HH:mm",
        "yEEEdMMMHmm" if mdy => "EEE, MMM d, y, HH:mm",
        "yEEEdMMMHmm" => "EEE d MMM y, HH:mm",
        "yEEEdMMMhmma" if ymd => "y MMM d EEE, h:mm a",
        "yEEEdMMMhmma" if mdy => "EEE, MMM d, y, h:mm a",
        "yEEEdMMMhmma" => "EEE d MMM y, h:mm a",
        "yMMMMd" if ymd => "y MMMM d",
        "yMMMMd" if mdy => "MMMM d, y",
        "yMMMMd" => "d MMMM y",
        "EEEEdMMMM" if ymd => "MMMM d EEEE",
        "EEEEdMMMM" if mdy => "EEEE, MMMM d",
        "EEEEdMMMM" => "EEEE d MMMM",
        "yEEEEdMMMM" if ymd => "y MMMM d EEEE",
        "yEEEEdMMMM" if mdy => "EEEE, MMMM d, y",
        "yEEEEdMMMM" => "EEEE d MMMM y",
        "yMMMM" => "MMMM y",
        _ => return None,
    };
    Some(pattern.to_owned())
}
