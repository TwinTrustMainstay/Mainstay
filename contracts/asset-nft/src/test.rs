#![cfg(test)]

use crate::{AssetNft, AssetNftClient, Trade, TradeKind, DEFAULT_MAX_SYNC_AGE_SECS, MAX_HISTORY, MAX_URI_LEN};
use soroban_sdk::{
    contract, contractimpl, symbol_short,
    testutils::Address as _,
    testutils::Events,
    testutils::Ledger,
    token::{Client as TokenClient, StellarAssetClient},
    Address, Env, IntoVal, String, Symbol, TryFromVal, TryIntoVal,
};

/// Test double for the asset registry lien query. Lien flags are keyed by asset id.
#[contract]
pub struct MockRegistry;

#[contractimpl]
impl MockRegistry {
    pub fn set_locked(env: Env, asset_id: u64, locked: bool) {
        env.storage().persistent().set(&asset_id, &locked);
    }

    pub fn is_asset_locked(env: Env, asset_id: u64) -> bool {
        env.storage().persistent().get(&asset_id).unwrap_or(false)
    }
}

struct Ctx<'a> {
    client: AssetNftClient<'a>,
    payments: TokenClient<'a>,
    payment_minter: StellarAssetClient<'a>,
    registry: MockRegistryClient<'a>,
    admin: Address,
}

fn setup<'a>(env: &'a Env) -> Ctx<'a> {
    env.mock_all_auths();
    let admin = Address::generate(env);
    let token_admin = Address::generate(env);
    let payment_id = env
        .register_stellar_asset_contract_v2(token_admin)
        .address();

    let registry_id = env.register(MockRegistry, ());
    let contract_id = env.register(AssetNft, ());
    let client = AssetNftClient::new(env, &contract_id);
    client.initialize(&admin, &payment_id, &registry_id);

    Ctx {
        client,
        payments: TokenClient::new(env, &payment_id),
        payment_minter: StellarAssetClient::new(env, &payment_id),
        registry: MockRegistryClient::new(env, &registry_id),
        admin,
    }
}

fn uri(env: &Env) -> String {
    String::from_str(env, "ipfs://asset/1")
}

#[test]
fn mint_creates_one_nft_per_asset() {
    let env = Env::default();
    let ctx = setup(&env);
    let owner = Address::generate(&env);

    let token_id = ctx.client.mint(&ctx.admin, &42, &owner, &uri(&env));
    assert_eq!(token_id, 1);
    assert_eq!(ctx.client.get_asset_owner(&42), Some(owner.clone()));
    assert_eq!(ctx.client.get_token_for_asset(&42), Some(1));

    let token = ctx.client.get_token(&token_id);
    assert_eq!(token.asset_id, 42);
    assert_eq!(token.owner, owner);
    assert_eq!(
        ctx.client.get_history(&token_id).get(0).unwrap().kind,
        TradeKind::Mint
    );
}

#[test]
#[should_panic(expected = "Error(Contract, #5)")]
fn asset_cannot_be_tokenized_twice() {
    let env = Env::default();
    let ctx = setup(&env);
    let owner = Address::generate(&env);
    ctx.client.mint(&ctx.admin, &42, &owner, &uri(&env));
    ctx.client.mint(&ctx.admin, &42, &owner, &uri(&env));
}

#[test]
#[should_panic(expected = "Error(Contract, #3)")]
fn non_admin_cannot_mint() {
    let env = Env::default();
    let ctx = setup(&env);
    let owner = Address::generate(&env);
    let intruder = Address::generate(&env);
    ctx.client.mint(&intruder, &42, &owner, &uri(&env));
}

#[test]
fn transfer_moves_nft_and_asset_ownership() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let bob = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));

    ctx.client.transfer(&alice, &bob, &token_id);

    assert_eq!(ctx.client.get_asset_owner(&7), Some(bob.clone()));
    assert_eq!(ctx.client.get_token(&token_id).owner, bob);
    let history = ctx.client.get_history(&token_id);
    assert_eq!(history.len(), 2);
    assert_eq!(history.get(1).unwrap().kind, TradeKind::Transfer);
}

