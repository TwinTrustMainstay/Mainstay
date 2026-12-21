//! Fuzz target for asset NFT transfer and sale sequences (issue #2141).
//!
//! Drives arbitrary interleavings of `list_for_sale`, `list_for_sale_with_expiry`,
//! `cancel_listing`, `buy`, `transfer`, `cleanup_expired_listings`, lien changes,
//! pause/unpause and clock advances across several owners and tokens.
//!
//! Every operation is applied through the `try_` client methods and its outcome is compared
//! with a shadow model. After each step the full contract state must match the model, which
//! checks in particular that:
//!
//! - a token is never both listed and transferred: a listed token is still held by its seller;
//! - each token has exactly one owner, and the asset mapping agrees with it;
//! - the payment token balances are conserved and match the model.
//!
//! # Usage
//!
//! ```bash
//! cd fuzz && cargo fuzz run asset_nft_fuzz -- -max_total_time=7200
//! ```

#![no_main]

use arbitrary::{Arbitrary, Unstructured};
use asset_nft::{AssetNft, AssetNftClient};
use libfuzzer_sys::fuzz_target;
use soroban_sdk::{
    contract, contractimpl,
    testutils::{Address as _, Ledger},
    token::{Client as TokenClient, StellarAssetClient},
    Address, Env, String,
};

/// Number of owners that take part in the sequence.
const USERS: usize = 4;
/// Tokens minted during setup. Token ids `1..=TOKENS` exist.
const TOKENS: u64 = 4;
/// Ids are drawn from `1..=TOKENS + 1`, so one id is never minted.
const ID_SPACE: u64 = TOKENS + 1;
/// Upper bound on operations per input, to keep each run short.
const MAX_OPS: usize = 64;
const START_TIME: u64 = 1_000;
/// Starting payment balance per user. Large enough that all buys in one run stay funded.
const FUND: i128 = 1 << 120;

/// Test double for the asset registry lien query, keyed by asset id.
#[contract]
pub struct LienRegistry;

#[contractimpl]
impl LienRegistry {
    pub fn set_locked(env: Env, asset_id: u64, locked: bool) {
        env.storage().persistent().set(&asset_id, &locked);
    }

    pub fn is_asset_locked(env: Env, asset_id: u64) -> bool {
        env.storage().persistent().get(&asset_id).unwrap_or(false)
    }
}

#[derive(Arbitrary, Debug, Clone)]
enum Op {
    List {
        owner: u8,
        token: u8,
        price: i128,
        /// Seconds after the current ledger time at which the listing expires.
        expires_in: Option<u16>,
    },
    Transfer {
        from: u8,
        to: u8,
        token: u8,
    },
    Cancel {
        owner: u8,
        token: u8,
    },
    Buy {
        buyer: u8,
        token: u8,
    },
    Cleanup {
        token: u8,
    },
    SetLocked {
        token: u8,
        locked: bool,
    },
    SetPaused {
        paused: bool,
    },
    AdvanceTime {
        secs: u16,
    },
}

fn token_id(raw: u8) -> u64 {
    u64::from(raw) % ID_SPACE + 1
}

/// The asset id for a token. Every token maps to its own asset.
fn asset_of(token: u64) -> u64 {
    1_000 + token
}

#[derive(Clone)]
struct ModelListing {
    seller: usize,
    price: i128,
    expires_at: Option<u64>,
}

#[derive(Clone)]
struct ModelToken {
    owner: usize,
    locked: bool,
    listing: Option<ModelListing>,
}

struct Model {
    tokens: Vec<ModelToken>,
    balances: Vec<i128>,
    paused: bool,
}

impl Model {
    fn index(id: u64) -> Option<usize> {
        (1..=TOKENS).contains(&id).then(|| (id - 1) as usize)
    }

    fn token(&self, id: u64) -> Option<&ModelToken> {
        Self::index(id).map(|i| &self.tokens[i])
    }

    fn token_mut(&mut self, id: u64) -> Option<&mut ModelToken> {
        Self::index(id).map(|i| &mut self.tokens[i])
    }
}

fn is_expired(listing: &ModelListing, now: u64) -> bool {
    listing.expires_at.is_some_and(|at| now >= at)
}

