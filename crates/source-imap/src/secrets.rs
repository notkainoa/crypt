//! Passwords never enter the replica. Fixture profiles use private files exclusively and only for loopback sources.
#[cfg(any(unix, windows))]
use std::{
    fs,
    io::{self, Read, Write},
    path::PathBuf,
};
use std::path::Path;
#[cfg(not(target_os = "linux"))]
use std::sync::Arc;
use zeroize::Zeroizing;
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub trait SecretStore {
    fn put(&self, secret: &str) -> Result<()>;
    fn replace(&self, secret: &str) -> Result<()> {
        self.put(secret)
    }
    fn get(&self) -> Result<Zeroizing<String>>;
    fn remove(&self) -> Result<()>;
}
#[cfg(target_os = "linux")]
mod linux_files;
#[cfg(target_os = "linux")]
pub use linux_files::{enable as enable_file_credentials, has_secret_service};

pub const SERVICE: &str = "me.kainoa.aplos.imap";
/// What this process may do with the credential store (round 11): every inboxctl command
/// declares it, and the engine lowers it for a copy of a profile. Test profiles' private files
/// aren't the credential store and aren't governed by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Policy {
    /// No call at all (read-only commands: directory, schema, first-launch-plan, ...).
    None,
    /// Read secrets (a sync, a send), never write or remove one.
    Read,
    /// Anything (adding an account, a sign-in, removing an orphan).
    Write,
}
static POLICY: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(2);
static CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub fn set_policy(p: Policy) {
    POLICY.store(p as u8, std::sync::atomic::Ordering::SeqCst);
}
/// Lower only (a copy of a profile can't be raised back by a later call).
pub fn lower_policy(p: Policy) {
    POLICY.fetch_min(p as u8, std::sync::atomic::Ordering::SeqCst);
}
pub fn policy() -> Policy {
    match POLICY.load(std::sync::atomic::Ordering::SeqCst) {
        0 => Policy::None,
        1 => Policy::Read,
        _ => Policy::Write,
    }
}
/// Calls made (or tried) to the credential store by this process, refused ones included.
pub fn calls() -> u64 {
    CALLS.load(std::sync::atomic::Ordering::SeqCst)
}
fn count(op: &str, key: &str) {
    CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if let Some(log) = standin_log() {
        use std::io::Write as _;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
            let _logged = writeln!(f, "{op} {key} policy={:?}", policy());
        }
    }
}
/// Debug builds only: INBOX_TEST_CREDENTIAL_LOG=FILE puts a counting stand-in in the keychain's
/// place for every profile (each call a line in FILE; nothing kept, nothing read), so a test
/// can run any command on a non-test profile without touching a keychain (round 11).
fn standin_log() -> Option<std::path::PathBuf> {
    #[cfg(debug_assertions)]
    {
        inbox_source::lab_var_os!("INBOX_TEST_CREDENTIAL_LOG").map(std::path::PathBuf::from)
    }
    #[cfg(not(debug_assertions))]
    {
        None
    }
}
#[derive(Debug)]
struct NotAllowed(&'static str);
impl std::fmt::Display for NotAllowed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for NotAllowed {}
/// The credential store, as a policy allows it.
struct Governed(Box<dyn SecretStore>);
impl SecretStore for Governed {
    fn put(&self, s: &str) -> Result<()> {
        if policy() != Policy::Write {
            return Err(Box::new(NotAllowed("this command doesn't write the credential store")));
        }
        self.0.put(s).map_err(off_aware)
    }
    fn replace(&self, s: &str) -> Result<()> {
        if policy() != Policy::Write {
            return Err(Box::new(NotAllowed("this command doesn't write the credential store")));
        }
        self.0.replace(s).map_err(off_aware)
    }
    fn get(&self) -> Result<Zeroizing<String>> {
        self.0.get().map_err(off_aware)
    }
    fn remove(&self) -> Result<()> {
        if policy() != Policy::Write {
            return Err(Box::new(NotAllowed("this command doesn't write the credential store")));
        }
        self.0.remove().map_err(off_aware)
    }
}
/// The counting stand-in (debug builds, INBOX_TEST_CREDENTIAL_LOG).
struct Standin(String);
impl SecretStore for Standin {
    fn put(&self, _: &str) -> Result<()> {
        count("put", &self.0);
        Ok(())
    }
    fn get(&self) -> Result<Zeroizing<String>> {
        count("get", &self.0);
        Err(Box::new(keyring_core::Error::NoEntry))
    }
    fn remove(&self) -> Result<()> {
        count("remove", &self.0);
        Ok(())
    }
}
/// Run `f` with the keychain's user interaction off (macOS, round 10): a call that would show a
/// prompt (an item whose access list doesn't trust this build, a locked keychain) fails with
/// errSecInteractionNotAllowed instead of asking. Process-wide while `f` runs: only for the
/// engine's start, when nothing else uses the keychain.
pub fn without_prompts<T>(f: impl FnOnce() -> T) -> T {
    #[cfg(target_os = "macos")]
    let _quiet = security_framework::os::macos::keychain::SecKeychain::disable_user_interaction().ok();
    PROMPTS_OFF.with(|p| p.set(true));
    let r = f();
    PROMPTS_OFF.with(|p| p.set(false));
    r
}
/// Test profiles' private files this process wrote (the stand-in for "would ask" spares them).
#[cfg(any(unix, windows))]
static WRITTEN: std::sync::Mutex<std::collections::BTreeSet<PathBuf>> = std::sync::Mutex::new(std::collections::BTreeSet::new());
thread_local! {
    /// Inside without_prompts on this thread (the test profile's stand-in for "would ask").
    static PROMPTS_OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
/// Why a credential-store call failed, as a reason the app can say (round 10). With prompts
/// off (without_prompts), -25308 and -25293 are "keychainWouldAsk" (round 11); with prompts
/// allowed, -25293 errSecAuthFailed and -128 userCanceled are "keychainDenied" (the person
/// refused or cancelled the dialog).
/// "keychainWouldAsk" (macOS would have shown a prompt: an item another build made, or the
/// keychain locked), "keychainDenied" (refused or cancelled), "keychainUnavailable" (no usable
/// keychain), "keychainMissing" (no such item), "credentialFile" (a test profile's file) or
/// "keychainError".
pub fn reason(e: &(dyn std::error::Error + 'static)) -> &'static str {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(x) = cur {
        if let Some(t) = x.downcast_ref::<TestFailure>() {
            return t.0;
        }
        // The credential store's own errors, as every platform's store reports them (Windows'
        // Credential Manager and Linux's Secret Service come only through these): no entry; the
        // store not reachable (Windows ERROR_NO_SUCH_LOGON_SESSION, a locked or absent Secret
        // Service); anything else the platform said.
        if let Some(k) = x.downcast_ref::<keyring_core::Error>() {
            // On a Mac the platform's OSStatus says more (round 11: keychainWouldAsk and
            // keychainDenied are told apart by it), so it is looked for first.
            #[cfg(target_os = "macos")]
            if !matches!(k, keyring_core::Error::NoEntry)
                && let Some(code) = os_status(x)
            {
                return mac_reason(code);
            }
            return match k {
                keyring_core::Error::NoEntry => "keychainMissing",
                keyring_core::Error::NoStorageAccess(_) => "keychainUnavailable",
                // Linux's Secret Service is a D-Bus service, and its failure says so in words
                // (there is no errno to read): absent, locked, or unreachable is unavailable.
                #[cfg(target_os = "linux")]
                keyring_core::Error::PlatformFailure(inner) if linux_store_unavailable(&inner.to_string()) => "keychainUnavailable",
                _ => "keychainError",
            };
        }
        #[cfg(target_os = "macos")]
        if let Some(se) = x.downcast_ref::<security_framework::base::Error>() {
            return mac_reason(se.code());
        }
        if x.downcast_ref::<std::io::Error>().is_some() {
            return "credentialFile";
        }
        cur = x.source();
    }
    "keychainError"
}
/// A macOS keychain OSStatus as a reason (prompts allowed; with prompts off, -25293 and
/// -25308 were made "keychainWouldAsk" where they happened: off_aware).
#[cfg(target_os = "macos")]
fn mac_reason(code: i32) -> &'static str {
    match code {
        -25308 => "keychainWouldAsk",
        -128 | -25293 | -61 | -25244 | -25292 => "keychainDenied",
        -25291 | -25294 | -25295 | -25307 => "keychainUnavailable",
        -25300 => "keychainMissing",
        _ => "keychainError",
    }
}
/// Whether a Linux store failure's text is D-Bus saying the Secret Service is absent or
/// refusing: no service to start or reach, its name owned by nobody, a locked collection, a
/// session gone.
#[cfg(target_os = "linux")]
fn linux_store_unavailable(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    [
        "org.freedesktop.secrets",
        "serviceunknown",
        "namehasnoowner",
        "dbus",
        "no such interface",
        "locked",
        "noresult",
        "cannot autolaunch",
        "no session",
        "connection refused",
        "broken pipe",
    ]
    .iter()
    .any(|marker| text.contains(marker))
}
/// A test profile's stand-in for a keychain failure (INBOX_TEST_KEYCHAIN_FAIL=<reason>).
#[derive(Debug)]
struct TestFailure(&'static str);
impl std::fmt::Display for TestFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for TestFailure {}
#[cfg(any(unix, windows))]
fn test_failure() -> Option<TestFailure> {
    let v = inbox_source::lab_var!("INBOX_TEST_KEYCHAIN_FAIL").ok()?;
    ["keychainWouldAsk", "keychainDenied", "keychainUnavailable", "keychainError"].into_iter().find(|r| *r == v).map(TestFailure)
}
/// An unavailable Linux session can be handled by the person running the server.
pub fn account_fault(error: Box<dyn std::error::Error>) -> inbox_api::Fault {
    #[cfg(target_os = "linux")]
    if error.is::<linux_files::NoService>() {
        return inbox_api::Fault::Provider(inbox_source::ProviderFailure::local(
            inbox_source::FailureKind::Unavailable, "noSecretService",
        ));
    }
    drop(error);
    inbox_api::Fault::Credentials
}

pub fn open(
    dir: &Path,
    key: &str,
    host: &str,
    fixture: bool,
    file: bool,
) -> Result<Box<dyn SecretStore>> {
    open_in(dir, SERVICE, key, host, fixture, file)
}
/// The same, for an item of another of this app's services (the app's own device key is not an
/// account's password, and keychain-orphans lists `SERVICE` alone). A test profile's private file
/// for it is named for the service too.
pub fn open_in(
    _dir: &Path,
    service: &'static str,
    key: &str,
    host: &str,
    fixture: bool,
    file: bool,
) -> Result<Box<dyn SecretStore>> {
    if key.len() != 36 || !key.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-') {
        return Err("invalid credential handle".into());
    }
    // The credential store, whichever it is (the login keychain, a test keychain, a test
    // profile's private files): counted, and governed by this process's policy (round 11).
    count("open", key);
    if policy() == Policy::None {
        return Err(Box::new(NotAllowed("this command makes no credential-store call")));
    }
    // Debug builds only (the release has none of this): INBOX_TEST_KEYCHAIN=PATH keeps every
    // secret, a fixture profile's included, in that keychain file instead of the login keychain
    // or the profile's private files, with the system's prompts turned off (a prompt fails at
    // once with errSecInteractionNotAllowed). It lets a test exercise the keychain for real,
    // signatures and access lists included, without touching the user's own keychains.
    #[cfg(all(debug_assertions, target_os = "macos"))]
    if let Some(path) = inbox_source::lab_var_os!("INBOX_TEST_KEYCHAIN").filter(|p| !p.is_empty()) {
        return Ok(Box::new(Governed(Box::new(TestKeychain {
            path: PathBuf::from(path),
            service,
            account: key.to_owned(),
        }))));
    }
    if fixture || file {
        // Test profiles' private files exist only in a build with the test mode (the release has
        // none: Mac round 16).
        if !cfg!(feature = "lab") {
            return Err("a test profile's credentials: this build has no test mode".into());
        }
        if !fixture || !crate::loopback(host) {
            return Err(
                "fixture secret requires an explicitly created fixture profile and loopback host"
                    .into(),
            );
        }
        #[cfg(any(unix, windows))]
        {
            let name = if service == SERVICE { format!("secret-{key}") } else { format!("secret-{service}-{key}") };
            return Ok(Box::new(Governed(Box::new(Fixture(_dir.join(name))))));
        }
        #[cfg(not(any(unix, windows)))]
        {
            return Err("fixture files require Unix mode 0600".into());
        }
    }
    if standin_log().is_some() {
        return Ok(Box::new(Governed(Box::new(Standin(key.to_owned())))));
    }
    #[cfg(target_os = "macos")]
    let backend: Arc<keyring_core::CredentialStore> =
        apple_native_keyring_store::keychain::Store::new()?;
    #[cfg(target_os = "windows")]
    let backend: Arc<keyring_core::CredentialStore> = windows_native_keyring_store::Store::new()?;
    #[cfg(target_os = "linux")]
    return linux_files::open(_dir, service, key);
    #[cfg(target_os = "macos")]
    {
        Ok(Box::new(Governed(Box::new(Keychain(keyring_core::Entry::new_in_store(
            &backend, service, key,
        )?, key.to_owned(), service)))))
    }
    #[cfg(target_os = "windows")]
    {
        Ok(Box::new(Governed(Box::new(Keychain(
            keyring_core::Entry::new_in_store(&backend, service, key)?,
            key.to_owned(),
            service,
            backend,
        )))))
    }
}
/// The debug-only test keychain (see `open`): the same service and account as the login
/// keychain's items, in a keychain file named by INBOX_TEST_KEYCHAIN.
#[cfg(all(debug_assertions, target_os = "macos"))]
struct TestKeychain {
    path: PathBuf,
    service: &'static str,
    account: String,
}
#[cfg(all(debug_assertions, target_os = "macos"))]
impl TestKeychain {
    fn keychain(&self) -> Result<security_framework::os::macos::keychain::SecKeychain> {
        Ok(security_framework::os::macos::keychain::SecKeychain::open(&self.path)?)
    }
    fn log(&self, what: &str, result: &std::result::Result<(), String>) {
        if inbox_source::lab_var_os!("INBOX_TEST_KEYCHAIN_LOG").is_some() {
            eprintln!("test keychain: {what} {}: {}", self.account, result.as_ref().map_or_else(|e| e.clone(), |()| "ok".into()));
        }
    }
}
#[cfg(all(debug_assertions, target_os = "macos"))]
impl SecretStore for TestKeychain {
    // Each failure keeps the Security framework's own error (and so its OSStatus), as the login
    // keychain's path does, so `reason` names it the same way.
    fn put(&self, secret: &str) -> Result<()> {
        let _quiet = security_framework::os::macos::keychain::SecKeychain::disable_user_interaction()?;
        let kc = self.keychain()?;
        let r = match kc.find_generic_password(self.service, &self.account) {
            Ok((_, mut item)) => item.set_password(secret.as_bytes()),
            Err(e) if e.code() == -25300 => kc.set_generic_password(self.service, &self.account, secret.as_bytes()),
            Err(e) => Err(e),
        };
        // Named for its profile as the login keychain's are (round 12's tags).
        if r.is_ok() {
            drop(_quiet);
            tag_in(self.service, &self.account, false);
        }
        self.log("write", &r.as_ref().map(|_| ()).map_err(|e| format!("{e} ({})", e.code())));
        Ok(r?)
    }
    fn get(&self) -> Result<Zeroizing<String>> {
        let _quiet = security_framework::os::macos::keychain::SecKeychain::disable_user_interaction()?;
        let r = self.keychain()?.find_generic_password(self.service, &self.account);
        self.log("read", &r.as_ref().map(|_| ()).map_err(|e| format!("{e} ({})", e.code())));
        let (password, _) = r?;
        Ok(Zeroizing::new(String::from_utf8(password.to_owned())?))
    }
    fn remove(&self) -> Result<()> {
        let _quiet = security_framework::os::macos::keychain::SecKeychain::disable_user_interaction()?;
        let kc = self.keychain()?;
        let r = match kc.find_generic_password(self.service, &self.account) {
            Ok((_, item)) => {
                // SecKeychainItemDelete's status isn't returned by the crate: look again.
                item.delete();
                match kc.find_generic_password(self.service, &self.account) {
                    Err(e) if e.code() == -25300 => Ok(()),
                    Ok(_) => Err(security_framework::base::Error::from_code(-25293)),
                    Err(e) => Err(e),
                }
            }
            Err(e) if e.code() == -25300 => Ok(()),
            Err(e) => Err(e),
        };
        self.log("remove", &r.as_ref().map(|_| ()).map_err(|e| format!("{e} ({})", e.code())));
        Ok(r?)
    }
}
/// Credential Manager holds one secret per entry, 2,560 bytes of UTF-16 at most: a longer secret
/// is kept as an item naming its chunks (this prefix, the count, the first chunk) and as sibling
/// entries for the rest.
#[cfg(target_os = "windows")]
const WIN_CHUNK_PREFIX: &str = "INBOX_CHUNKED:v1:";
/// A chunk's size in UTF-16 code units: 2,300 bytes, comfortably below the 2,560-byte limit.
#[cfg(target_os = "windows")]
const WIN_MAX_UTF16_UNITS: usize = 1150;
/// The login keychain's item, its account and service (round 12: to tag it); on Windows, the store
/// the item's chunks live in.
struct Keychain(
    keyring_core::Entry,
    String,
    &'static str,
    #[cfg(target_os = "windows")] Arc<keyring_core::CredentialStore>,
);
#[cfg(target_os = "windows")]
impl Keychain {
    /// Chunk `i`'s entry: the item's account with `.{i}` after it, in the same store and service.
    fn chunk(&self, i: usize) -> keyring_core::Result<keyring_core::Entry> {
        keyring_core::Entry::new_in_store(&self.3, self.2, &format!("{}.{i}", self.1))
    }
    /// Deletes chunk `i`; whether it was there (`NoEntry`: it was not).
    fn take_chunk(&self, i: usize) -> keyring_core::Result<bool> {
        match self.chunk(i)?.delete_credential() {
            Ok(()) => Ok(true),
            Err(keyring_core::Error::NoEntry) => Ok(false),
            Err(e) => Err(e),
        }
    }
}
/// `p` cut into pieces of at most WIN_MAX_UTF16_UNITS UTF-16 code units, on char boundaries.
#[cfg(target_os = "windows")]
fn win_chunks(p: &str) -> Vec<&str> {
    let mut chunks = Vec::new();
    let (mut start, mut units) = (0, 0);
    for (i, c) in p.char_indices() {
        let width = c.len_utf16();
        if units + width > WIN_MAX_UTF16_UNITS {
            chunks.push(&p[start..i]);
            start = i;
            units = 0;
        }
        units += width;
    }
    chunks.push(&p[start..]);
    chunks
}
impl SecretStore for Keychain {
    #[cfg(not(target_os = "windows"))]
    fn put(&self, p: &str) -> Result<()> {
        self.0.set_password(p).map_err(prompts_off)?;
        // Round 12: the item names this profile (best effort: an item written is never lost
        // for want of its tag).
        tag_in(self.2, &self.1, false);
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    fn get(&self) -> Result<Zeroizing<String>> {
        Ok(Zeroizing::new(self.0.get_password().map_err(prompts_off)?))
    }
    #[cfg(not(target_os = "windows"))]
    fn remove(&self) -> Result<()> {
        match self.0.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
            Err(e) => Err(prompts_off(e)),
        }
    }
    #[cfg(target_os = "windows")]
    fn put(&self, p: &str) -> Result<()> {
        if p.encode_utf16().count() <= WIN_MAX_UTF16_UNITS && !p.starts_with(WIN_CHUNK_PREFIX) {
            self.0.set_password(p).map_err(prompts_off)?;
            // A secret that fits one entry has no chunks: a longer one's are removed.
            let mut i = 1;
            while self.take_chunk(i)? {
                i += 1;
            }
            return Ok(());
        }
        // The chunks go first: a crash before the item is written never leaves it naming chunks
        // that aren't there.
        let chunks = win_chunks(p);
        for (i, chunk) in chunks.iter().enumerate().skip(1) {
            self.chunk(i)?.set_password(chunk).map_err(prompts_off)?;
        }
        self.0.set_password(&format!("{WIN_CHUNK_PREFIX}{}\n{}", chunks.len(), chunks[0])).map_err(prompts_off)?;
        // Anything from the count on is a longer secret's leftover.
        let mut i = chunks.len();
        while self.take_chunk(i)? {
            i += 1;
        }
        Ok(())
    }
    #[cfg(target_os = "windows")]
    fn get(&self) -> Result<Zeroizing<String>> {
        let header = Zeroizing::new(self.0.get_password().map_err(prompts_off)?);
        let Some(rest) = header.strip_prefix(WIN_CHUNK_PREFIX) else {
            return Ok(header);
        };
        let (count, first) = rest.split_once('\n').ok_or("chunked credential has no chunk count")?;
        let count: usize = count.parse().map_err(|_| "chunked credential has no chunk count")?;
        let mut s = Zeroizing::new(String::with_capacity(header.len()));
        s.push_str(first);
        for i in 1..count {
            s.push_str(&Zeroizing::new(self.chunk(i)?.get_password().map_err(prompts_off)?));
        }
        Ok(s)
    }
    #[cfg(target_os = "windows")]
    fn remove(&self) -> Result<()> {
        match self.0.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
            Err(e) => Err(prompts_off(e)),
        }?;
        // A chunked secret's chunks go too, from 1, stopping at the first missing one (or at 64).
        for i in 1..=64 {
            if !self.take_chunk(i)? {
                break;
            }
        }
        Ok(())
    }
}
/// Round 11 (the Mac agent's kit, a build signed as the release): with user interaction off,
/// macOS answers a read it would have asked about (an item another program made, a locked
/// keychain) with -25293 errSecAuthFailed as well as -25308 errSecInteractionNotAllowed.
/// Inside without_prompts no person can have refused anything, so both are "would ask".
fn prompts_off(e: keyring_core::Error) -> Box<dyn std::error::Error> {
    off_aware(Box::new(e))
}
/// Any store's failure, as above (the login keychain's, the debug test keychain's).
fn off_aware(e: Box<dyn std::error::Error>) -> Box<dyn std::error::Error> {
    if PROMPTS_OFF.with(|p| p.get()) && matches!(os_status(&*e), Some(-25293 | -25308)) {
        return Box::new(TestFailure("keychainWouldAsk"));
    }
    e
}
/// The OSStatus somewhere in an error's chain (macOS).
fn os_status(e: &(dyn std::error::Error + 'static)) -> Option<i32> {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(x) = cur {
        #[cfg(target_os = "macos")]
        if let Some(se) = x.downcast_ref::<security_framework::base::Error>() {
            return Some(se.code());
        }
        cur = x.source();
    }
    None
}
#[cfg(any(unix, windows))]
struct Fixture(PathBuf);
#[cfg(any(unix, windows))]
impl SecretStore for Fixture {
    #[cfg(unix)]
    fn replace(&self, p: &str) -> Result<()> {
        // Never truncate a live grant: a crash before rename leaves the old token usable.
        let tmp = Fixture(self.0.with_extension("rotate"));
        unlink(&tmp.0)?;
        tmp.put(p)?;
        if let Err(e) = fs::rename(&tmp.0, &self.0) {
            unlink(&tmp.0)?;
            return Err(e.into());
        }
        Ok(())
    }
    #[cfg(windows)]
    fn replace(&self, p: &str) -> Result<()> {
        // Never truncate a live grant: a crash before rename leaves the old token usable.
        let tmp = Fixture(self.0.with_extension("rotate"));
        unlink(&tmp.0)?;
        tmp.put(p)?;
        if let Err(e) = inbox_platform::atomic_replace(&tmp.0, &self.0) {
            unlink(&tmp.0)?;
            return Err(e.into());
        }
        Ok(())
    }
    #[cfg(unix)]
    fn put(&self, p: &str) -> Result<()> {
        if let Some(t) = test_failure() {
            return Err(Box::new(t));
        }
        WRITTEN.lock().unwrap_or_else(|e| e.into_inner()).insert(self.0.clone());
        if p.len() > 4096 {
            return Err("credential exceeds fixture limit".into());
        }
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&self.0)?;
        if let Err(e) = f.write_all(p.as_bytes()).and_then(|_| f.sync_all()) {
            fs::remove_file(&self.0)?;
            return Err(e.into());
        }
        Ok(())
    }
    #[cfg(windows)]
    fn put(&self, p: &str) -> Result<()> {
        if let Some(t) = test_failure() {
            return Err(Box::new(t));
        }
        WRITTEN.lock().unwrap_or_else(|e| e.into_inner()).insert(self.0.clone());
        if p.len() > 4096 {
            return Err("credential exceeds fixture limit".into());
        }
        let mut f = fs::OpenOptions::new().write(true).create_new(true).open(&self.0)?;
        if let Err(e) = f.write_all(p.as_bytes()).and_then(|_| f.sync_all()) {
            fs::remove_file(&self.0)?;
            return Err(e.into());
        }
        drop(f);
        // Windows has no mode 0600: the file's DACL must grant this user alone, or the file is
        // removed rather than left readable by others.
        if let Err(e) = inbox_platform::restrict_owner_file(&self.0) {
            fs::remove_file(&self.0)?;
            return Err(e.into());
        }
        Ok(())
    }
    #[cfg(unix)]
    fn get(&self) -> Result<Zeroizing<String>> {
        use std::os::unix::fs::PermissionsExt;
        // Round 11: INBOX_TEST_KEYCHAIN_ASK=1 (test profiles): a read with prompts off fails as
        // macOS would when an item's access list doesn't trust this build; with prompts allowed
        // (the person asked) it reads.
        // (Items this process wrote are trusted by it, as a real keychain's are.)
        if inbox_source::lab_var_os!("INBOX_TEST_KEYCHAIN_ASK").is_some() && PROMPTS_OFF.with(|p| p.get()) && !WRITTEN.lock().unwrap_or_else(|e| e.into_inner()).contains(&self.0) {
            return Err(Box::new(TestFailure("keychainWouldAsk")));
        }
        let m = fs::symlink_metadata(&self.0)?;
        if !m.is_file() || m.permissions().mode() & 0o777 != 0o600 || m.len() > 4096 {
            return Err("unsafe fixture credential file".into());
        }
        let mut s = Zeroizing::new(String::new());
        fs::File::open(&self.0)?.take(4097).read_to_string(&mut s)?;
        Ok(s)
    }
    #[cfg(windows)]
    fn get(&self) -> Result<Zeroizing<String>> {
        let m = fs::metadata(&self.0)?;
        if !m.is_file() || !inbox_platform::is_owner_only(&self.0).unwrap_or(false) || m.len() > 4096 {
            return Err("unsafe fixture credential file".into());
        }
        let mut s = Zeroizing::new(String::new());
        fs::File::open(&self.0)?.take(4097).read_to_string(&mut s)?;
        Ok(s)
    }
    fn remove(&self) -> Result<()> {
        unlink(&self.0.with_extension("rotate"))?;
        unlink(&self.0)
    }
}
#[cfg(any(unix, windows))]
fn unlink(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}
/// The shared mail DR, further restricted to the helper's own identifier.
/// None unless scripts/install-app.sh compiled this build (APLOS_TEAM_ID).
#[cfg(target_os = "macos")]
fn helper_requirement() -> Option<String> {
    let team = option_env!("APLOS_TEAM_ID").filter(|t| t.len() == 10 && t.bytes().all(|b| b.is_ascii_alphanumeric()))?;
    let mail = include_str!("../../../scripts/aplos-mail.req").trim().replace("@TEAM@", team);
    Some(format!("identifier \"me.kainoa.aplos.inboxctl\" and ({mail})"))
}
/// Whether this program is the released, signed inboxctl helper (checked by the system against
/// the running code; false for a debug, ad-hoc or unsigned build).
pub fn signed_release_helper() -> bool {
    // A Developer ID-signed debug inboxctl (bundle-mac.sh --sign-debug) carries the same
    // identifier and team as the release, so the requirement alone would let it through (Mac
    // round 15, the same hole the app's guard had in round 13). A debug build passes only while
    // it keeps every secret in a test keychain (INBOX_TEST_KEYCHAIN), so it can be rehearsed on
    // one and never reach the person's own keychains.
    if cfg!(all(feature = "lab", not(debug_assertions))) {
        return false;
    }
    if cfg!(debug_assertions) && inbox_source::lab_var_os!("INBOX_TEST_KEYCHAIN").is_none_or(|p| p.is_empty()) {
        return false;
    }
    #[cfg(target_os = "macos")]
    {
        helper_requirement().is_some_and(|r| helper_matches(&r))
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}
#[cfg(target_os = "macos")]
fn helper_matches(requirement: &str) -> bool {
    use security_framework::os::macos::code_signing::{Flags, SecCode, SecRequirement};
    use std::str::FromStr;
    let Ok(req) = SecRequirement::from_str(requirement) else { return false };
    SecCode::for_self(Flags::NONE).and_then(|c| c.check_validity(Flags::NONE, &req)).is_ok()
}

/// Old-team code already has access and cannot prove that the new helper does.
#[cfg(all(target_os = "macos", not(debug_assertions), not(feature = "lab")))]
pub fn signed_transition_helper() -> bool {
    helper_requirement().is_some_and(|r| helper_matches(&format!(r#"({r}) and certificate leaf[subject.OU] = "5NZ4Q7NXJ4""#)))
}

#[cfg(all(target_os = "macos", not(debug_assertions), not(feature = "lab")))]
pub enum MailItemAccess {
    Accessible,
    NeedsApproval,
    Missing,
}

/// Exercise a single mail item's normal read through the credential broker. Its zeroizing
/// buffer is dropped immediately; only success or a reason reaches the caller. macOS owns
/// the consent dialog and any resulting change to the ACL. Nothing rewrites the item.
#[cfg(all(target_os = "macos", not(debug_assertions), not(feature = "lab")))]
pub fn transition_mail_item(profile: &Path, handle: &str, allow: bool) -> Result<MailItemAccess> {
    use security_framework::os::macos::keychain::SecKeychain;
    if allow && policy() != Policy::Write {
        return Err(Box::new(NotAllowed("this command can't request a keychain grant")));
    }
    let item = open(profile, handle, "", false, false)?;
    let quiet = || -> Result<()> {
        // Fail closed if macOS cannot disable interaction, including in --check mode.
        let _quiet = SecKeychain::disable_user_interaction()?;
        item.get().map(drop)
    };
    match quiet() {
        Ok(()) => return Ok(MailItemAccess::Accessible),
        Err(e) if reason(&*e) == "keychainMissing" => return Ok(MailItemAccess::Missing),
        Err(e) if matches!(os_status(&*e), Some(-25308 | -25293)) => {}
        Err(e) => return Err(reason(&*e).into()),
    }
    if !allow { return Ok(MailItemAccess::NeedsApproval); }
    item.get().map(drop).map_err(|e| format!("Access not granted ({}). Stopped.", reason(&*e)))?;
    quiet().map_err(|_| "Access is not persistent. Choose Always Allow for this item.")?;
    Ok(MailItemAccess::Accessible)
}

/// One item's account, created date and comment (round 12: the comment names its profile).
pub type KeychainItem = (String, Option<String>, Option<String>);
/// Round 12: what an item's comment says when it names the profile that wrote it.
pub const TAG_PREFIX: &str = "me.kainoa.aplos profile ";
static PROFILE_TAG: std::sync::OnceLock<String> = std::sync::OnceLock::new();
/// The profile this process works for (its own id, from the store): the tag of every item it
/// writes from now on.
pub fn set_profile_tag(id: &str) {
    let _set = PROFILE_TAG.set(format!("{TAG_PREFIX}{id}"));
}
/// Name this profile in an item's comment (macOS; elsewhere nothing). Only when it has no tag
/// (`only_untagged`, for items this profile's tables name at start) or always (just written).
/// Prompts off; a failure is noted, not an error.
pub fn tag(account: &str, only_untagged: bool) {
    tag_in(SERVICE, account, only_untagged);
}
fn tag_in(service: &str, account: &str, only_untagged: bool) {
    let Some(t) = PROFILE_TAG.get() else { return };
    if policy() != Policy::Write || standin_log().is_some() {
        return;
    }
    #[cfg(target_os = "macos")]
    {
        use security_framework::item::{ItemClass, ItemSearchOptions, ItemUpdateOptions, update_item};
        if only_untagged {
            let current = without_prompts(|| {
                let mut q = ItemSearchOptions::new();
                q.class(ItemClass::generic_password()).service(service).account(account).load_attributes(true).limit(security_framework::item::Limit::Max(1));
                #[cfg(debug_assertions)]
                if let Some(k) = inbox_source::lab_var_os!("INBOX_TEST_KEYCHAIN").filter(|p| !p.is_empty()).and_then(|p| security_framework::os::macos::keychain::SecKeychain::open(PathBuf::from(p)).ok()) {
                    q.keychains(std::slice::from_ref(&k));
                    return q.search();
                }
                q.search()
            });
            match current {
                Ok(v) if v.iter().filter_map(|r| r.simplify_dict()).any(|d| d.get("icmt").is_some_and(|c| c.starts_with(TAG_PREFIX))) => return,
                Ok(_) => {}
                Err(_) => return,
            }
        }
        let mut q = ItemSearchOptions::new();
        q.class(ItemClass::generic_password()).service(service).account(account);
        // A debug build's test keychain (INBOX_TEST_KEYCHAIN): the item is there, never in the
        // person's own keychains (Mac round 16).
        #[cfg(debug_assertions)]
        let test = inbox_source::lab_var_os!("INBOX_TEST_KEYCHAIN").filter(|p| !p.is_empty()).and_then(|p| security_framework::os::macos::keychain::SecKeychain::open(PathBuf::from(p)).ok());
        #[cfg(debug_assertions)]
        if let Some(k) = &test {
            q.keychains(std::slice::from_ref(k));
        }
        let mut u = ItemUpdateOptions::default();
        u.set_comment(t);
        if let Err(e) = without_prompts(|| update_item(&q, &u))
            && std::env::var_os("INBOX_LOG").is_some()
        {
            eprintln!("source-imap: keychain item not tagged ({})", e.code());
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (service, account, only_untagged, t);
}
/// The items of this app's service in the person's keychains (round 11: keychain-orphans):
/// (account, created, comment), attributes only, never a secret; prompts off. Counted; Write
/// only. The comment names the profile that wrote the item (round 12), when it does.
pub fn list_items() -> Result<Vec<KeychainItem>> {
    count("list", "*");
    if policy() != Policy::Write {
        return Err(Box::new(NotAllowed("this command doesn't write the credential store")));
    }
    if standin_log().is_some() {
        return Ok(vec![]);
    }
    #[cfg(target_os = "macos")]
    {
        use security_framework::item::{ItemClass, ItemSearchOptions, Limit};
        // A debug build's test keychain (INBOX_TEST_KEYCHAIN), as `open` uses for every item:
        // listed there, never in the person's own keychains (Mac round 15).
        #[cfg(debug_assertions)]
        let test = match inbox_source::lab_var_os!("INBOX_TEST_KEYCHAIN").filter(|p| !p.is_empty()) {
            Some(p) => Some(security_framework::os::macos::keychain::SecKeychain::open(PathBuf::from(p))?),
            None => None,
        };
        #[cfg(not(debug_assertions))]
        let test: Option<security_framework::os::macos::keychain::SecKeychain> = None;
        let found = without_prompts(|| {
            let mut q = ItemSearchOptions::new();
            q.class(ItemClass::generic_password()).service(SERVICE).load_attributes(true).limit(Limit::All);
            if let Some(k) = &test {
                q.keychains(std::slice::from_ref(k));
            }
            q.search()
        });
        match found {
            Ok(v) => Ok(v.iter().filter_map(|r| r.simplify_dict()).filter_map(|d| Some((d.get("acct")?.clone(), d.get("cdat").cloned(), d.get("icmt").cloned()))).collect()),
            Err(e) if e.code() == -25300 => Ok(vec![]),
            Err(e) if matches!(e.code(), -25293 | -25308) => Err(Box::new(TestFailure("keychainWouldAsk"))),
            Err(e) => Err(Box::new(e)),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(vec![])
    }
}

#[cfg(test)]
mod tests {
    use super::reason;

    fn platform(msg: &str) -> keyring_core::Error {
        keyring_core::Error::PlatformFailure(Box::new(std::io::Error::other(msg.to_owned())))
    }

    // What every platform's store reports, named the same way the Mac's are (Windows round 1).
    #[test]
    fn store_errors_are_named_on_every_platform() {
        assert_eq!(reason(&keyring_core::Error::NoEntry), "keychainMissing");
        assert_eq!(reason(&keyring_core::Error::NoStorageAccess(Box::new(std::io::Error::other("no logon session")))), "keychainUnavailable");
        assert_eq!(reason(&platform("ERROR_INVALID_PARAMETER")), "keychainError");
        assert_eq!(reason(&keyring_core::Error::TooLong("secret".into(), 2560)), "keychainError");
    }
}
