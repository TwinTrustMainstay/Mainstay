//! Criterion benchmark for settling a funded insurance claim.
use criterion::{black_box, criterion_group, criterion_main, BatchSize, Criterion};
use insurance_pool::{InsurancePool, InsurancePoolClient};
use soroban_sdk::{
    testutils::{Address as _, Ledger},
    token::StellarAssetClient,
    Address, Env,
};

const PREMIUM_BPS: u32 = 500;
const POLICY_TERM_SECS: u64 = 3_600;
const MAX_EXPOSURE_BPS: u32 = 100_000;
const CAPITAL: i128 = 1_000_000;
const COVERAGE: i128 = 10_000;
const CLAIM_AMOUNT: i128 = 1_000;

fn setup() -> (Env, Address, Address, u64) {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().with_mut(|ledger| ledger.timestamp = 1_000);

    let admin = Address::generate(&env);
    let token_admin = Address::generate(&env);
    let token_id = env.register_stellar_asset_contract_v2(token_admin).address();
    let contract_id = env.register(InsurancePool, ());
    let client = InsurancePoolClient::new(&env, &contract_id);
    client.initialize(
        &admin,
        &token_id,
        &PREMIUM_BPS,
        &POLICY_TERM_SECS,
        &MAX_EXPOSURE_BPS,
    );

    let minter = StellarAssetClient::new(&env, &token_id);
    let provider = Address::generate(&env);
    minter.mint(&provider, &CAPITAL);
    client.provide_capital(&provider, &CAPITAL);

    let lender = Address::generate(&env);
    minter.mint(&lender, &COVERAGE);
    let policy_id = client.buy_policy(&lender, &7, &COVERAGE);
    let claim_id = client.file_claim(&lender, &policy_id, &CLAIM_AMOUNT);

    (env, contract_id, admin, claim_id)
}

fn bench_settle_claim(c: &mut Criterion) {
    c.bench_function("insurance/settle_claim/full_payout", |b| {
        b.iter_batched(
            setup,
            |(env, contract_id, admin, claim_id)| {
                let client = InsurancePoolClient::new(&env, &contract_id);
                black_box(client.settle_claim(&admin, &claim_id, &true));
            },
            BatchSize::SmallInput,
        );
    });
}

criterion_group!(insurance_benches, bench_settle_claim);
criterion_main!(insurance_benches);