struct Harness<'a> {
    env: &'a Env,
    admin: Address,
    users: Vec<Address>,
    nft: AssetNftClient<'a>,
    registry: LienRegistryClient<'a>,
    payments: TokenClient<'a>,
    model: Model,
}

impl Harness<'_> {
    fn now(&self) -> u64 {
        self.env.ledger().timestamp()
    }

    fn apply(&mut self, op: &Op) {
        let now = self.now();
        let paused = self.model.paused;
        match *op {
            Op::List {
                owner,
                token,
                price,
                expires_in,
            } => {
                let id = token_id(token);
                let who = owner as usize % USERS;
                let expires_at = expires_in.map(|secs| now + u64::from(secs));
                let expected = self.model.token(id).is_some_and(|t| {
                    !paused
                        && price > 0
                        && t.owner == who
                        && !t.locked
                        && expires_at.map_or(true, |at| at > now)
                });
                let owner_addr = &self.users[who];
                let actual = match expires_at {
                    None => self.nft.try_list_for_sale(owner_addr, &id, &price).is_ok(),
                    Some(at) => self
                        .nft
                        .try_list_for_sale_with_expiry(owner_addr, &id, &price, &at)
                        .is_ok(),
                };
                assert_eq!(actual, expected, "list {op:?}");
                if actual {
                    let t = self.model.token_mut(id).unwrap();
                    t.listing = Some(ModelListing {
                        seller: who,
                        price,
                        expires_at,
                    });
                }
            }
            Op::Transfer { from, to, token } => {
                let id = token_id(token);
                let (from, to) = (from as usize % USERS, to as usize % USERS);
                let expected = self.model.token(id).is_some_and(|t| {
                    !paused
                        && t.owner == from
                        && from != to
                        && !t.locked
                        && t.listing.as_ref().map_or(true, |l| is_expired(l, now))
                });
                let actual = self
                    .nft
                    .try_transfer(&self.users[from], &self.users[to], &id)
                    .is_ok();
                assert_eq!(actual, expected, "transfer {op:?}");
                if actual {
                    let t = self.model.token_mut(id).unwrap();
                    t.owner = to;
                    t.listing = None;
                }
            }
            Op::Cancel { owner, token } => {
                let id = token_id(token);
                let who = owner as usize % USERS;
                let expected = self.model.token(id).is_some_and(|t| {
                    !paused && t.listing.as_ref().is_some_and(|l| l.seller == who)
                });
                let actual = self.nft.try_cancel_listing(&self.users[who], &id).is_ok();
                assert_eq!(actual, expected, "cancel {op:?}");
                if actual {
                    self.model.token_mut(id).unwrap().listing = None;
                }
            }
            Op::Buy { buyer, token } => {
                let id = token_id(token);
                let who = buyer as usize % USERS;
                let expected = self.model.token(id).is_some_and(|t| {
                    !paused
                        && !t.locked
                        && t.listing.as_ref().is_some_and(|l| {
                            !is_expired(l, now)
                                && l.seller != who
                                && self.model.balances[who] >= l.price
                        })
                });
                let actual = self.nft.try_buy(&self.users[who], &id).is_ok();
                assert_eq!(actual, expected, "buy {op:?}");
                if actual {
                    let token = self.model.token_mut(id).unwrap();
                    let listing = token.listing.take().unwrap();
                    token.owner = who;
                    self.model.balances[who] -= listing.price;
                    self.model.balances[listing.seller] += listing.price;
                }
            }
            Op::Cleanup { token } => {
                let id = token_id(token);
                let expired_listing = self
                    .model
                    .token(id)
                    .and_then(|t| t.listing.clone())
                    .filter(|l| is_expired(l, now));
                let expected = if paused {
                    None
                } else {
                    Some(u32::from(expired_listing.is_some()))
                };
                let actual = self
                    .nft
                    .try_cleanup_expired_listings(&soroban_sdk::vec![self.env, id])
                    .ok()
                    .and_then(|r| r.ok());
                assert_eq!(actual, expected, "cleanup {op:?}");
                if actual.is_some() && expired_listing.is_some() {
                    self.model.token_mut(id).unwrap().listing = None;
                }
            }
            Op::SetLocked { token, locked } => {
                let id = token_id(token);
                self.registry.set_locked(&asset_of(id), &locked);
                if let Some(t) = self.model.token_mut(id) {
                    t.locked = locked;
                }
            }
            Op::SetPaused { paused } => {
                if paused {
                    self.nft.pause(&self.admin);
                } else {
                    self.nft.unpause(&self.admin);
                }
                self.model.paused = paused;
            }
            Op::AdvanceTime { secs } => {
                self.env
                    .ledger()
                    .with_mut(|li| li.timestamp += u64::from(secs));
            }
        }
    }

    fn check(&self) {
        for (i, user) in self.users.iter().enumerate() {
            assert_eq!(self.payments.balance(user), self.model.balances[i]);
        }
        for id in 1..=TOKENS {
            let model = self.model.token(id).unwrap();
            let token = self.nft.get_token(&id);
            let owner = &self.users[model.owner];
            assert_eq!(&token.owner, owner, "owner of token {id}");
            assert_eq!(
                self.nft.get_asset_owner(&asset_of(id)),
                Some(owner.clone()),
                "asset owner of token {id}"
            );
            assert_eq!(self.nft.get_token_for_asset(&asset_of(id)), Some(id));

            let listing = self.nft.get_listing(&id);
            match (&model.listing, &listing) {
                (None, None) => {}
                (Some(m), Some(c)) => {
                    assert_eq!(c.seller, self.users[m.seller], "seller of token {id}");
                    assert_eq!(c.price, m.price, "price of token {id}");
                    assert_eq!(c.expires_at, m.expires_at, "expiry of token {id}");
                    // Listed tokens are still held by the seller: never listed and transferred.
                    assert_eq!(c.seller, token.owner, "listed token {id} moved");
                }
                _ => panic!("listing state of token {id} diverged from model"),
            }
        }
        // Ids that were never minted have no token, asset mapping or listing.
        let unminted = TOKENS + 1;
        assert_eq!(self.nft.get_listing(&unminted), None);
        assert_eq!(self.nft.get_token_for_asset(&asset_of(unminted)), None);
    }
}