#[test]
#[should_panic(expected = "Error(Contract, #6)")]
fn transfer_by_non_owner_is_rejected() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let mallory = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));
    ctx.client.transfer(&mallory, &mallory, &token_id);
}

#[test]
#[should_panic(expected = "Error(Contract, #8)")]
fn listed_nft_cannot_be_transferred() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let bob = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));
    ctx.client.list_for_sale(&alice, &token_id, &500);
    ctx.client.transfer(&alice, &bob, &token_id);
}

#[test]
fn metadata_sync_updates_fields() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));

    let new_uri = String::from_str(&env, "ipfs://asset/1/v2");
    ctx.client
        .sync_metadata(&ctx.admin, &token_id, &new_uri, &85, &12);

    let token = ctx.client.get_token(&token_id);
    assert_eq!(token.uri, new_uri);
    assert_eq!(token.collateral_score, 85);
    assert_eq!(token.maintenance_count, 12);
}

#[test]
fn sale_pays_seller_and_transfers_nft() {
    let env = Env::default();
    let ctx = setup(&env);
    let seller = Address::generate(&env);
    let buyer = Address::generate(&env);
    ctx.payment_minter.mint(&buyer, &1_000);
    let token_id = ctx.client.mint(&ctx.admin, &7, &seller, &uri(&env));

    ctx.client.list_for_sale(&seller, &token_id, &600);
    assert!(ctx.client.get_listing(&token_id).is_some());
    ctx.client.buy(&buyer, &token_id);

    assert_eq!(ctx.payments.balance(&buyer), 400);
    assert_eq!(ctx.payments.balance(&seller), 600);
    assert_eq!(ctx.client.get_asset_owner(&7), Some(buyer.clone()));
    assert!(ctx.client.get_listing(&token_id).is_none());

    let history = ctx.client.get_history(&token_id);
    let last = history.get(history.len() - 1).unwrap();
    assert_eq!(last.kind, TradeKind::Sale);
    assert_eq!(last.price, 600);
    assert_eq!(last.from, Some(seller));
    assert_eq!(last.to, buyer);
}

#[test]
fn cancelled_listing_allows_transfer() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let bob = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));

    ctx.client.list_for_sale(&alice, &token_id, &500);
    ctx.client.cancel_listing(&alice, &token_id);
    ctx.client.transfer(&alice, &bob, &token_id);
    assert_eq!(ctx.client.get_asset_owner(&7), Some(bob));
}

#[test]
#[should_panic(expected = "Error(Contract, #10)")]
fn owner_cannot_buy_own_listing() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    ctx.payment_minter.mint(&alice, &1_000);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));
    ctx.client.list_for_sale(&alice, &token_id, &100);
    ctx.client.buy(&alice, &token_id);
}

#[test]
#[should_panic(expected = "Error(Contract, #9)")]
fn buying_unlisted_nft_is_rejected() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let buyer = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));
    ctx.client.buy(&buyer, &token_id);
}

#[test]
#[should_panic(expected = "Error(Contract, #7)")]
fn zero_price_listing_is_rejected() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));
    ctx.client.list_for_sale(&alice, &token_id, &0);
}

#[test]
fn history_truncation_emits_dropped_trade() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let bob = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));

    // The mint plus MAX_HISTORY transfers overflows the history by one entry.
    let (mut from, mut to) = (alice.clone(), bob.clone());
    for _ in 0..MAX_HISTORY {
        ctx.client.transfer(&from, &to, &token_id);
        core::mem::swap(&mut from, &mut to);
    }

    // Read events before any other contract call, which would replace the event list.
    let trunc_topic = soroban_sdk::vec![&env, symbol_short!("nft_trunc").into_val(&env)];
    let events = env.events().all();
    let trunc = events
        .iter()
        .find(|e| e.1 == trunc_topic)
        .expect("truncation event emitted");
    assert_eq!(trunc.0, ctx.client.address);
    let (dropped_id, dropped) = <(u64, Trade)>::try_from_val(&env, &trunc.2).unwrap();
    assert_eq!(dropped_id, token_id);
    assert_eq!(dropped.kind, TradeKind::Mint);
    assert_eq!(dropped.to, alice);

    let history = ctx.client.get_history(&token_id);
    assert_eq!(history.len(), MAX_HISTORY);
    assert_eq!(history.get(0).unwrap().kind, TradeKind::Transfer);
}

