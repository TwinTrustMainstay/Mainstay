#![no_std]

pub mod error;
pub mod validation;

use soroban_sdk::{Address, Env, IntoVal, Val};

/// Ledger TTL threshold and target for storage entries.
///
/// The Soroban TTL extension model uses threshold as the minimum remaining ledgers
/// before extension triggers, and target as the desired TTL after extension.
/// When remaining ledgers drops below the threshold, the entry is extended to the target value.
///
/// 1 ledger ≈ 5 seconds:
/// - TTL_THRESHOLD = 259,200 ≈ 15 days (minimum before extension is triggered)
/// - TTL_TARGET = 518,400 ≈ 30 days (desired TTL after extension)
pub const TTL_THRESHOLD: u32 = 259_200;
pub const TTL_TARGET: u32 = 518_400;

/// Default ledger TTL for instance storage (≈ 30 days at 5 s/ledger).
///
/// Kept for contracts that configured their instance TTL explicitly. New code
/// should use [`extend_instance_ttl`].
pub const DEFAULT_TTL_LEDGERS: u32 = 518_400;

/// Timelock delay in seconds used for admin operations (48 hours).
pub const TIMELOCK_DELAY_SECS: u64 = 48 * 60 * 60;

/// Default decay interval in seconds (≈ 30 days).
pub const DEFAULT_DECAY_INTERVAL_SECS: u64 = 30 * 24 * 60 * 60;

/// Extend the TTL of the contract's instance storage using the shared threshold/target constants.
///
/// # Instance vs. persistent storage
///
/// - **Instance storage** holds a small, fixed set of contract-wide configuration
///   that almost every invocation needs: admin address, pause flag, registry
///   bindings, and global config. All instance keys share one TTL, so this helper
///   takes no key. Call it after every write to instance storage (especially
///   admin-mutating functions); otherwise the configuration can expire silently.
/// - **Persistent storage** holds per-entry data that can grow without bound:
///   asset records, maintenance history, per-address mappings, auctions, and
///   similar records. Each key has an independent TTL. Use
///   [`extend_persistent_ttl`] after every write to a persistent key.
///
/// Use instance storage only for small contract-wide state read on most calls.
/// If data is keyed by an id or address, or the set of keys grows over time,
/// store it in persistent storage instead.
pub fn extend_instance_ttl(env: &Env) {
    env.storage()
        .instance()
        .extend_ttl(TTL_THRESHOLD, TTL_TARGET);
}

/// Extend the TTL of a persistent storage entry using the shared threshold/target constants.
///
/// Use this after every `persistent().set(key, ...)` (and after removals if the
/// surrounding state must survive) for keys stored in persistent storage. For
/// contract-wide configuration in instance storage, use [`extend_instance_ttl`].
pub fn extend_persistent_ttl<K: IntoVal<Env, Val>>(env: &Env, key: K) {
    env.storage()
        .persistent()
        .extend_ttl(&key, TTL_THRESHOLD, TTL_TARGET);
}

/// Shared admin authorization helper.
///
/// Calls `admin.require_auth()` and checks that `admin` matches `stored_admin`.
/// Returns `Err(SharedContractError::UnauthorizedAdmin)` on mismatch so each
/// contract can convert to its own `ContractError::UnauthorizedAdmin` variant
/// (preserving per-contract error discriminants).
///
/// # Example
/// ```ignore
/// let stored_admin = Self::get_admin(env.clone());
/// if shared::require_admin(&admin, &stored_admin).is_err() {
///     panic_with_error!(&env, ContractError::UnauthorizedAdmin);
/// }
/// ```
pub fn require_admin(admin: &Address, stored_admin: &Address) -> Result<(), error::SharedContractError> {
    admin.require_auth();
    if *admin != *stored_admin {
        return Err(error::SharedContractError::UnauthorizedAdmin);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::storage::{Instance, Persistent};
    use soroban_sdk::{contract, symbol_short};

    #[contract]
    struct TestContract;

    #[test]
    fn extend_instance_ttl_refreshes_instance_ttl() {
        let env = Env::default();
        let contract_id = env.register(TestContract, ());
        env.as_contract(&contract_id, || {
            env.storage().instance().set(&symbol_short!("cfg"), &1u32);
            extend_instance_ttl(&env);
            let ttl = env.storage().instance().get_ttl();
            assert!(ttl >= TTL_THRESHOLD, "instance TTL must be extended");
            assert_eq!(ttl, TTL_TARGET);
        });
    }

    #[test]
    fn extend_persistent_ttl_refreshes_persistent_entry_ttl() {
        let env = Env::default();
        let contract_id = env.register(TestContract, ());
        env.as_contract(&contract_id, || {
            let key = symbol_short!("entry");
            env.storage().persistent().set(&key, &1u32);
            extend_persistent_ttl(&env, &key);
            let ttl = env.storage().persistent().get_ttl(&key);
            assert!(ttl >= TTL_THRESHOLD, "persistent TTL must be extended");
            assert_eq!(ttl, TTL_TARGET);
        });
    }
}
