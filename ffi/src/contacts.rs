//! Contacts input: what the iOS app reads from `CNContactStore`, the mapping
//! to core records, and the reconcile export. Record ids and native ids are
//! persisted contracts. Nothing here logs record contents.

use scissors_core::integrity::{ReadScope, SourceSummary};
use scissors_core::model::{AccountRef, Record, RecordId, Source};
use scissors_core::time::Timestamp;
use sha2::{Digest, Sha256};

use crate::{FfiError, ScissorsSession};

#[derive(Debug, Clone, uniffi::Record)]
pub struct AccountInput {
    /// `CNContainer.identifier`.
    pub id: String,
    pub display: String,
    pub read_only: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ContactInput {
    /// `CNContact.identifier`.
    pub identifier: String,
    pub given_name: String,
    pub family_name: String,
    pub organization: String,
    pub nickname: String,
    pub phones: Vec<String>,
    pub emails: Vec<String>,
    /// First 8 bytes of SHA-256(thumbnailImageData), big-endian.
    pub thumbnail_sha256_prefix: Option<u64>,
    /// Unified-contact members, for OS-joined merging.
    pub linked_identifiers: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ReadScopeView {
    /// Every contact in the account. A read that loses too much of the
    /// account is not trusted: see `SourceSummaryView::suspect_drop`.
    Full,
    /// Only some contacts (limited access): nothing is reported gone.
    Limited,
    /// The app knows the account itself is gone from the device (its
    /// container was removed): processed like `Full` without the
    /// suspect-drop guard, so the account's people become one
    /// mass-disappearance card (or verified cuts).
    AccountRemoved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct SourceSummaryView {
    pub added: u32,
    pub updated: u32,
    pub verified_cuts: u32,
    pub new_cards: u32,
    /// The `Full` read would have made too much of the account disappear
    /// (half or more of it and at least 20 people, or all of it) to be
    /// trusted: it was taken in as `Limited`, so nothing was reported gone
    /// and no cut was verified. Typical causes: permission revoked, account
    /// signed out, a sync still filling in. Re-read later; if the app
    /// knows the account was removed, read it with `AccountRemoved`.
    pub suspect_drop: bool,
}

fn clamp(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

impl From<SourceSummary> for SourceSummaryView {
    fn from(s: SourceSummary) -> Self {
        Self {
            added: clamp(s.added),
            updated: clamp(s.updated),
            verified_cuts: clamp(s.verified_cuts),
            new_cards: clamp(s.new_cards),
            suspect_drop: s.suspect_drop,
        }
    }
}

impl From<ReadScopeView> for ReadScope {
    fn from(s: ReadScopeView) -> Self {
        match s {
            ReadScopeView::Full => ReadScope::Full,
            ReadScopeView::Limited => ReadScope::Limited,
            ReadScopeView::AccountRemoved => ReadScope::AccountRemoved,
        }
    }
}

/// "given family" trimmed, else organization, else nickname, else none.
fn display_name(c: &ContactInput) -> Option<String> {
    [
        format!("{} {}", c.given_name.trim(), c.family_name.trim()),
        c.organization.clone(),
        c.nickname.clone(),
    ]
    .into_iter()
    .map(|s| s.trim().to_string())
    .find(|s| !s.is_empty())
}

pub(crate) fn record_id(identifier: &str) -> RecordId {
    RecordId(format!("contacts:{identifier}"))
}

fn put(h: &mut Sha256, bytes: &[u8]) {
    h.update((bytes.len() as u64).to_be_bytes());
    h.update(bytes);
}

/// Stable across Rust versions (this value is persisted): SHA-256 over the
/// mapped fields in a fixed, length-prefixed order, first 8 bytes.
fn version_hash(name: &Option<String>, c: &ContactInput) -> u64 {
    let mut h = Sha256::new();
    match name {
        Some(n) => {
            h.update([1]);
            put(&mut h, n.as_bytes());
        }
        None => h.update([0]),
    }
    for list in [&c.phones, &c.emails] {
        h.update((list.len() as u64).to_be_bytes());
        for s in list {
            put(&mut h, s.as_bytes());
        }
    }
    match c.thumbnail_sha256_prefix {
        Some(p) => {
            h.update([1]);
            h.update(p.to_be_bytes());
        }
        None => h.update([0]),
    }
    let d = h.finalize();
    u64::from_be_bytes(d[..8].try_into().expect("sha256 is 32 bytes"))
}

/// The version the core gives this contact: the same value a reconcile
/// stores and a delete or combine task carries (`TaskKindView`'s
/// `version`/`versions`). Right before a delete or combine, the app
/// re-reads the contact and compares this with the task's version: a
/// different value means it changed since the decision (§11.1).
#[uniffi::export]
pub fn contact_version(contact: ContactInput) -> u64 {
    version_hash(&display_name(&contact), &contact)
}

pub(crate) fn to_record(account: &AccountRef, c: &ContactInput) -> Record {
    let name = display_name(c);
    Record {
        id: record_id(&c.identifier),
        source: Source::Contacts(account.clone()),
        native_id: c.identifier.clone(),
        handle: None,
        version: version_hash(&name, c),
        display_name: name,
        phones: c.phones.clone(),
        emails: c.emails.clone(),
        photo_hash: c.thumbnail_sha256_prefix,
        default_avatar: false,
        is_group: false,
        account_created: None,
        following: None,
        followers: None,
        mutuals: 0,
        last_interaction: None,
        last_post: None,
        connected_since: None,
        edited_at: None,
    }
}

/// One entry per identifier, the last one wins; first-seen order is kept.
fn dedupe(contacts: Vec<ContactInput>) -> Vec<ContactInput> {
    let mut out: Vec<ContactInput> = Vec::with_capacity(contacts.len());
    let mut at: std::collections::HashMap<String, usize> = Default::default();
    for c in contacts {
        match at.get(&c.identifier) {
            Some(&i) => out[i] = c,
            None => {
                at.insert(c.identifier.clone(), out.len());
                out.push(c);
            }
        }
    }
    out
}

/// One group per contact that has linked members: itself plus the members.
fn joined_groups(contacts: &[ContactInput]) -> Vec<Vec<RecordId>> {
    contacts
        .iter()
        .filter(|c| !c.linked_identifiers.is_empty())
        .map(|c| {
            let mut g = vec![record_id(&c.identifier)];
            g.extend(c.linked_identifiers.iter().map(|i| record_id(i)));
            g.sort();
            g.dedup();
            g
        })
        .collect()
}

#[uniffi::export]
impl ScissorsSession {
    /// Takes in a read of one contacts account. With `Limited` the rest of
    /// the account is assumed unchanged and nothing is reported as gone.
    /// `now` is Unix seconds. Linked identifiers not in this read resolve
    /// against people already known; unknown ones are ignored. A repeated
    /// identifier keeps its last entry. Writes the snapshot before returning (R10).
    pub fn reconcile_contacts(
        &self,
        account: AccountInput,
        contacts: Vec<ContactInput>,
        scope: ReadScopeView,
        now: i64,
    ) -> Result<SourceSummaryView, FfiError> {
        let account = AccountRef {
            id: account.id,
            display: account.display,
            read_only: account.read_only,
            also_in: String::new(),
        };
        let contacts = dedupe(contacts);
        let fresh: Vec<Record> = contacts.iter().map(|c| to_record(&account, c)).collect();
        let joined = joined_groups(&contacts);
        let mut state = self.lock()?;
        let summary = state.session.reconcile_source_joined(
            &Source::Contacts(account),
            fresh,
            scope.into(),
            Timestamp(now),
            joined,
        )?;
        state.persist_change()?;
        Ok(summary.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LogStoreCallback, SessionConfig, SnapshotStoreCallback, StoreFailure};
    use std::sync::{Arc, Mutex};

    fn contact(id: &str) -> ContactInput {
        ContactInput {
            identifier: id.into(),
            given_name: "Ana".into(),
            family_name: "Ruiz".into(),
            organization: String::new(),
            nickname: String::new(),
            phones: vec!["+1 555 0100".into()],
            emails: vec![],
            thumbnail_sha256_prefix: None,
            linked_identifiers: vec![],
        }
    }

    fn account() -> AccountRef {
        AccountRef {
            id: "icloud".into(),
            display: "iCloud".into(),
            read_only: false,
            also_in: String::new(),
        }
    }

    #[test]
    fn record_id_golden() {
        let r = to_record(&account(), &contact("ABC-123:ABPerson"));
        assert_eq!(r.id, RecordId("contacts:ABC-123:ABPerson".into()));
        assert_eq!(r.native_id, "ABC-123:ABPerson");
        assert!(!r.default_avatar);
    }

    #[test]
    fn display_name_falls_back_to_organization_then_nickname() {
        let mut c = contact("x");
        assert_eq!(display_name(&c).as_deref(), Some("Ana Ruiz"));
        c.family_name = String::new();
        assert_eq!(display_name(&c).as_deref(), Some("Ana"));
        c.given_name = " ".into();
        c.organization = "Acme".into();
        c.nickname = "Nick".into();
        assert_eq!(display_name(&c).as_deref(), Some("Acme"));
        c.organization = String::new();
        assert_eq!(display_name(&c).as_deref(), Some("Nick"));
        c.nickname = String::new();
        assert_eq!(display_name(&c), None);
    }

    #[test]
    fn edit_changes_version_and_same_input_does_not() {
        let a = to_record(&account(), &contact("x"));
        assert_eq!(a.version, to_record(&account(), &contact("x")).version);
        let mut edited = contact("x");
        edited.phones.push("+1 555 0101".into());
        assert_ne!(a.version, to_record(&account(), &edited).version);
        let mut renamed = contact("x");
        renamed.given_name = "Anna".into();
        assert_ne!(a.version, to_record(&account(), &renamed).version);
        let mut photo = contact("x");
        photo.thumbnail_sha256_prefix = Some(7);
        assert_ne!(a.version, to_record(&account(), &photo).version);
    }

    /// The persisted version must not drift between builds.
    #[test]
    fn duplicate_identifiers_keep_the_last() {
        let mut second = contact("A");
        second.given_name = "Second".into();
        let out = dedupe(vec![contact("A"), contact("B"), second]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].given_name, "Second");
        let session = open(Arc::new(Snap(Mutex::new(0))));
        let s = session
            .reconcile_contacts(
                acct_in(),
                vec![contact("A"), contact("A")],
                ReadScopeView::Full,
                1,
            )
            .unwrap();
        assert_eq!(s.added, 1);
    }

    #[test]
    fn version_hash_is_pinned() {
        let r = to_record(&account(), &contact("x"));
        assert_eq!(r.version, 3_246_806_733_913_269_415);
    }

    struct Mem(Mutex<Vec<Vec<u8>>>);
    impl LogStoreCallback for Mem {
        fn append_durable(&self, e: Vec<u8>) -> Result<(), StoreFailure> {
            self.0.lock().unwrap().push(e);
            Ok(())
        }
        fn read_all(&self) -> Result<Vec<Vec<u8>>, StoreFailure> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn discard_last(&self) -> Result<(), StoreFailure> {
            self.0.lock().unwrap().pop();
            Ok(())
        }
    }
    struct Snap(Mutex<u32>);
    impl SnapshotStoreCallback for Snap {
        fn read(&self) -> Result<Option<Vec<u8>>, StoreFailure> {
            Ok(None)
        }
        fn write_atomic(&self, _: Vec<u8>) -> Result<(), StoreFailure> {
            *self.0.lock().unwrap() += 1;
            Ok(())
        }
    }

    fn open(snap: Arc<Snap>) -> Arc<ScissorsSession> {
        let config = SessionConfig {
            device_id: "d".into(),
            default_country: "US".into(),
            batch_seed: 1,
        };
        ScissorsSession::open(config, Arc::new(Mem(Mutex::new(vec![]))), snap, vec![0; 32]).unwrap()
    }

    fn acct_in() -> AccountInput {
        AccountInput {
            id: "icloud".into(),
            display: "iCloud".into(),
            read_only: false,
        }
    }

    #[test]
    fn linked_identifiers_merge_into_one_person() {
        let snap = Arc::new(Snap(Mutex::new(0)));
        let session = open(snap.clone());
        let mut a = contact("A");
        a.linked_identifiers = vec!["B".into()];
        let mut b = contact("B");
        b.given_name = "Ana M.".into();
        let c = contact("C");
        let before = *snap.0.lock().unwrap();
        let s = session
            .reconcile_contacts(acct_in(), vec![a, b, c], ReadScopeView::Full, 1000)
            .unwrap();
        assert_eq!(s.added, 3);
        assert_eq!(*snap.0.lock().unwrap(), before + 1, "R10: snapshot written");
        let st = session.lock().unwrap();
        let g = st.session.graph();
        let node = |i: &str| g.node_of(&record_id(i)).cloned();
        assert!(node("A").is_some());
        assert_eq!(node("A"), node("B"));
        assert_ne!(node("A"), node("C"));
    }
}