#[test]
fn history_below_limit_emits_no_truncation_event() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let bob = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));
    ctx.client.transfer(&alice, &bob, &token_id);

    let trunc_topic = soroban_sdk::vec![&env, symbol_short!("nft_trunc").into_val(&env)];
    let events = env.events().all();
    assert!(!events.iter().any(|e| e.1 == trunc_topic));
}

#[test]
#[should_panic(expected = "Error(Contract, #13)")]
fn pause_blocks_mint() {
    let env = Env::default();
    let ctx = setup(&env);
    let owner = Address::generate(&env);
    ctx.client.pause(&ctx.admin);
    ctx.client.mint(&ctx.admin, &42, &owner, &uri(&env));
}

#[test]
#[should_panic(expected = "Error(Contract, #13)")]
fn pause_blocks_transfer() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let bob = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));
    ctx.client.pause(&ctx.admin);
    ctx.client.transfer(&alice, &bob, &token_id);
}

#[test]
#[should_panic(expected = "Error(Contract, #13)")]
fn pause_blocks_metadata_sync() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));
    ctx.client.pause(&ctx.admin);
    ctx.client
        .sync_metadata(&ctx.admin, &token_id, &uri(&env), &85, &12);
}

#[test]
#[should_panic(expected = "Error(Contract, #13)")]
fn pause_blocks_listing() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));
    ctx.client.pause(&ctx.admin);
    ctx.client.list_for_sale(&alice, &token_id, &500);
}

#[test]
#[should_panic(expected = "Error(Contract, #13)")]
fn pause_blocks_cancelling_listing() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));
    ctx.client.list_for_sale(&alice, &token_id, &500);
    ctx.client.pause(&ctx.admin);
    ctx.client.cancel_listing(&alice, &token_id);
}

#[test]
#[should_panic(expected = "Error(Contract, #13)")]
fn pause_blocks_buy() {
    let env = Env::default();
    let ctx = setup(&env);
    let seller = Address::generate(&env);
    let buyer = Address::generate(&env);
    ctx.payment_minter.mint(&buyer, &1_000);
    let token_id = ctx.client.mint(&ctx.admin, &7, &seller, &uri(&env));
    ctx.client.list_for_sale(&seller, &token_id, &600);
    ctx.client.pause(&ctx.admin);
    ctx.client.buy(&buyer, &token_id);
}

#[test]
fn unpause_restores_state_changing_calls() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let bob = Address::generate(&env);
    assert!(!ctx.client.is_paused());

    ctx.client.pause(&ctx.admin);
    assert!(ctx.client.is_paused());
    ctx.client.unpause(&ctx.admin);
    assert!(!ctx.client.is_paused());

    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));
    ctx.client.transfer(&alice, &bob, &token_id);
    assert_eq!(ctx.client.get_asset_owner(&7), Some(bob));
}

#[test]
#[should_panic(expected = "Error(Contract, #3)")]
fn non_admin_cannot_pause() {
    let env = Env::default();
    let ctx = setup(&env);
    let intruder = Address::generate(&env);
    ctx.client.pause(&intruder);
}

#[test]
#[should_panic(expected = "Error(Contract, #3)")]
fn non_admin_cannot_unpause() {
    let env = Env::default();
    let ctx = setup(&env);
    ctx.client.pause(&ctx.admin);
    let intruder = Address::generate(&env);
    ctx.client.unpause(&intruder);
}

#[test]
#[should_panic(expected = "Error(Contract, #14)")]
fn pledged_asset_cannot_be_listed() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));
    ctx.registry.set_locked(&7, &true);
    ctx.client.list_for_sale(&alice, &token_id, &500);
}

#[test]
#[should_panic(expected = "Error(Contract, #14)")]
fn pledged_asset_cannot_be_transferred() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let bob = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));
    ctx.registry.set_locked(&7, &true);
    ctx.client.transfer(&alice, &bob, &token_id);
}

