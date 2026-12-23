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
/// This is an authorization check, not just an address comparison: it calls
/// `admin.require_auth()` **before** comparing `admin` with `stored_admin`, so
/// it only returns `Ok` when the stored admin actually signed the invocation.
/// Callers do not need (and must not rely on) a separate `require_auth` call.
///
/// - If `admin` did not authorize the call, the host traps with an auth error
///   and the invocation is rejected.
/// - If `admin` authorized the call but is not the stored admin, it returns
///   `Err(SharedContractError::UnauthorizedAdmin)` so each contract can convert
///   to its own `ContractError::UnauthorizedAdmin` variant (preserving
///   per-contract error discriminants).
///
/// # Example
/// ```ignore
/// let stored_admin = Self::get_admin(env.clone());
/// if shared::require_admin(&admin, &stored_admin).is_err() {
///     panic_with_error!(&env, ContractError::UnauthorizedAdmin);
/// }
/// ```
pub fn require_admin(
    admin: &Address,
    stored_admin: &Address,
) -> Result<(), error::SharedContractError> {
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
    use soroban_sdk::testutils::{Address as _, MockAuth, MockAuthInvoke};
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

    // --- require_admin -------------------------------------------------------

    #[contract]
    struct AdminGuarded;

    #[soroban_sdk::contractimpl]
    impl AdminGuarded {
        pub fn set_admin(env: Env, admin: Address) {
            env.storage()
                .instance()
                .set(&symbol_short!("admin"), &admin);
        }

        pub fn admin_only(env: Env, admin: Address) -> Result<(), error::SharedContractError> {
            let stored: Address = env
                .storage()
                .instance()
                .get(&symbol_short!("admin"))
                .unwrap();
            require_admin(&admin, &stored)
        }
    }

    fn setup_guarded(env: &Env) -> (AdminGuardedClient<'_>, Address) {
        let contract_id = env.register(AdminGuarded, ());
        let client = AdminGuardedClient::new(env, &contract_id);
        let admin = Address::generate(env);
        client.set_admin(&admin);
        (client, admin)
    }

    #[test]
    fn require_admin_accepts_the_stored_admin_and_records_its_auth() {
        let env = Env::default();
        let (client, admin) = setup_guarded(&env);
        env.mock_all_auths();

        client.admin_only(&admin);

        let auths = env.auths();
        assert_eq!(auths.len(), 1, "exactly one authorization must be required");
        assert_eq!(auths[0].0, admin, "the stored admin must be the signer");
    }

    #[test]
    fn require_admin_rejects_the_stored_admin_when_it_did_not_sign() {
        // No auth is mocked: passing the correct admin address is not enough.
        let env = Env::default();
        let (client, admin) = setup_guarded(&env);

        let result = client.try_admin_only(&admin);
        assert!(
            result.is_err(),
            "an unsigned call with the admin address must be rejected"
        );
    }

    #[test]
    fn require_admin_rejects_an_unauthorized_caller_that_signed() {
        let env = Env::default();
        let (client, _admin) = setup_guarded(&env);
        let attacker = Address::generate(&env);
        env.mock_all_auths();

        let result = client.try_admin_only(&attacker);
        assert_eq!(
            result,
            Err(Ok(error::SharedContractError::UnauthorizedAdmin)),
            "a signed call from a non-admin must return UnauthorizedAdmin"
        );
    }

    #[test]
    fn require_admin_rejects_a_caller_impersonating_the_admin() {
        // The attacker signs for itself but passes the admin's address.
        let env = Env::default();
        let (client, admin) = setup_guarded(&env);
        let attacker = Address::generate(&env);

        let result = client
            .mock_auths(&[MockAuth {
                address: &attacker,
                invoke: &MockAuthInvoke {
                    contract: &client.address,
                    fn_name: "admin_only",
                    args: (admin.clone(),).into_val(&env),
                    sub_invokes: &[],
                },
            }])
            .try_admin_only(&admin);
        assert!(
            result.is_err(),
            "the admin's auth cannot be satisfied by another signer"
        );
    }
}
