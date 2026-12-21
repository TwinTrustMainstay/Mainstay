#![no_std]

//! Asset tokenization as NFTs (issue #1736).
//!
//! Each registered asset can be minted as exactly one NFT. The NFT owner is the asset owner,
//! so transferring the NFT transfers the asset. Metadata (URI, collateral score, maintenance
//! count) is kept in sync by the admin. Listed NFTs can be bought for a payment token, and
//! every mint, transfer and sale is recorded in the token's trading history.

#[cfg(test)]
mod test;

use shared::{extend_persistent_ttl, require_admin};
use soroban_sdk::{
    contract, contractclient, contracterror, contractimpl, contracttype, panic_with_error,
    symbol_short, token, Address, Env, String, Vec,
};

/// Maximum trading history entries kept per NFT. Oldest entries are dropped first.
/// Each dropped entry is announced with an `nft_trunc` event carrying `(token_id, trade)`,
/// so provenance beyond this limit is still recoverable from the event log (issue #1971).
pub const MAX_HISTORY: u32 = 100;

/// Highest collateral score an NFT may carry. Matches the lifecycle contract's cap, the source
/// of truth for scores, so the NFT can never show a score the lifecycle cannot produce (#2136).
pub const MAX_COLLATERAL_SCORE: u32 = 100;

/// Longest metadata URI accepted by `mint` and `sync_metadata`, in bytes (#2136).
pub const MAX_URI_LEN: u32 = 256;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum ContractError {
    /// Contract has not been initialized.
    NotInitialized = 1,
    /// Contract has already been initialized.
    AlreadyInitialized = 2,
    /// Caller is not the admin.
    UnauthorizedAdmin = 3,
    /// No NFT exists with the given id.
    TokenNotFound = 4,
    /// The asset already has an NFT.
    AssetAlreadyTokenized = 5,
    /// Caller does not own the NFT.
    NotTokenOwner = 6,
    /// Price must be greater than zero.
    InvalidPrice = 7,
    /// The NFT is listed for sale and must be delisted before transfer.
    TokenListed = 8,
    /// The NFT is not listed for sale.
    NotListed = 9,
    /// The owner cannot buy their own NFT.
    CannotBuyOwnToken = 10,
    /// An NFT cannot be transferred to its current owner.
    SelfTransfer = 11,
    /// Royalty must be between 0 and 10,000 basis points.
    InvalidRoyalty = 12,
    /// The contract is paused; state-changing calls are rejected (issue #1973).
    Paused = 13,
    /// The NFT's asset is pledged as collateral under a lien in the asset registry (issue #1972).
    AssetLocked = 14,
    /// The collateral score is above `MAX_COLLATERAL_SCORE` (issue #2136).
    InvalidScore = 15,
    /// The metadata URI is longer than `MAX_URI_LEN` bytes (issue #2136).
    InvalidUri = 16,
    /// The NFT already has an active listing. Cancel it before listing again (issue #2139).
    AlreadyListed = 17,
    /// The synced metadata is older than the maximum sync age, so the NFT cannot be bought
    /// until the admin re-syncs it (issue #2145).
    StaleMetadata = 18,
    /// The listing's expiry has passed; it can no longer be bought.
    ListingExpired = 19,
    /// An expiry must be set to a ledger time after the current one.
    InvalidExpiry = 20,
}

/// Default maximum age of synced metadata before it is treated as stale: 30 days.
pub const DEFAULT_MAX_SYNC_AGE_SECS: u64 = 30 * 24 * 60 * 60;

/// The slice of the asset registry this contract depends on.
///
/// Each NFT represents exactly one registry asset (`AssetToken::asset_id`), so the lien check
/// queries the registry by that id before the NFT is listed, sold or transferred (issue #1972).
#[contractclient(name = "AssetRegistryClient")]
pub trait AssetRegistryInterface {
    fn is_asset_locked(env: Env, asset_id: u64) -> bool;
}