#[test]
#[should_panic(expected = "Error(Contract, #14)")]
fn pledged_asset_cannot_be_sold() {
    let env = Env::default();
    let ctx = setup(&env);
    let seller = Address::generate(&env);
    let buyer = Address::generate(&env);
    ctx.payment_minter.mint(&buyer, &1_000);
    let token_id = ctx.client.mint(&ctx.admin, &7, &seller, &uri(&env));
    ctx.client.list_for_sale(&seller, &token_id, &600);

    // Lien placed after listing: the sale must still be refused at buy time.
    ctx.registry.set_locked(&7, &true);
    ctx.client.buy(&buyer, &token_id);
}

#[test]
fn released_lien_allows_transfer() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let bob = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));

    ctx.registry.set_locked(&7, &true);
    ctx.registry.set_locked(&7, &false);
    ctx.client.transfer(&alice, &bob, &token_id);
    assert_eq!(ctx.client.get_asset_owner(&7), Some(bob));
}

#[test]
#[should_panic(expected = "Error(Contract, #11)")]
fn transfer_to_current_owner_is_rejected() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));
    ctx.client.transfer(&alice, &alice, &token_id);
}

/// Returns the topic symbol of the most recently emitted event.
fn last_event_topic(env: &Env) -> Symbol {
    let events = env.events().all();
    let (_, topics, _) = events.last().unwrap();
    topics.get_unchecked(0).try_into_val(env).unwrap()
}

#[test]
fn listing_emits_event() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));

    ctx.client.list_for_sale(&alice, &token_id, &500);
    assert_eq!(last_event_topic(&env), symbol_short!("nft_list"));
}

#[test]
fn cancelling_listing_emits_event() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));

    ctx.client.list_for_sale(&alice, &token_id, &500);
    ctx.client.cancel_listing(&alice, &token_id);
    assert_eq!(last_event_topic(&env), symbol_short!("nft_unlst"));
}

#[test]
fn resale_pays_creator_royalty() {
    let env = Env::default();
    let ctx = setup(&env);
    let creator = Address::generate(&env);
    let reseller = Address::generate(&env);
    let buyer = Address::generate(&env);
    ctx.payment_minter.mint(&buyer, &1_000);
    ctx.client.set_royalty_bps(&ctx.admin, &1_000);
    let token_id = ctx.client.mint(&ctx.admin, &7, &creator, &uri(&env));
    ctx.client.transfer(&creator, &reseller, &token_id);

    ctx.client.list_for_sale(&reseller, &token_id, &500);
    ctx.client.buy(&buyer, &token_id);

    // 10% of 500 goes to the creator; the reseller receives the rest.
    assert_eq!(ctx.payments.balance(&creator), 50);
    assert_eq!(ctx.payments.balance(&reseller), 450);
    assert_eq!(ctx.payments.balance(&buyer), 500);
    assert_eq!(ctx.client.get_asset_owner(&7), Some(buyer));
}

#[test]
fn creator_selling_own_nft_receives_full_price() {
    let env = Env::default();
    let ctx = setup(&env);
    let creator = Address::generate(&env);
    let buyer = Address::generate(&env);
    ctx.payment_minter.mint(&buyer, &1_000);
    ctx.client.set_royalty_bps(&ctx.admin, &1_000);
    let token_id = ctx.client.mint(&ctx.admin, &7, &creator, &uri(&env));

    ctx.client.list_for_sale(&creator, &token_id, &500);
    ctx.client.buy(&buyer, &token_id);

    assert_eq!(ctx.payments.balance(&creator), 500);
}