/// Decodes operations until the input bytes run out or `MAX_OPS` is reached. Decoding the
/// bytes directly yields many operations per input, unlike a derived `Vec<Op>`.
fn decode_ops(data: &[u8]) -> Vec<Op> {
    let mut unstructured = Unstructured::new(data);
    let mut ops = Vec::new();
    while ops.len() < MAX_OPS {
        match Op::arbitrary(&mut unstructured) {
            Ok(op) => ops.push(op),
            Err(_) => break,
        }
    }
    ops
}

fuzz_target!(|data: &[u8]| {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().with_mut(|li| li.timestamp = START_TIME);

    let admin = Address::generate(&env);
    let payment_id = env
        .register_stellar_asset_contract_v2(Address::generate(&env))
        .address();
    let payment_minter = StellarAssetClient::new(&env, &payment_id);
    let registry_id = env.register(LienRegistry, ());
    let nft_id = env.register(AssetNft, ());
    let nft = AssetNftClient::new(&env, &nft_id);
    nft.initialize(&admin, &payment_id, &registry_id);

    let users: Vec<Address> = (0..USERS).map(|_| Address::generate(&env)).collect();
    let mut tokens = Vec::new();
    for (i, user) in users.iter().enumerate().take(TOKENS as usize) {
        payment_minter.mint(user, &FUND);
        let uri = String::from_str(&env, "ipfs://fuzz");
        let id = nft.mint(&admin, &asset_of(i as u64 + 1), user, &uri);
        assert_eq!(id, i as u64 + 1);
        tokens.push(ModelToken {
            owner: i,
            locked: false,
            listing: None,
        });
    }
    for user in users.iter().skip(TOKENS as usize) {
        payment_minter.mint(user, &FUND);
    }

    let mut harness = Harness {
        env: &env,
        admin,
        users,
        nft,
        registry: LienRegistryClient::new(&env, &registry_id),
        payments: TokenClient::new(&env, &payment_id),
        model: Model {
            tokens,
            balances: vec![FUND; USERS],
            paused: false,
        },
    };
    harness.check();

    for op in decode_ops(data) {
        harness.apply(&op);
        harness.check();
    }
});
