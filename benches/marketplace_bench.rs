//! Criterion benchmark for finalizing an open auction at the maximum bid count.
use criterion::{black_box, criterion_group, criterion_main, BatchSize, Criterion};
use marketplace::{
    AuctionParams, CredentialStatus, Marketplace, MarketplaceClient, PricingConfig,
    WinnerCriterion, MAX_BIDS_PER_AUCTION,
};
use soroban_sdk::{
    contract, contractimpl, contracttype,
    testutils::{Address as _, Ledger},
    symbol_short, Address, Env, Option, Symbol,
};

#[contracttype]
#[derive(Clone)]
enum RegistryKey {
    Status(Address),
    Reputation(Address),
}

#[contract]
pub struct BenchmarkRegistry;

#[contractimpl]
impl BenchmarkRegistry {
    pub fn set_engineer(env: Env, engineer: Address, reputation: u32) {
        env.storage().instance().set(&RegistryKey::Status(engineer.clone()), &CredentialStatus::Valid);
        env.storage().instance().set(&RegistryKey::Reputation(engineer), &reputation);
    }

    pub fn verify_engineer(env: Env, engineer: Address, _required: Option<Symbol>) -> CredentialStatus {
        env.storage().instance().get(&RegistryKey::Status(engineer)).unwrap_or(CredentialStatus::NotFound)
    }

    pub fn get_reputation(env: Env, engineer: Address) -> u32 {
        env.storage().instance().get(&RegistryKey::Reputation(engineer)).unwrap_or(0)
    }
}

fn setup() -> (Env, Address, u64) {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().with_mut(|ledger| ledger.timestamp = 1_000);

    let admin = Address::generate(&env);
    let registry_id = env.register(BenchmarkRegistry, ());
    let registry = BenchmarkRegistryClient::new(&env, &registry_id);
    let marketplace_id = env.register(Marketplace, ());
    let client = MarketplaceClient::new(&env, &marketplace_id);
    client.initialize(
        &admin,
        &registry_id,
        &PricingConfig {
            base_price: 1_000,
            min_multiplier_bps: 5_000,
            max_multiplier_bps: 20_000,
            max_step_bps: 1_000,
            sensitivity_bps: 10_000,
            min_update_interval_secs: 60,
        },
    );

    let auction_id = client.create_auction(
        &admin,
        &AuctionParams {
            asset_id: 7,
            task_type: symbol_short!("BENCH"),
            ceiling_price: Some(5_000),
            sealed: false,
            criterion: WinnerCriterion::LowestPrice,
            bid_end: 2_000,
            reveal_end: 0,
        },
    );

    for index in 0..MAX_BIDS_PER_AUCTION {
        let engineer = Address::generate(&env);
        registry.set_engineer(&engineer, &(index + 1));
        client.place_bid(&engineer, &auction_id, &(1_000 + u64::from(index)));
    }
    env.ledger().with_mut(|ledger| ledger.timestamp = 2_001);

    (env, marketplace_id, auction_id)
}

fn bench_finalize_auction(c: &mut Criterion) {
    c.bench_function("marketplace/finalize_auction/100_bids", |b| {
        b.iter_batched(
            setup,
            |(env, marketplace_id, auction_id)| {
                let client = MarketplaceClient::new(&env, &marketplace_id);
                client.finalize_auction(&auction_id);
                black_box(client.get_auction(&auction_id));
            },
            BatchSize::SmallInput,
        );
    });
}

criterion_group!(marketplace_benches, bench_finalize_auction);
criterion_main!(marketplace_benches);
