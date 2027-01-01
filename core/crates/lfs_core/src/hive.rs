//! The one place that spells out Keyhive's type parameters, its random source
//! and the byte form of stored events (Keyhive 0.13).
//!
//! From Keyhive 0.7 on, `Keyhive` has no default type parameters, membership
//! lives in Keyline (`keyline`, with an in-memory store here), and events have
//! one canonical encoding: each is a self-delimiting signed `KH` frame. A
//! stored row is those frames back to back.

use crate::CoreError;
use future_form::Sendable;
use keyhive_codec::traits::{Decode, Encode, StreamDecode};
use keyhive_content::store::memory::MemoryCiphertextStore;
use keyhive_core::content::heads::ContentHeads;
use keyhive_core::event::static_event::StaticEvent;
use keyhive_core::keyhive::Keyhive;
use keyhive_core::listener::no_listener::NoListener;
use keyhive_core::principal::group::id::GroupId;
use keyhive_crypto::digest::Digest;
use keyhive_crypto::identifier::Identifier;
use keyhive_crypto::share_key::{ShareKey, ShareSecretKey};
use keyhive_crypto::signer::memory::MemorySigner;
use keyhive_crypto::verified::Verified;
use keyline::{delegation::Delegation, power::Power};
use keyline_memory::MemoryKeyline;
use rand::{rand_core::UnwrapErr, rngs::SysRng};
use std::collections::{BTreeMap, BTreeSet};

/// What Keyhive names a piece of content by: Subduction's `ChangeId`, so a
/// revocation that records content heads means the same thing here, on the
/// other device and on the relay (F-6 showed that 32 bare bytes don't).
/// `subduction_keyhive` is optional, so a build without it uses `PlainRef`,
/// which encodes identically: stored rows don't depend on the build.
#[cfg(feature = "subduction")]
pub(crate) type ContentRef = subduction_keyhive::change_id::ChangeId;
#[cfg(not(feature = "subduction"))]
pub(crate) type ContentRef = PlainRef;

pub(crate) fn content_ref(hash: [u8; 32]) -> ContentRef {
    #[cfg(feature = "subduction")]
    return ContentRef::new(sedimentree_core::loose_commit::id::CommitId::new(hash));
    #[cfg(not(feature = "subduction"))]
    PlainRef(hash)
}

/// `ChangeId` without the dependency: length-prefixed, 32 bytes only.
#[cfg(any(test, not(feature = "subduction")))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct PlainRef(pub [u8; 32]);

#[cfg(any(test, not(feature = "subduction")))]
impl Encode for PlainRef {
    fn encode_into(&self, out: &mut Vec<u8>) {
        keyhive_codec::prefixed::encode_bytes(&self.0, out);
    }
}

#[cfg(any(test, not(feature = "subduction")))]
impl Decode for PlainRef {
    fn decode(bytes: &[u8]) -> Result<Self, keyhive_codec::error::DecodeError> {
        keyhive_codec::traits::decode_exact(bytes)
    }
}

#[cfg(any(test, not(feature = "subduction")))]
impl StreamDecode for PlainRef {
    fn decode_next(bytes: &[u8]) -> Result<(Self, &[u8]), keyhive_codec::error::DecodeError> {
        let (id, rest) = keyhive_codec::prefixed::decode_bytes(bytes)?;
        let id = id.try_into().map_err(|_| keyhive_codec::error::DecodeError::InvalidField("content ref length"))?;
        Ok((Self(id), rest))
    }
}

pub(crate) type Rng = UnwrapErr<SysRng>;
pub(crate) type Hive = Keyhive<
    Sendable,
    MemorySigner,
    ContentRef,
    Vec<u8>,
    MemoryCiphertextStore<ContentRef, Vec<u8>>,
    NoListener,
    Rng,
    MemoryKeyline<ContentHeads<ContentRef>>,
>;
pub(crate) type Event = StaticEvent<ContentRef>;
pub(crate) type Events = Vec<Event>;

pub(crate) fn rng() -> Rng {
    UnwrapErr(SysRng)
}

pub(crate) async fn new_hive(signer: MemorySigner) -> Result<Hive, CoreError> {
    Keyhive::generate(signer, MemoryCiphertextStore::new(), NoListener, MemoryKeyline::new(), rng())
        .await
        .map_err(|e| CoreError::Ceremony(format!("{e:?}")))
}

pub(crate) fn id_of(signer: &MemorySigner) -> Identifier {
    Identifier::from(&signer.0)
}

pub(crate) fn encode_events(events: &[Event]) -> Vec<u8> {
    let mut out = Vec::new();
    for ev in events {
        ev.encode_into(&mut out);
    }
    out
}