#[test]
fn set_royalty_emits_old_and_new_rate() {
    let env = Env::default();
    let ctx = setup(&env);

    // First setting: the previous rate is the default of 0.
    ctx.client.set_royalty_bps(&ctx.admin, &1_000);
    assert_eq!(last_event_topic(&env), symbol_short!("nft_royl"));
    let (_, _, data) = env.events().all().last().unwrap();
    let (old, new): (u32, u32) = TryFromVal::try_from_val(&env, &data).unwrap();
    assert_eq!((old, new), (0, 1_000));

    // A later change reports the rate it replaced.
    ctx.client.set_royalty_bps(&ctx.admin, &250);
    let (_, _, data) = env.events().all().last().unwrap();
    let (old, new): (u32, u32) = TryFromVal::try_from_val(&env, &data).unwrap();
    assert_eq!((old, new), (1_000, 250));
}

#[test]
fn fresh_metadata_is_not_stale() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));

    assert!(!ctx.client.get_token(&token_id).stale);
    assert_eq!(ctx.client.get_max_sync_age(), DEFAULT_MAX_SYNC_AGE_SECS);
}

#[test]
fn old_metadata_is_flagged_stale() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));

    env.ledger()
        .with_mut(|l| l.timestamp += DEFAULT_MAX_SYNC_AGE_SECS);
    assert!(!ctx.client.get_token(&token_id).stale);

    env.ledger().with_mut(|l| l.timestamp += 1);
    assert!(ctx.client.get_token(&token_id).stale);
}

#[test]
#[should_panic(expected = "Error(Contract, #18)")]
fn buy_refuses_stale_metadata() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let buyer = Address::generate(&env);
    ctx.payment_minter.mint(&buyer, &1_000);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));
    ctx.client.list_for_sale(&alice, &token_id, &500);

    env.ledger()
        .with_mut(|l| l.timestamp += DEFAULT_MAX_SYNC_AGE_SECS + 1);
    ctx.client.buy(&buyer, &token_id);
}

#[test]
fn resync_makes_stale_metadata_buyable() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let buyer = Address::generate(&env);
    ctx.payment_minter.mint(&buyer, &1_000);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));
    ctx.client.list_for_sale(&alice, &token_id, &500);

    env.ledger()
        .with_mut(|l| l.timestamp += DEFAULT_MAX_SYNC_AGE_SECS + 1);
    ctx.client
        .sync_metadata(&ctx.admin, &token_id, &uri(&env), &80, &1);
    assert!(!ctx.client.get_token(&token_id).stale);

    ctx.client.buy(&buyer, &token_id);
    assert_eq!(ctx.client.get_asset_owner(&7), Some(buyer));
}

#[test]
fn zero_max_sync_age_disables_staleness() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let buyer = Address::generate(&env);
    ctx.payment_minter.mint(&buyer, &1_000);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));
    ctx.client.list_for_sale(&alice, &token_id, &500);

    ctx.client.set_max_sync_age(&ctx.admin, &0);
    assert_eq!(ctx.client.get_max_sync_age(), 0);
    env.ledger().with_mut(|l| l.timestamp += 10 * DEFAULT_MAX_SYNC_AGE_SECS);
    assert!(!ctx.client.get_token(&token_id).stale);
    ctx.client.buy(&buyer, &token_id);
    assert_eq!(ctx.client.get_asset_owner(&7), Some(buyer));
}

#[test]
fn configured_max_sync_age_is_applied() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));

    ctx.client.set_max_sync_age(&ctx.admin, &100);
    env.ledger().with_mut(|l| l.timestamp += 101);
    assert!(ctx.client.get_token(&token_id).stale);
}

#[test]
#[should_panic(expected = "Error(Contract, #3)")]
fn non_admin_cannot_set_max_sync_age() {
    let env = Env::default();
    let ctx = setup(&env);
    let intruder = Address::generate(&env);
    ctx.client.set_max_sync_age(&intruder, &100);
}

#[test]
#[should_panic(expected = "Error(Contract, #12)")]
fn royalty_above_100_percent_is_rejected() {
    let env = Env::default();
    let ctx = setup(&env);
    ctx.client.set_royalty_bps(&ctx.admin, &10_001);
}

#[test]
#[should_panic(expected = "Error(Contract, #3)")]
fn non_admin_cannot_set_royalty() {
    let env = Env::default();
    let ctx = setup(&env);
    let intruder = Address::generate(&env);
    ctx.client.set_royalty_bps(&intruder, &500);
}

