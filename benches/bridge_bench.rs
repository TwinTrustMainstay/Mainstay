//! Criterion benchmark for completing a two-relayer bridge attestation.
use bridge::{Bridge, BridgeClient, ChainConfig, ReleaseParams};
use criterion::{black_box, criterion_group, criterion_main, BatchSize, Criterion};
use soroban_sdk::{
    testutils::{Address as _, Ledger},
    token::StellarAssetClient,
    vec, Address, Env, Symbol,
};

const SOURCE_CHAIN: u32 = 1;
const RELEASE_AMOUNT: i128 = 100;

fn setup() -> (Env, Address, Address, Address, Address) {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().with_mut(|ledger| ledger.timestamp = 1_000);

    let bridge_id = env.register(Bridge, ());
    let client = BridgeClient::new(&env, &bridge_id);
    let admin = Address::generate(&env);
    client.initialize(&admin);

    let relayer_a = Address::generate(&env);
    let relayer_b = Address::generate(&env);
    client.set_relayers(&admin, &vec![&env, relayer_a.clone(), relayer_b.clone()], &2);

    let token_admin = Address::generate(&env);
    let token_id = env.register_stellar_asset_contract_v2(token_admin).address();
    client.add_chain(
        &admin,
        &SOURCE_CHAIN,
        &ChainConfig {
            name: Symbol::new(&env, "BENCH"),
            enabled: true,
            min_amount: 1,
            max_amount: 1_000,
            required_confirmations: 12,
            window_secs: 3_600,
            window_cap: 1_000_000,
            alert_threshold: 900_000,
            attestation_window_secs: 600,
            address_len: 42,
        },
    );

    StellarAssetClient::new(&env, &token_id).mint(&bridge_id, &RELEASE_AMOUNT);
    let recipient = Address::generate(&env);
    client.attest_release(
        &relayer_a,
        &SOURCE_CHAIN,
        &1,
        &ReleaseParams {
            token: token_id.clone(),
            recipient: recipient.clone(),
            amount: RELEASE_AMOUNT,
            confirmations: 12,
        },
    );

    (env, bridge_id, relayer_b, recipient, token_id)
}

fn bench_attest_release(c: &mut Criterion) {
    c.bench_function("bridge/attest_release_threshold_completion", |b| {
        b.iter_batched(
            setup,
            |(env, bridge_id, relayer, recipient, token_id)| {
                let client = BridgeClient::new(&env, &bridge_id);
                client.attest_release(
                    &relayer,
                    &SOURCE_CHAIN,
                    &1,
                    &ReleaseParams {
                        token: token_id,
                        recipient,
                        amount: RELEASE_AMOUNT,
                        confirmations: 12,
                    },
                );
                black_box(client.get_release(&SOURCE_CHAIN, &1));
            },
            BatchSize::SmallInput,
        );
    });
}

criterion_group!(bridge_benches, bench_attest_release);
criterion_main!(bridge_benches);
