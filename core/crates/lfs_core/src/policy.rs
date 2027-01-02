//! Consumer policy — Run 36 (1b entry), Phase 1 Build Plan v0.1.1 §4 H2.
//!
//! This module is CONSUMER POLICY: the rules this application imposes on
//! its own identity ceremony and on who may grant, stated in the app's own
//! terms. It relies on NO enforcement inside `keyhive_core` — PR #230
//! ("Keyline") moves the grant-side `>= Admin` bar out of core semantics
//! into consumer policy, and the pinned rev `90fe4a51` predates that move;
//! either way the bar lives HERE so an upstream change touches one file
//! (plan §4 H2, v0.1.1 "named policy module" clause). Nothing in this file
//! calls into `keyhive_core`; the mirrored level vocabulary below is a
//! deliberate copy, not an import.
//! Run 38 (D-38 record §1 (ii)-5, source read at `90fe4a51`): the pinned core has
//! NO `>= Admin` delegating rule for `add_member` to move — it refuses escalation
//! (`can > held`) and nothing else. The grant bar below is consumer policy already;
//! it runs BEFORE any `keyhive_core` call, so a below-Admin grant is refused here
//! with core never invoked and nothing written (plan §9 row 4 done-when).
//!
//! Skeleton only (plan §9 row 2). The two rules are NAMED as types and
//! functions; nothing calls them yet. Run 37 (identity ceremony) is the first
//! caller of the delegation floor; Run 38 (groups behind the membership
//! counter) wires the grant bar so that a below-Admin grant attempt is
//! refused by this policy, not by core.
//!
//! Sources: spec v0.1.4 §5.2 (admin-key floor, two admin delegations, safe
//! under Edit-rooting only) and L-12 (floor withdrawn under Admin-rooting
//! unless the recovery delegation is a FROST 2-of-3 share; ruled after
//! Keyline merges); memo v0.1.2 §6 (rooting level named, not ruled);
//! plan v0.1.1 §4 H2/H5. The FROST-share replacement is a CONDITION named by
//! L-12, not a Phase 1 evaluation — it is not modelled here.

use crate::RootingLevel;

/// Rule 1 — the admin-key floor (spec §5.2): the `identity` document and
/// every document the participant owns are created with at least this many
/// admin delegations (the primary cold admin key and the recovery key, itself
/// an admin delegation). Enrollment is refused below the floor.
pub const DELEGATION_FLOOR: usize = 2;

/// Capability level vocabulary for the grant bar, in the app's own terms.
/// Order mirrors `keyhive_core::access::Access` at the H6 pin (`90fe4a51`,
/// source read in Run 36: `Relay < Read < Edit < Admin`, later levels imply
/// earlier ones). Mirrored, NOT imported: the policy is stated without a
/// dependency on core's type so a core-side rename or bar move is absorbed
/// by this file alone. The mapping from a live Keyhive capability to a
/// `GrantLevel` is Run 38's work (the first run that holds Keyhive groups).
/// Run 38: the mapping is 1:1 with `Access` at `90fe4a51` (Relay/Read/Edit/Admin)
/// and lives in the hive-holding module, not here (H2). `GrantLevel` crosses FFI
/// from Run 38 as a `uniffi::Enum` (D-38-2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, uniffi::Enum)]
pub enum GrantLevel {
    Relay,
    Read,
    Edit,
    Admin,
}

/// Rule 2 — "no grants from below Admin" (plan §4 H2). The minimum level a
/// granter must hold for this app to accept its grant as valid consumer-side.
/// Frontier (step 6): `Edit`, and never more than the granter's own level
/// ([`check_grant_bar`]). A phone acts through the identity it belongs to, which
/// it holds at `Edit`; only the backup keys are Admins. `main` keeps `Admin`.
pub const GRANT_BAR: GrantLevel = GrantLevel::Edit;