pub(crate) fn decode_events(mut bytes: &[u8]) -> Result<Events, CoreError> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        let (ev, rest) = Event::decode_next(bytes).map_err(|e| CoreError::Ceremony(format!("decode events: {e}")))?;
        out.push(ev);
        bytes = rest;
    }
    Ok(out)
}

/// Every delegation in `events`, its signature checked.
pub(crate) fn delegations(events: &[Event]) -> Result<Vec<Verified<Delegation>>, CoreError> {
    events
        .iter()
        .filter_map(|ev| match ev {
            StaticEvent::Delegated(d) => Some(d.clone().verify()),
            _ => None,
        })
        .collect::<Result<_, _>>()
        .map_err(|e| CoreError::Ceremony(format!("delegation signature: {e}")))
}

/// The subject a certificate row is about: the key that signed its own root
/// edge. That key was discarded at creation, so only creation can produce one.
pub(crate) fn root_subject(events: &[Event]) -> Result<Identifier, CoreError> {
    delegations(events)?
        .iter()
        .find(|d| d.issuer() == d.payload().subject)
        .map(|d| d.issuer())
        .ok_or_else(|| CoreError::Ceremony("row holds no root delegation".into()))
}

/// The certificates about `subject` that `hive` holds: every delegation, and
/// every revocation of one, in a fixed order. Revocations are kept because
/// Keyline reads membership from the whole set: a removed member's delegation
/// arriving again later stays dead only while its revocation is held.
pub(crate) async fn certificates_about(hive: &Hive, subject: Identifier) -> Result<Events, CoreError> {
    let err = |e: &dyn std::fmt::Debug| CoreError::Membership(format!("{e:?}"));
    let all = hive.static_events_for_agent(hive.id()).await.map_err(|e| err(&e))?;
    let mut mine: BTreeSet<Digest<Delegation>> = BTreeSet::new();
    let mut out: Events = Vec::new();
    for ev in all.values() {
        if let StaticEvent::Delegated(d) = ev {
            let v = d.clone().verify().map_err(|e| err(&e))?;
            if v.payload().subject == subject {
                mine.insert(v.digest());
                out.push(ev.clone());
            }
        }
    }
    for ev in all.values() {
        if let StaticEvent::Revoked(r) = ev {
            if mine.contains(&r.clone().verify().map_err(|e| err(&e))?.payload().revoke) {
                out.push(ev.clone());
            }
        }
    }
    out.sort_by_key(|e| e.encode().into_bytes());
    Ok(out)
}

/// Everyone holding a live delegation about `subject` itself, at their
/// effective level (which counts routes through groups too). Keyline has no
/// per-document member map to lock: this is read from the certificate set, so
/// it works for a document whose group-encryption state is not loaded.
pub(crate) async fn direct_members(hive: &Hive, subject: Identifier) -> Result<BTreeMap<Identifier, Power>, CoreError> {
    let err = |e: &dyn std::fmt::Debug| CoreError::Membership(format!("{e:?}"));
    let levels = levels_over(hive, subject).await?;
    let mut out = BTreeMap::new();
    for signed in hive.delegations_about(subject).await.map_err(|e| err(&e))? {
        let who = (*signed).clone().verify().map_err(|e| err(&e))?.payload().audience;
        if let Some(level) = levels.get(&who) {
            out.insert(who, *level);
        }
    }
    Ok(out)
}

/// Everyone who reaches `subject` by any route, with their level.
pub(crate) async fn levels_over(hive: &Hive, subject: Identifier) -> Result<BTreeMap<Identifier, Power>, CoreError> {
    hive.reachable_members(GroupId::from(subject)).await.map_err(|e| CoreError::Membership(format!("{e:?}")))
}

/// A device's exported prekey secrets, as raw key pairs: for counting them,
/// and for checking that none reaches the store.
pub(crate) fn secret_pairs(export: &[u8]) -> Result<BTreeMap<[u8; 32], [u8; 32]>, CoreError> {
    let pairs = BTreeMap::<ShareKey, ShareSecretKey>::decode(export).map_err(|e| CoreError::Frontier(format!("{e}")))?;
    Ok(pairs
        .iter()
        .map(|(pk, sk)| (pk.to_bytes(), sk.as_slice().try_into().expect("a secret is 32 bytes")))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The label every build stores and sends: one length byte, then the hash.
    /// Run with and without the `subduction` feature, this pins both types to
    /// the same bytes.
    #[test]
    fn content_refs_encode_alike_in_every_build() {
        let hash = [9u8; 32];
        let bytes = content_ref(hash).encode().into_bytes();
        assert_eq!(bytes, PlainRef(hash).encode().into_bytes());
        assert_eq!(bytes.len(), 33);
        assert_eq!(ContentRef::decode(&bytes).unwrap(), content_ref(hash));
        assert!(ContentRef::decode(&hash).is_err(), "32 bare bytes, the old label, are refused");
    }
}
