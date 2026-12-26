//! An IMAP account's other addresses, as the person says them (inbox-store's addresses.rs).
use super::*;
use std::sync::Mutex;

/// Conversations looked at in one portion, and the pause before it: whatever else is asked meanwhile
/// (a send, a Done) is done in between. Each portion moves the list on, and a Done asked of the list
/// before is asked again: the pause leaves it the time to get through.
const PORTION: usize = 100;
const PAUSE: Duration = Duration::from_millis(100);
/// How many can be said at once.
const MOST: usize = 100;
/// In the profile's folder while a sorting isn't done: the accounts, and the addresses it is for.
const UNSORTED: &str = "addresses-to-sort.json";
type Unsorted = BTreeMap<String, BTreeSet<String>>;

pub(super) struct Resort {
    a: String,
    after: Option<(i64, String)>,
    /// Which sorting of the account's this is: one begun since takes its place.
    turn: u64,
}
/// The sortings on their way, by account: the turn, and the addresses.
#[derive(Default)]
pub(super) struct Resorts {
    turn: u64,
    going: BTreeMap<String, (u64, Vec<String>)>,
}
/// The address lines of an account's newest mail, on their way from its server on a connection of
/// their own: begun as the account is signed in to, so that they are here about when it is added.
pub(super) struct Heads {
    got: Arc<Mutex<Vec<s::AddressHead>>>,
    done: watch::Receiver<bool>,
    job: tokio::task::AbortHandle,
    since: Instant,
}
impl Drop for Heads {
    fn drop(&mut self) {
        self.job.abort();
    }
}
/// How long a server is given for them, and how long what it gave is kept.
const HEADS_TIME: Duration = Duration::from_secs(30);
const HEADS_KEPT: Duration = Duration::from_secs(180);
impl Heads {
    pub(super) fn begin(source: impl Future<Output = Result<Imap>> + Send + 'static) -> Self {
        let got: Arc<Mutex<Vec<s::AddressHead>>> = Arc::default();
        let (told, done) = watch::channel(false);
        let into = got.clone();
        let job = tokio::spawn(async move {
            let read = async {
                let source = source.await?;
                source.address_heads(&|page| into.lock().unwrap_or_else(|p| p.into_inner()).extend(page)).await?;
                // (The connection goes with its source.)
                Ok::<_, Fault>(())
            };
            match tokio::time::timeout(HEADS_TIME, caught("addressLines", read)).await {
                Ok(Ok(())) | Err(_) => {}
                Ok(Err(e)) => crate::log::note("reading the address lines failed", format!("{e:?}")),
            }
            let _heard = told.send(true);
        });
        Self { got, done, job: job.abort_handle(), since: Instant::now() }
    }
}
impl Worker {
    /// An account just added: the lines read since its sign-in are its.
    pub(super) fn keep_heads(&mut self, a: &str, heads: Option<Heads>) {
        self.heads_read.retain(|_, h| h.since.elapsed() < HEADS_KEPT);
        if let Some(h) = heads {
            self.heads_read.insert(a.to_owned(), h);
        }
    }
    pub(super) fn look_for_addresses(&mut self, id: u64, account: &str, within: Duration) -> Result<()> {
        let c = self.config(account)?;
        let a = c.name.clone();
        self.keep_heads(&a, None);
        if self.store.rewrites_from(&a)? {
            self.reply(id, Ok(Answer::SuggestedAddresses(vec![])));
            return Ok(());
        }
        if !self.heads_read.contains_key(&a) {
            let google::Remote::Imap(c, fixture) = self.remote(&a)? else { return Err(Fault::Invalid) };
            let dir = self.dir.clone();
            self.keep_heads(&a, Some(Heads::begin(async move { connect(c, dir, fixture, vec![], false).await })));
        }
        let Some(h) = self.heads_read.get(&a) else { return Err(Fault::Invalid) };
        let (got, mut done) = (h.got.clone(), h.done.clone());
        self.jobs.spawn(async move {
            // In time or not, what has come is the answer.
            let _in_time = tokio::time::timeout(within.min(Duration::from_secs(15)), done.wait_for(|d| *d)).await;
            let heads = got.lock().unwrap_or_else(|p| p.into_inner()).clone();
            Done::Heads { id, a, heads }
        });
        Ok(())
    }
    pub(super) fn change_addresses(&mut self, a: String, confirm: Vec<inbox_api::mail::OwnAddress>, drop: Vec<String>) -> Result<()> {
        if confirm.len() + drop.len() > MOST {
            return Err(Fault::Invalid);
        }
        let drop: Vec<String> = drop.iter().map(|v| v.trim().to_owned()).collect();
        let confirm: Vec<(String, String)> = confirm.into_iter().map(|o| (o.address.trim().to_owned(), o.name.unwrap_or_default().trim().to_owned())).collect();
        let plain = |v: &String| inbox_mail::plain_address(v);
        if !confirm.iter().map(|(v, _)| v).chain(&drop).all(plain) || confirm.iter().any(|(_, n)| n.len() > 4096 || n.contains(char::is_control)) {
            return Err(Fault::Invalid);
        }
        // Remembered before the answer is kept: a quit at any moment leaves nothing unsorted.
        let said: BTreeSet<String> = confirm.iter().map(|(v, _)| v).chain(&drop).map(|v| v.to_lowercase()).collect();
        let before = self.unsorted();
        let mut all = before.clone();
        all.entry(a.clone()).or_default().extend(said);
        self.keep_unsorted(&all);
        let changed = match self.store.change_addresses(&a, &confirm, &drop, submission::now()) {
            Ok(changed) => changed,
            Err(e) => {
                self.keep_unsorted(&before);
                return Err(e.into());
            }
        };
        self.changed(vec![a.clone()], vec![], true, true, true, true)?;
        // What an earlier answer left to sort goes on with it, from the start.
        let mut left = before;
        left.entry(a.clone()).or_default().extend(changed);
        left.retain(|_, v| !v.is_empty());
        self.keep_unsorted(&left);
        if let Some(addresses) = left.remove(&a) {
            self.begin_resort(a, addresses);
        }
        Ok(())
    }
    fn unsorted(&self) -> Unsorted {
        std::fs::read(self.dir.join(UNSORTED)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    fn keep_unsorted(&self, left: &Unsorted) {
        let at = self.dir.join(UNSORTED);
        let kept = if left.is_empty() {
            std::fs::remove_file(&at).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
        } else {
            serde_json::to_vec(left).map_err(std::io::Error::other).and_then(|b| std::fs::write(&at, b))
        };
        crate::log::ok_or_note("the addresses to sort by weren't kept", kept);
    }
    /// The app's start: what a quit cut off is sorted now.
    pub(super) fn finish_resorts(&mut self) {
        if self.auto {
            for (a, addresses) in self.unsorted() {
                self.begin_resort(a, addresses);
            }
        }
    }
    fn begin_resort(&mut self, a: String, addresses: BTreeSet<String>) {
        self.resorts.turn += 1;
        let turn = self.resorts.turn;
        self.resorts.going.insert(a.clone(), (turn, addresses.into_iter().collect()));
        self.next_resort(Resort { a, after: None, turn });
    }
    fn next_resort(&mut self, r: Resort) {
        self.jobs.spawn(async move {
            tokio::time::sleep(PAUSE).await;
            Done::Resort(r)
        });
    }
    /// What the person wrote from an address now known as theirs (or no longer) reads the other way
    /// round. The recent conversations with it are sorted again a portion at a time, the newest first,
    /// by this computer's rules alone, after the answer; a quit in between is made up for at the next
    /// start.
    pub(super) fn resort_addresses(&mut self, r: Resort) {
        let Some((_, addresses)) = self.resorts.going.get(&r.a).filter(|(turn, _)| *turn == r.turn).cloned() else { return };
        let next = match self.resort_portion(&r, &addresses) {
            Ok(next) => next,
            // Tried again at the next start.
            Err(e) => {
                self.resorts.going.remove(&r.a);
                return crate::log::note("sorting again for an address failed", format!("{e:?}"));
            }
        };
        if next.is_some() {
            return self.next_resort(Resort { after: next, ..r });
        }
        self.resorts.going.remove(&r.a);
        let mut left = self.unsorted();
        left.remove(&r.a);
        self.keep_unsorted(&left);
    }
    fn resort_portion(&mut self, r: &Resort, addresses: &[String]) -> Result<Option<(i64, String)>> {
        // (An account removed meanwhile has nothing left to sort.)
        let (about, next) = self.store.resort_about(&r.a, addresses, r.after.clone(), PORTION, submission::now())?;
        if !about.is_empty() {
            let answered: Vec<String> = about.iter().filter(|(_, last_word)| *last_word).map(|(c, _)| c.clone()).collect();
            let keys = about.into_iter().map(|(c, _)| Key::new(&r.a, &c)).collect();
            self.aplos_answered_all(&r.a, &answered, keys)?;
        }
        Ok(next)
    }
}
