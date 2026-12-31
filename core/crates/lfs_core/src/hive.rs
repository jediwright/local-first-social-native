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

pub(crate) type Rng = UnwrapErr<SysRng>;
pub(crate) type Hive = Keyhive<
    Sendable,
    MemorySigner,
    [u8; 32],
    Vec<u8>,
    MemoryCiphertextStore<[u8; 32], Vec<u8>>,
    NoListener,
    Rng,
    MemoryKeyline<ContentHeads<[u8; 32]>>,
>;
pub(crate) type Event = StaticEvent<[u8; 32]>;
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