#[test]
fn sync_metadata_accepts_score_at_cap() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));

    ctx.client
        .sync_metadata(&ctx.admin, &token_id, &uri(&env), &100, &0);
    assert_eq!(ctx.client.get_token(&token_id).collateral_score, 100);
}

#[test]
#[should_panic(expected = "Error(Contract, #15)")]
fn sync_metadata_rejects_score_above_cap() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));
    ctx.client
        .sync_metadata(&ctx.admin, &token_id, &uri(&env), &101, &0);
}

#[test]
fn sync_metadata_accepts_uri_at_limit() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));

    let max_uri = String::from_bytes(&env, &[b'a'; MAX_URI_LEN as usize]);
    ctx.client
        .sync_metadata(&ctx.admin, &token_id, &max_uri, &50, &1);
    assert_eq!(ctx.client.get_token(&token_id).uri, max_uri);
}

#[test]
#[should_panic(expected = "Error(Contract, #16)")]
fn sync_metadata_rejects_uri_over_limit() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));

    let long_uri = String::from_bytes(&env, &[b'a'; MAX_URI_LEN as usize + 1]);
    ctx.client
        .sync_metadata(&ctx.admin, &token_id, &long_uri, &50, &1);
}

#[test]
#[should_panic(expected = "Error(Contract, #16)")]
fn mint_rejects_uri_over_limit() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let long_uri = String::from_bytes(&env, &[b'a'; MAX_URI_LEN as usize + 1]);
    ctx.client.mint(&ctx.admin, &7, &alice, &long_uri);
}

#[test]
fn royalty_change_does_not_affect_existing_tokens() {
    let env = Env::default();
    let ctx = setup(&env);
    let creator = Address::generate(&env);
    let reseller = Address::generate(&env);
    let buyer = Address::generate(&env);
    ctx.payment_minter.mint(&buyer, &1_000);

    // Minted at 10%.
    ctx.client.set_royalty_bps(&ctx.admin, &1_000);
    let token_id = ctx.client.mint(&ctx.admin, &7, &creator, &uri(&env));
    ctx.client.transfer(&creator, &reseller, &token_id);

    // Admin raises the global rate to 20% after the token was minted.
    ctx.client.set_royalty_bps(&ctx.admin, &2_000);
    assert_eq!(ctx.client.get_token(&token_id).royalty_bps, 1_000);

    ctx.client.list_for_sale(&reseller, &token_id, &500);
    ctx.client.buy(&buyer, &token_id);

    // The resale still pays the rate the token was minted with: 10% of 500.
    assert_eq!(ctx.payments.balance(&creator), 50);
    assert_eq!(ctx.payments.balance(&reseller), 450);
}

#[test]
fn token_minted_after_rate_change_uses_new_rate() {
    let env = Env::default();
    let ctx = setup(&env);
    let creator = Address::generate(&env);
    let reseller = Address::generate(&env);
    let buyer = Address::generate(&env);
    ctx.payment_minter.mint(&buyer, &1_000);

    ctx.client.set_royalty_bps(&ctx.admin, &1_000);
    ctx.client.set_royalty_bps(&ctx.admin, &2_000);
    let token_id = ctx.client.mint(&ctx.admin, &7, &creator, &uri(&env));
    ctx.client.transfer(&creator, &reseller, &token_id);
    assert_eq!(ctx.client.get_token(&token_id).royalty_bps, 2_000);

    ctx.client.list_for_sale(&reseller, &token_id, &500);
    ctx.client.buy(&buyer, &token_id);

    // 20% of 500.
    assert_eq!(ctx.payments.balance(&creator), 100);
    assert_eq!(ctx.payments.balance(&reseller), 400);
}

