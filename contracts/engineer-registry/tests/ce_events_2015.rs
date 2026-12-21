//! Tests for #2015: continuing-education completions and requirement changes
//! must publish events so off-chain compliance tracking can observe them.

use engineer_registry::{ContinuingEducation, EngineerRegistry, EngineerRegistryClient};
use soroban_sdk::{
    symbol_short,
    testutils::{Address as _, Events, Ledger},
    Address, BytesN, Env, Symbol, TryIntoVal,
};

struct Ctx<'a> {
    env: Env,
    client: EngineerRegistryClient<'a>,
    admin: Address,
    engineer: Address,
}

fn setup<'a>() -> Ctx<'a> {
    let env = Env::default();
    env.mock_all_auths();

    let deployer = Address::generate(&env);
    let contract_id = env.register(EngineerRegistry, (&deployer,));
    let client = EngineerRegistryClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    client.initialize_admin(&deployer, &admin);

    let issuer = Address::generate(&env);
    client.add_trusted_issuer(&admin, &issuer);

    let engineer = Address::generate(&env);
    client.register_engineer(
        &engineer,
        &BytesN::from_array(&env, &[9u8; 32]),
        &issuer,
        &31_536_000,
        &None,
    );

    Ctx {
        env,
        client,
        admin,
        engineer,
    }
}

#[test]
fn register_ce_completion_emits_completion_event() {
    let c = setup();
    let topic = symbol_short!("solar_pnl");
    c.env.ledger().with_mut(|l| l.timestamp = 1_000);

    c.client.register_ce_completion(
        &c.admin,
        &c.engineer,
        &ContinuingEducation {
            hours: 5,
            completed_at: 900,
            topic: topic.clone(),
        },
    );

    let events = c.env.events().all();
    let (_, topics, data) = events.last().unwrap();
    let t0: Symbol = topics.get(0).unwrap().try_into_val(&c.env).unwrap();
    let t1: Address = topics.get(1).unwrap().try_into_val(&c.env).unwrap();
    assert_eq!(t0, symbol_short!("CE_REG"));
    assert_eq!(t1, c.engineer);
    let (hours, completed_at, emitted_topic): (u32, u64, Symbol) =
        data.try_into_val(&c.env).unwrap();
    assert_eq!((hours, completed_at, emitted_topic), (5, 900, topic));
}

#[test]
fn set_ce_requirement_emits_requirement_event() {
    let c = setup();
    let specialization = symbol_short!("solar_pnl");

    c.client
        .set_ce_requirement(&c.admin, &specialization, &12, &500);

    let events = c.env.events().all();
    let (_, topics, data) = events.last().unwrap();
    let t0: Symbol = topics.get(0).unwrap().try_into_val(&c.env).unwrap();
    let t1: Symbol = topics.get(1).unwrap().try_into_val(&c.env).unwrap();
    assert_eq!(t0, symbol_short!("CE_RQSET"));
    assert_eq!(t1, specialization);
    let (hours, frequency_secs): (u32, u64) = data.try_into_val(&c.env).unwrap();
    assert_eq!((hours, frequency_secs), (12, 500));
}

#[test]
fn requirement_update_emits_a_new_event_each_time() {
    let c = setup();
    let specialization = symbol_short!("solar_pnl");

    c.client
        .set_ce_requirement(&c.admin, &specialization, &12, &500);
    c.client
        .set_ce_requirement(&c.admin, &specialization, &20, &900);

    let events = c.env.events().all();
    let (_, _, data) = events.last().unwrap();
    let (hours, frequency_secs): (u32, u64) = data.try_into_val(&c.env).unwrap();
    assert_eq!((hours, frequency_secs), (20, 900));
}