#[contracttype]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum TradeKind {
    Mint = 0,
    Transfer = 1,
    Sale = 2,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssetToken {
    pub id: u64,
    pub asset_id: u64,
    pub owner: Address,
    pub uri: String,
    pub collateral_score: u32,
    pub maintenance_count: u32,
    /// Ledger timestamp of the last metadata sync.
    pub synced_at: u64,
    /// True when `synced_at` is older than the configured maximum sync age. Computed by
    /// `get_token` at read time; always stored as `false` (issue #2145).
    pub stale: bool,
    /// Resale royalty in basis points, fixed when the NFT is minted. Later changes to the
    /// contract-wide rate do not apply to this token (issue #2137).
    pub royalty_bps: u32,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Listing {
    pub token_id: u64,
    pub seller: Address,
    pub price: i128,
    /// Ledger timestamp at which the listing stops being buyable. `None` never expires.
    pub expires_at: Option<u64>,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Trade {
    pub kind: TradeKind,
    /// `None` for mints.
    pub from: Option<Address>,
    pub to: Address,
    /// Sale price in the payment token; `0` for mints and plain transfers.
    pub price: i128,
    pub timestamp: u64,
}

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    Admin,
    PaymentToken,
    NextId,
    Token(u64),
    TokenByAsset(u64),
    Listing(u64),
    History(u64),
    Paused,
    AssetRegistry,
    /// Original minter of a token, paid royalties on resales.
    Creator(u64),
    /// Royalty applied to NFTs minted from now on, in basis points. Stored in instance storage.
    /// Existing tokens keep the rate they were minted with (issue #2137).
    RoyaltyBps,
    /// Maximum age of synced metadata in seconds; `0` disables the staleness check.
    MaxSyncAge,
}

#[contract]
pub struct AssetNft;

fn stored_admin(env: &Env) -> Address {
    env.storage()
        .instance()
        .get(&DataKey::Admin)
        .unwrap_or_else(|| panic_with_error!(env, ContractError::NotInitialized))
}

fn require_stored_admin(env: &Env, admin: &Address) {
    if require_admin(admin, &stored_admin(env)).is_err() {
        panic_with_error!(env, ContractError::UnauthorizedAdmin);
    }
}

fn ensure_not_paused(env: &Env) {
    let paused: bool = env
        .storage()
        .instance()
        .get(&DataKey::Paused)
        .unwrap_or(false);
    if paused {
        panic_with_error!(env, ContractError::Paused);
    }
}

/// Rejects a sale or transfer when the registry reports a lien on the asset (issue #1972).
fn ensure_asset_unlocked(env: &Env, asset_id: u64) {
    let registry: Address = env
        .storage()
        .instance()
        .get(&DataKey::AssetRegistry)
        .unwrap_or_else(|| panic_with_error!(env, ContractError::NotInitialized));
    if AssetRegistryClient::new(env, &registry).is_asset_locked(&asset_id) {
        panic_with_error!(env, ContractError::AssetLocked);
    }
}

/// A listing is expired once the ledger time reaches its `expires_at`.
fn is_expired(env: &Env, listing: &Listing) -> bool {
    listing
        .expires_at
        .is_some_and(|at| env.ledger().timestamp() >= at)
}

fn create_listing(env: &Env, owner: Address, token_id: u64, price: i128, expires_at: Option<u64>) {
    ensure_not_paused(env);
    owner.require_auth();
    if price <= 0 {
        panic_with_error!(env, ContractError::InvalidPrice);
    }
    let token = load_token(env, token_id);
    if token.owner != owner {
        panic_with_error!(env, ContractError::NotTokenOwner);
    }
    // Replacing a listing would change the price under a buyer who is reading it (#2139).
    let key = DataKey::Listing(token_id);
    if env.storage().persistent().has(&key) {
        panic_with_error!(env, ContractError::AlreadyListed);
    }
    ensure_asset_unlocked(env, token.asset_id);

    env.storage().persistent().set(
        &key,
        &Listing {
            token_id,
            seller: owner.clone(),
            price,
            expires_at,
        },
    );
    extend_persistent_ttl(env, key);
    env.events()
        .publish((symbol_short!("nft_list"),), (token_id, owner, price));
}

fn max_sync_age(env: &Env) -> u64 {
    env.storage()
        .instance()
        .get(&DataKey::MaxSyncAge)
        .unwrap_or(DEFAULT_MAX_SYNC_AGE_SECS)
}

/// Whether metadata synced at `synced_at` is older than the maximum sync age (issue #2145).
fn is_stale(env: &Env, synced_at: u64) -> bool {
    let max_age = max_sync_age(env);
    max_age > 0 && env.ledger().timestamp().saturating_sub(synced_at) > max_age
}

/// Rejects metadata that the source of truth cannot produce: an out-of-range score or an
/// unbounded URI (issue #2136).
fn validate_metadata(env: &Env, uri: &String, collateral_score: u32) {
    if collateral_score > MAX_COLLATERAL_SCORE {
        panic_with_error!(env, ContractError::InvalidScore);
    }
    if uri.len() > MAX_URI_LEN {
        panic_with_error!(env, ContractError::InvalidUri);
    }
}

/// Creator royalty on a sale at `price`, in payment-token units: `price * bps / 10_000`,
/// rounded **up** to the next unit (issue #2138). A royalty-bearing sale therefore never pays
/// the creator zero, and the royalty cannot exceed `price` because `bps <= 10_000`.
fn royalty_for(env: &Env, price: i128, bps: u32) -> i128 {
    let product = price
        .checked_mul(bps as i128)
        .unwrap_or_else(|| panic_with_error!(env, ContractError::InvalidPrice));
    product
        .checked_add(9_999)
        .unwrap_or_else(|| panic_with_error!(env, ContractError::InvalidPrice))
        / 10_000
}

fn load_token(env: &Env, id: u64) -> AssetToken {
    env.storage()
        .persistent()
        .get(&DataKey::Token(id))
        .unwrap_or_else(|| panic_with_error!(env, ContractError::TokenNotFound))
}

fn save_token(env: &Env, token: &AssetToken) {
    let key = DataKey::Token(token.id);
    env.storage().persistent().set(&key, token);
    extend_persistent_ttl(env, key);
}

fn record_trade(env: &Env, token_id: u64, trade: Trade) {
    let key = DataKey::History(token_id);
    let mut history: Vec<Trade> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or_else(|| Vec::new(env));
    if history.len() >= MAX_HISTORY {
        // Emit the dropped entry so off-chain indexers keep full provenance (issue #1971).
        let dropped = history.get(0).unwrap();
        history.remove(0);
        env.events()
            .publish((symbol_short!("nft_trunc"),), (token_id, dropped));
    }
    history.push_back(trade);
    env.storage().persistent().set(&key, &history);
    extend_persistent_ttl(env, key);
}

/// Moves ownership of an NFT, which moves the asset with it. Callers must ensure the
/// NFT is not listed.
fn move_token(env: &Env, token: &mut AssetToken, to: &Address) {
    token.owner = to.clone();
    save_token(env, token);
}

#[contractimpl]
impl AssetNft {
    /// Sets the admin (asset registry bridge), the token used for NFT sales, and the asset
    /// registry whose lien status gates listings, sales and transfers.
    pub fn initialize(env: Env, admin: Address, payment_token: Address, asset_registry: Address) {
        if env.storage().instance().has(&DataKey::Admin) {
            panic_with_error!(&env, ContractError::AlreadyInitialized);
        }
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage()
            .instance()
            .set(&DataKey::PaymentToken, &payment_token);
        env.storage()
            .instance()
            .set(&DataKey::AssetRegistry, &asset_registry);
        env.storage().instance().set(&DataKey::NextId, &1u64);
    }

    /// Pauses all state-changing calls: mint, transfer, metadata sync, listing, cancelling
    /// and buying. Admin only (issue #1973).
    pub fn pause(env: Env, admin: Address) {
        require_stored_admin(&env, &admin);
        env.storage().instance().set(&DataKey::Paused, &true);
        env.events()
            .publish((symbol_short!("nft_pause"),), (admin,));
    }

    /// Lifts a pause set by [`AssetNft::pause`]. Admin only.
    pub fn unpause(env: Env, admin: Address) {
        require_stored_admin(&env, &admin);
        env.storage().instance().set(&DataKey::Paused, &false);
        env.events()
            .publish((symbol_short!("nft_unpse"),), (admin,));
    }

    /// Returns whether state-changing calls are currently blocked.
    pub fn is_paused(env: Env) -> bool {
        env.storage()
            .instance()
            .get(&DataKey::Paused)
            .unwrap_or(false)
    }

    /// Sets the creator royalty charged on resales, in basis points (10,000 = 100%).
    /// Admin only. Zero disables royalties.
    /// Emits `nft_royl` with `(old_bps, new_bps)` so indexers can see when resale economics change.
    pub fn set_royalty_bps(env: Env, admin: Address, bps: u32) {
        require_stored_admin(&env, &admin);
        if bps > 10_000 {
            panic_with_error!(&env, ContractError::InvalidRoyalty);
        }
        let previous: u32 = env
            .storage()
            .instance()
            .get(&DataKey::RoyaltyBps)
            .unwrap_or(0);
        env.storage().instance().set(&DataKey::RoyaltyBps, &bps);
        env.events()
            .publish((symbol_short!("nft_royl"),), (previous, bps));
    }

    /// Sets how old synced metadata may be before `get_token` flags it stale and `buy` refuses
    /// it. `0` disables the check. Admin only (issue #2145).
    pub fn set_max_sync_age(env: Env, admin: Address, secs: u64) {
        require_stored_admin(&env, &admin);
        env.storage().instance().set(&DataKey::MaxSyncAge, &secs);
    }

    /// Returns the maximum sync age in seconds; `0` means the staleness check is disabled.
    pub fn get_max_sync_age(env: Env) -> u64 {
        max_sync_age(&env)
    }

    /// Mints the NFT for an asset to `owner`. Admin only. One NFT per asset. Returns the token id.
    pub fn mint(env: Env, admin: Address, asset_id: u64, owner: Address, uri: String) -> u64 {
        ensure_not_paused(&env);
        require_stored_admin(&env, &admin);
        validate_metadata(&env, &uri, 0);
        if env
            .storage()
            .persistent()
            .has(&DataKey::TokenByAsset(asset_id))
        {
            panic_with_error!(&env, ContractError::AssetAlreadyTokenized);
        }

        let id: u64 = env.storage().instance().get(&DataKey::NextId).unwrap_or(1);
        let now = env.ledger().timestamp();
        let royalty_bps: u32 = env
            .storage()
            .instance()
            .get(&DataKey::RoyaltyBps)
            .unwrap_or(0);
        let token = AssetToken {
            id,
            asset_id,
            owner: owner.clone(),
            uri,
            collateral_score: 0,
            maintenance_count: 0,
            synced_at: now,
            stale: false,
            royalty_bps,
        };
        save_token(&env, &token);

        let creator_key = DataKey::Creator(id);
        env.storage().persistent().set(&creator_key, &owner);
        extend_persistent_ttl(&env, creator_key);

        let asset_key = DataKey::TokenByAsset(asset_id);
        env.storage().persistent().set(&asset_key, &id);
        extend_persistent_ttl(&env, asset_key);
        env.storage().instance().set(&DataKey::NextId, &(id + 1));

        record_trade(
            &env,
            id,
            Trade {
                kind: TradeKind::Mint,
                from: None,
                to: owner.clone(),
                price: 0,
                timestamp: now,
            },
        );
        env.events()
            .publish((symbol_short!("nft_mint"),), (id, asset_id, owner));
        id
    }

    /// Transfers the NFT and the asset it represents. Fails while the NFT is listed.
    /// An expired listing no longer counts as active and is cleared by the transfer.
    pub fn transfer(env: Env, from: Address, to: Address, token_id: u64) {
        ensure_not_paused(&env);
        from.require_auth();
        let mut token = load_token(&env, token_id);
        if token.owner != from {
            panic_with_error!(&env, ContractError::NotTokenOwner);
        }
        if from == to {
            panic_with_error!(&env, ContractError::SelfTransfer);
        }
        if let Some(listing) = Self::get_listing(env.clone(), token_id) {
            if !is_expired(&env, &listing) {
                panic_with_error!(&env, ContractError::TokenListed);
            }
            env.storage()
                .persistent()
                .remove(&DataKey::Listing(token_id));
        }
        ensure_asset_unlocked(&env, token.asset_id);

        move_token(&env, &mut token, &to);
        record_trade(
            &env,
            token_id,
            Trade {
                kind: TradeKind::Transfer,
                from: Some(from.clone()),
                to: to.clone(),
                price: 0,
                timestamp: env.ledger().timestamp(),
            },
        );
        env.events()
            .publish((symbol_short!("nft_xfer"),), (token_id, from, to));
    }

    /// Updates the NFT metadata from the asset registry. Admin only.
    pub fn sync_metadata(
        env: Env,
        admin: Address,
        token_id: u64,
        uri: String,
        collateral_score: u32,
        maintenance_count: u32,
    ) {
        ensure_not_paused(&env);
        require_stored_admin(&env, &admin);
        validate_metadata(&env, &uri, collateral_score);
        let mut token = load_token(&env, token_id);
        token.uri = uri;
        token.collateral_score = collateral_score;
        token.maintenance_count = maintenance_count;
        token.synced_at = env.ledger().timestamp();
        save_token(&env, &token);

        env.events()
            .publish((symbol_short!("nft_sync"),), (token_id, collateral_score));
    }

    /// Lists an NFT for sale at `price` payment-token units. Owner only. The listing never expires.
    pub fn list_for_sale(env: Env, owner: Address, token_id: u64, price: i128) {
        create_listing(&env, owner, token_id, price, None);
    }

    /// Lists an NFT for sale until ledger time `expires_at`, after which `buy` is rejected
    /// with `ListingExpired`. `expires_at` must be later than the current ledger time (issue #2140).
    pub fn list_for_sale_with_expiry(
        env: Env,
        owner: Address,
        token_id: u64,
        price: i128,
        expires_at: u64,
    ) {
        if expires_at <= env.ledger().timestamp() {
            panic_with_error!(&env, ContractError::InvalidExpiry);
        }
        create_listing(&env, owner, token_id, price, Some(expires_at));
    }

    /// Removes the listings for the given tokens whose expiry has passed. Anyone may call it;
    /// active listings are left untouched. Returns the number of listings removed (issue #2140).
    pub fn cleanup_expired_listings(env: Env, token_ids: Vec<u64>) -> u32 {
        ensure_not_paused(&env);
        let mut removed = 0u32;
        for token_id in token_ids.iter() {
            if let Some(listing) = Self::get_listing(env.clone(), token_id) {
                if is_expired(&env, &listing) {
                    env.storage()
                        .persistent()
                        .remove(&DataKey::Listing(token_id));
                    env.events()
                        .publish((symbol_short!("nft_expd"),), (token_id, listing.seller));
                    removed += 1;
                }
            }
        }
        removed
    }

    /// Removes an active listing. Owner only.
    pub fn cancel_listing(env: Env, owner: Address, token_id: u64) {
        ensure_not_paused(&env);
        owner.require_auth();
        let listing = Self::get_listing(env.clone(), token_id)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::NotListed));
        if listing.seller != owner {
            panic_with_error!(&env, ContractError::NotTokenOwner);
        }
        env.storage()
            .persistent()
            .remove(&DataKey::Listing(token_id));
        env.events()
            .publish((symbol_short!("nft_unlst"),), (token_id, owner));
    }

    /// Buys a listed NFT. The seller receives the price less any creator royalty, which goes
    /// to the original minter. The royalty is the token's own rate applied to the price,
    /// rounded up to the next payment-token unit (see `royalty_for`). Ownership transfers to
    /// the buyer.
    pub fn buy(env: Env, buyer: Address, token_id: u64) {
        ensure_not_paused(&env);
        buyer.require_auth();
        let listing = Self::get_listing(env.clone(), token_id)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::NotListed));
        if is_expired(&env, &listing) {
            panic_with_error!(&env, ContractError::ListingExpired);
        }
        if listing.seller == buyer {
            panic_with_error!(&env, ContractError::CannotBuyOwnToken);
        }
        let mut token = load_token(&env, token_id);
        // The sale price is only as good as the synced metadata, so refuse stale values (issue #2145).
        if is_stale(&env, token.synced_at) {
            panic_with_error!(&env, ContractError::StaleMetadata);
        }
        // A lien may be placed after listing, so re-check at sale time.
        ensure_asset_unlocked(&env, token.asset_id);

        let payment: Address = env
            .storage()
            .instance()
            .get(&DataKey::PaymentToken)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::NotInitialized));
        let token_client = token::Client::new(&env, &payment);
        let creator: Address = env
            .storage()
            .persistent()
            .get(&DataKey::Creator(token_id))
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::TokenNotFound));
        // The creator only earns a royalty on resales; a creator selling their own NFT is paid in full.
        let royalty = if creator != listing.seller && token.royalty_bps > 0 {
            royalty_for(&env, listing.price, token.royalty_bps)
        } else {
            0
        };
        if royalty > 0 {
            token_client.transfer(&buyer, &creator, &royalty);
        }
        if listing.price - royalty > 0 {
            token_client.transfer(&buyer, &listing.seller, &(listing.price - royalty));
        }

        env.storage()
            .persistent()
            .remove(&DataKey::Listing(token_id));
        move_token(&env, &mut token, &buyer);

        let now = env.ledger().timestamp();
        record_trade(
            &env,
            token_id,
            Trade {
                kind: TradeKind::Sale,
                from: Some(listing.seller.clone()),
                to: buyer.clone(),
                price: listing.price,
                timestamp: now,
            },
        );
        env.events().publish(
            (symbol_short!("nft_sale"),),
            (token_id, buyer, listing.price),
        );
    }

    /// Returns the NFT, with `stale` set when its synced metadata is older than the maximum age.
    pub fn get_token(env: Env, token_id: u64) -> AssetToken {
        let mut token = load_token(&env, token_id);
        token.stale = is_stale(&env, token.synced_at);
        token
    }

    /// Returns the current owner of the asset represented by `asset_id`, if it is tokenized.
    pub fn get_asset_owner(env: Env, asset_id: u64) -> Option<Address> {
        let token_id: Option<u64> = env
            .storage()
            .persistent()
            .get(&DataKey::TokenByAsset(asset_id));
        token_id.map(|id| load_token(&env, id).owner)
    }

    pub fn get_token_for_asset(env: Env, asset_id: u64) -> Option<u64> {
        env.storage()
            .persistent()
            .get(&DataKey::TokenByAsset(asset_id))
    }

    pub fn get_listing(env: Env, token_id: u64) -> Option<Listing> {
        env.storage().persistent().get(&DataKey::Listing(token_id))
    }

    pub fn get_history(env: Env, token_id: u64) -> Vec<Trade> {
        env.storage()
            .persistent()
            .get(&DataKey::History(token_id))
            .unwrap_or_else(|| Vec::new(&env))
    }
}