#[test]
fn small_resale_royalty_rounds_up_instead_of_truncating_to_zero() {
    let env = Env::default();
    let ctx = setup(&env);
    let creator = Address::generate(&env);
    let reseller = Address::generate(&env);
    let buyer = Address::generate(&env);
    ctx.payment_minter.mint(&buyer, &1_000);
    ctx.client.set_royalty_bps(&ctx.admin, &1_000);
    let token_id = ctx.client.mint(&ctx.admin, &7, &creator, &uri(&env));
    ctx.client.transfer(&creator, &reseller, &token_id);

    // 10% of 5 is 0.5, which rounds up to 1 rather than truncating to 0.
    ctx.client.list_for_sale(&reseller, &token_id, &5);
    ctx.client.buy(&buyer, &token_id);
    assert_eq!(ctx.payments.balance(&creator), 1);
    assert_eq!(ctx.payments.balance(&reseller), 4);
}

#[test]
fn resale_royalty_rounds_up_on_fractional_amounts() {
    let env = Env::default();
    let ctx = setup(&env);
    let creator = Address::generate(&env);
    let reseller = Address::generate(&env);
    let buyer = Address::generate(&env);
    ctx.payment_minter.mint(&buyer, &1_000);
    ctx.client.set_royalty_bps(&ctx.admin, &1_000);
    let token_id = ctx.client.mint(&ctx.admin, &7, &creator, &uri(&env));
    ctx.client.transfer(&creator, &reseller, &token_id);

    // 10% of 15 is 1.5, which rounds up to 2.
    ctx.client.list_for_sale(&reseller, &token_id, &15);
    ctx.client.buy(&buyer, &token_id);
    assert_eq!(ctx.payments.balance(&creator), 2);
    assert_eq!(ctx.payments.balance(&reseller), 13);
}

#[test]
fn exact_royalty_is_not_rounded() {
    let env = Env::default();
    let ctx = setup(&env);
    let creator = Address::generate(&env);
    let reseller = Address::generate(&env);
    let buyer = Address::generate(&env);
    ctx.payment_minter.mint(&buyer, &1_000);
    ctx.client.set_royalty_bps(&ctx.admin, &1_000);
    let token_id = ctx.client.mint(&ctx.admin, &7, &creator, &uri(&env));
    ctx.client.transfer(&creator, &reseller, &token_id);

    // 10% of 200 is exactly 20.
    ctx.client.list_for_sale(&reseller, &token_id, &200);
    ctx.client.buy(&buyer, &token_id);
    assert_eq!(ctx.payments.balance(&creator), 20);
    assert_eq!(ctx.payments.balance(&reseller), 180);
}

#[test]
#[should_panic(expected = "Error(Contract, #17)")]
fn second_listing_is_rejected() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));
    ctx.client.list_for_sale(&alice, &token_id, &500);
    ctx.client.list_for_sale(&alice, &token_id, &900);
}

#[test]
fn second_listing_does_not_change_existing_price() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));
    ctx.client.list_for_sale(&alice, &token_id, &500);

    let _ = ctx.client.try_list_for_sale(&alice, &token_id, &900);
    assert_eq!(ctx.client.get_listing(&token_id).unwrap().price, 500);
}

#[test]
fn relisting_after_cancel_is_allowed() {
    let env = Env::default();
    let ctx = setup(&env);
    let alice = Address::generate(&env);
    let token_id = ctx.client.mint(&ctx.admin, &7, &alice, &uri(&env));
    ctx.client.list_for_sale(&alice, &token_id, &500);
    ctx.client.cancel_listing(&alice, &token_id);
    ctx.client.list_for_sale(&alice, &token_id, &900);
    assert_eq!(ctx.client.get_listing(&token_id).unwrap().price, 900);
}

#[test]
fn cleanup_emits_event_per_removed_listing() {
    let env = Env::default();
    let ctx = setup(&env);
    let seller = Address::generate(&env);
    env.ledger().set_timestamp(100);
    let token_id = ctx.client.mint(&ctx.admin, &8, &seller, &uri(&env));
    ctx.client
        .list_for_sale_with_expiry(&seller, &token_id, &500, &200);

    env.ledger().set_timestamp(300);
    ctx.client
        .cleanup_expired_listings(&soroban_sdk::vec![&env, token_id]);

    assert_eq!(last_event_topic(&env), symbol_short!("nft_expd"));
}