/// Run 39 — Rule 2b, the REVOKE bar (plan §4 H2 wording lands in the v0.1.2
/// touch): the minimum level a revoker must hold for this app to issue a
/// revocation. Named separately from [`GRANT_BAR`] (ruled Run 39): the two
/// bars are equal today and are distinct rules, so one may move without the
/// other. Consumer policy — at `90fe4a51` core's own revocation refusal is
/// PROVENANCE-based, not level-based (`principal/group.rs` L629: the issuer
/// of a delegation may revoke it at any level; `NoProof` only when neither
/// issuance, lineage, nor transitive access authorises the revoker), so a
/// below-Admin revoker that issued the grant would be ACCEPTED by core; the
/// bar is what refuses it, and it runs before any `revoke_member` call.
/// Frontier (step 6): this is the bar for removing ANYONE. Below it, at
/// [`GRANT_BAR`] or above, a member may still remove those it added itself
/// ([`check_revoke_bar`]), which is also where Keyhive draws the line.
pub const REVOKE_BAR: GrantLevel = GrantLevel::Admin;

/// A consumer-policy refusal. Not an FFI type. Run 37 ruled the mapping for
/// the floor: the ceremony maps a refusal onto `CoreError::Policy(String)`
/// carrying this type's `Display` text (additive variant). The grant-bar
/// mapping is Run 38's.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PolicyViolation {
    #[error("delegation floor: {have} admin delegation(s) present, floor is {floor}")]
    BelowDelegationFloor { have: usize, floor: usize },
    #[error("grant bar: granter holds {have:?}, bar is {bar:?}")]
    GranterBelowBar { have: GrantLevel, bar: GrantLevel },
    /// Frontier (step 6): a grant above the granter's own level.
    #[error("grant bar: granter holds {have:?} and can't give {asked:?}")]
    GrantAboveOwnLevel { have: GrantLevel, asked: GrantLevel },
    /// Run 39 — a revoker below [`REVOKE_BAR`].
    #[error("revoke bar: revoker holds {have:?}, bar is {bar:?}")]
    RevokerBelowBar { have: GrantLevel, bar: GrantLevel },
}

/// Rule 1 as a function. `admin_delegations` is the count the caller has
/// established for the document being created (Run 37 supplies it from the
/// ceremony's own delegation list — this module does not read Keyhive state).
pub fn check_delegation_floor(admin_delegations: usize) -> Result<(), PolicyViolation> {
    if admin_delegations >= DELEGATION_FLOOR {
        Ok(())
    } else {
        Err(PolicyViolation::BelowDelegationFloor {
            have: admin_delegations,
            floor: DELEGATION_FLOOR,
        })
    }
}

/// Rule 2 as a function. Refuses a grant whose granter holds less than
/// [`GRANT_BAR`], or gives more than it holds. Consumer-side: nothing here asks
/// core whether the grant is otherwise valid; that composition is Run 38's.
pub fn check_grant_bar(granter: GrantLevel, asked: GrantLevel) -> Result<(), PolicyViolation> {
    if granter < GRANT_BAR {
        Err(PolicyViolation::GranterBelowBar { have: granter, bar: GRANT_BAR })
    } else if asked > granter {
        Err(PolicyViolation::GrantAboveOwnLevel { have: granter, asked })
    } else {
        Ok(())
    }
}

/// Run 39 — Rule 2b as a function. Refuses a revocation whose revoker holds
/// less than [`REVOKE_BAR`], unless it holds [`GRANT_BAR`] and added the member
/// itself (`added_them`). Consumer-side; the `groups` module
/// composes it BEFORE `revoke_member` (first caller, Run 39).
pub fn check_revoke_bar(revoker: GrantLevel, added_them: bool) -> Result<(), PolicyViolation> {
    if revoker >= REVOKE_BAR || (added_them && revoker >= GRANT_BAR) {
        Ok(())
    } else {
        Err(PolicyViolation::RevokerBelowBar {
            have: revoker,
            bar: REVOKE_BAR,
        })
    }
}

/// Whether the delegation floor (Rule 1) is a SAFE guarantee under the
/// configured rooting level — spec L-12, stated as a status, not enforced.
/// Run 37: crosses FFI (`uniffi::Enum`) as a field of the ceremony record —
/// the shell receives the L-12 citation with the configured level.
/// `GrantLevel` does NOT cross FFI (Run 38 rules that with the bar).
/// Run 38 ruled it (D-38-2): `GrantLevel` DOES cross FFI from Run 38 — the
/// line above is discharged, kept verbatim (Run 35 rule: append, never edit).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FloorStatus {
    /// Edit-rooting: a compromised recovery key is evicted by the retained
    /// subject key (rotation, no identity change) — the floor holds.
    Safe,
    /// Admin-rooting: the recovery key is an ever-apex admin of equal
    /// standing that no rotation can remove; the floor is WITHDRAWN pending
    /// L-12's ruling unless the recovery delegation is a FROST 2-of-3 share
    /// (not modelled in Phase 1). The ceremony run records this status
    /// alongside the configured level and cites L-12 (plan §4 H5).
    WithdrawnPendingL12,
}

/// Spec L-12 / §5.2 floor-withdrawal caveat as a lookup. No rooting level is
/// chosen here (memo §6: unruled; validation event = PR #230 merge); the
/// level arrives from configuration (`crate::IdentityConfig`).
pub fn delegation_floor_status(level: RootingLevel) -> FloorStatus {
    match level {
        RootingLevel::Edit => FloorStatus::Safe,
        RootingLevel::Admin => FloorStatus::WithdrawnPendingL12,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delegation_floor_is_two_and_refuses_below() {
        assert_eq!(DELEGATION_FLOOR, 2);
        assert!(check_delegation_floor(2).is_ok());
        assert!(check_delegation_floor(3).is_ok());
        assert_eq!(
            check_delegation_floor(1),
            Err(PolicyViolation::BelowDelegationFloor { have: 1, floor: 2 })
        );
        assert!(check_delegation_floor(0).is_err());
    }

    #[test]
    fn grant_bar_is_edit_up_to_the_granters_own_level() {
        use GrantLevel::*;
        assert_eq!(GRANT_BAR, Edit);
        for below in [Relay, Read] {
            assert_eq!(check_grant_bar(below, Relay), Err(PolicyViolation::GranterBelowBar { have: below, bar: Edit }));
        }
        for asked in [Relay, Read, Edit] {
            assert!(check_grant_bar(Edit, asked).is_ok());
        }
        assert_eq!(check_grant_bar(Edit, Admin), Err(PolicyViolation::GrantAboveOwnLevel { have: Edit, asked: Admin }));
        assert!(check_grant_bar(Admin, Admin).is_ok());
    }

    #[test]
    fn revoke_bar_is_admin_or_having_added_them() {
        use GrantLevel::*;
        assert_eq!(REVOKE_BAR, Admin);
        assert!(check_revoke_bar(Admin, false).is_ok());
        assert!(check_revoke_bar(Edit, true).is_ok());
        assert_eq!(check_revoke_bar(Edit, false).unwrap_err().to_string(), "revoke bar: revoker holds Edit, bar is Admin");
        assert!(check_revoke_bar(Read, true).is_err(), "having added them doesn't help below the grant bar");
    }

    #[test]
    fn grant_levels_are_ordered_like_the_pinned_access_enum() {
        // Relay < Read < Edit < Admin (keyhive_core::access::Access at 90fe4a51).
        assert!(GrantLevel::Relay < GrantLevel::Read);
        assert!(GrantLevel::Read < GrantLevel::Edit);
        assert!(GrantLevel::Edit < GrantLevel::Admin);
    }

    #[test]
    fn floor_is_safe_under_edit_rooting_only() {
        assert_eq!(delegation_floor_status(RootingLevel::Edit), FloorStatus::Safe);
        assert_eq!(
            delegation_floor_status(RootingLevel::Admin),
            FloorStatus::WithdrawnPendingL12
        );
    }
}