#[test]
fn cleanup_removes_only_expired_listings() {
    let env = Env::default();
    let ctx = setup(&env);
    let seller = Address::generate(&env);
    env.ledger().set_timestamp(100);
    let expired = ctx.client.mint(&ctx.admin, &8, &seller, &uri(&env));
    let active = ctx.client.mint(&ctx.admin, &9, &seller, &uri(&env));
    let forever = ctx.client.mint(&ctx.admin, &10, &seller, &uri(&env));
    ctx.client
        .list_for_sale_with_expiry(&seller, &expired, &500, &200);
    ctx.client
        .list_for_sale_with_expiry(&seller, &active, &500, &900);
    ctx.client.list_for_sale(&seller, &forever, &500);

    env.ledger().set_timestamp(300);
    let removed = ctx
        .client
        .cleanup_expired_listings(&soroban_sdk::vec![&env, expired, active, forever]);

    assert_eq!(removed, 1);
    assert_eq!(ctx.client.get_listing(&expired), None);
    assert!(ctx.client.get_listing(&active).is_some());
    assert!(ctx.client.get_listing(&forever).is_some());
}

fn expired_listing_cannot_be_bought() {
    let env = Env::default();
    let ctx = setup(&env);
    let seller = Address::generate(&env);
    let buyer = Address::generate(&env);
    ctx.payment_minter.mint(&buyer, &1_000);
    env.ledger().set_timestamp(100);
    let token_id = ctx.client.mint(&ctx.admin, &8, &seller, &uri(&env));

    ctx.client
        .list_for_sale_with_expiry(&seller, &token_id, &500, &200);
    // Expiry is inclusive: at `expires_at` the listing is already closed.
    env.ledger().set_timestamp(200);
    ctx.client.buy(&buyer, &token_id);
}

#[test]
fn expired_listing_does_not_block_transfer() {
    let env = Env::default();
    let ctx = setup(&env);
    let seller = Address::generate(&env);
    let new_owner = Address::generate(&env);
    env.ledger().set_timestamp(100);
    let token_id = ctx.client.mint(&ctx.admin, &8, &seller, &uri(&env));
    ctx.client
        .list_for_sale_with_expiry(&seller, &token_id, &500, &200);

    env.ledger().set_timestamp(300);
    ctx.client.transfer(&seller, &new_owner, &token_id);

    assert_eq!(ctx.client.get_listing(&token_id), None);
    assert_eq!(ctx.client.get_asset_owner(&8), Some(new_owner));
}

fn expiry_not_in_the_future_is_rejected() {
    let env = Env::default();
    let ctx = setup(&env);
    let seller = Address::generate(&env);
    env.ledger().set_timestamp(100);
    let token_id = ctx.client.mint(&ctx.admin, &8, &seller, &uri(&env));

    ctx.client
        .list_for_sale_with_expiry(&seller, &token_id, &500, &100);
}

#[test]
fn listing_can_be_bought_before_expiry() {
    let env = Env::default();
    let ctx = setup(&env);
    let seller = Address::generate(&env);
    let buyer = Address::generate(&env);
    ctx.payment_minter.mint(&buyer, &1_000);
    env.ledger().set_timestamp(100);
    let token_id = ctx.client.mint(&ctx.admin, &8, &seller, &uri(&env));

    ctx.client
        .list_for_sale_with_expiry(&seller, &token_id, &500, &200);
    env.ledger().set_timestamp(199);
    ctx.client.buy(&buyer, &token_id);

    assert_eq!(ctx.client.get_asset_owner(&8), Some(buyer));
}

#[test]
fn unexpiring_listing_still_blocks_transfer_after_expiry_time() {
    let env = Env::default();
    let ctx = setup(&env);
    let seller = Address::generate(&env);
    let new_owner = Address::generate(&env);
    env.ledger().set_timestamp(100);
    let token_id = ctx.client.mint(&ctx.admin, &8, &seller, &uri(&env));
    ctx.client.list_for_sale(&seller, &token_id, &500);

    env.ledger().set_timestamp(10_000);
    assert!(ctx.client.get_listing(&token_id).is_some());
    assert!(ctx
        .client
        .try_transfer(&seller, &new_owner, &token_id)
        .is_err());
}
