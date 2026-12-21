# Mainstay Rust SDK

`mainstay-sdk` provides typed clients for Mainstay's Asset Registry, Engineer
Registry, Lifecycle, and Lending Soroban contracts. Its bindings are generated
from the SDK's contract interface declarations and do not depend on the
contracts' implementation crates.

```rust
use mainstay_sdk::{MainstayClient, SearchFilter};

let client = MainstayClient::new(&env, &asset_registry_id);
let page = client.search_assets(&SearchFilter {
    asset_type: None,
    manufacturer: None,
    min_age_months: None,
    max_age_months: None,
    sort: None,
    lifecycle_contract: None,
});
println!("{} matching assets", page.total);
```

Credentialing, maintenance submission, collateral scoring, and lending use
separate client instances because each contract is deployed at its own address:

```rust
use mainstay_sdk::{EngineerRegistryClient, LendingClient, LifecycleClient};

let engineers = EngineerRegistryClient::new(&env, &engineer_registry_id);
let status = engineers.get_credential_status(&engineer);

let lifecycle = LifecycleClient::new(&env, &lifecycle_id);
let score = lifecycle.get_collateral_score(&asset_id);

let lending = LendingClient::new(&env, &lending_id);
let loan = lending.get_loan(&borrower);
```

The crate is included in the workspace, so it can be tested with
`cargo test -p mainstay-sdk`.

## Resilient Cross-Contract Calls

`mainstay_sdk::resilience` adds client-side service-mesh controls for calls to
Mainstay contracts. Soroban transactions are atomic and a contract cannot retry
its own invocation, so these controls run in the submitting client.

| Control | Type | Behaviour |
|---------|------|-----------|
| Retry with backoff | `RetryPolicy`, `retry`, `Jitter` | Exponential ceiling capped at `max_delay_ms`, with equal jitter (delay in `ceiling/2..=ceiling`) so clients that fail together do not retry together; retries only errors the caller marks retryable |
| Circuit breaker | `CircuitBreaker` | Opens after N consecutive failures, admits one probe after the cooldown; a probe with no result within the cooldown is replaced by a new one |
| Rate limit | `TokenBucket` | Burst up to `capacity`, sustained `refill_per_second` |
| Tracing | `SpanRecord`, `TraceContext` | One span per attempt, nested calls join the caller's trace |

`ServiceMesh` combines these per registered service. Time and sleeping are
injected, so behaviour is deterministic in tests:

```rust
use mainstay_sdk::resilience::{RetryPolicy, ServiceConfig, ServiceMesh, CallError};

let mut mesh = ServiceMesh::new();
mesh.register("lifecycle", ServiceConfig {
    retry: RetryPolicy::new(3, 100, 2_000)?,   // up to 3 attempts, 100ms -> 2s backoff
    failure_threshold: 5,                      // open the circuit after 5 consecutive failures
    cooldown_ms: 30_000,                       // probe again after 30s
    rate_capacity: 20,                         // burst of 20 calls
    rate_per_second: 10,                       // sustained 10 calls/s
    attempt_timeout_ms: Some(5_000),           // an attempt over 5s is TimedOut, not retried
    deadline_ms: Some(20_000),                 // no retry or backoff may cross 20s in total
}, now_ms())?;

let result = mesh.call(
    "lifecycle",
    None,                  // or Some(parent_trace) for a nested call
    &|| now_ms(),
    &mut |ms| std::thread::sleep(std::time::Duration::from_millis(ms)),
    |_attempt| submit_transaction(),          // returns Result<T, E>
    |err| err.is_transient(),                 // which errors to retry
);
match result {
    Err(CallError::CircuitOpen { .. }) => { /* back off, do not submit */ }
    Err(CallError::RateLimited { .. }) => { /* queue or drop */ }
    Err(CallError::TimedOut { .. }) => { /* outcome unknown, reconcile before resubmitting */ }
    Err(CallError::DeadlineExceeded { .. }) => { /* budget spent, give up */ }
    _ => {}
}
let spans = mesh.take_spans();               // export to your tracing backend
```

Do not retry non-idempotent calls on ambiguous failures (for example, a
timeout after a transaction was submitted). Mark only errors you know did not
change state as retryable.

### Async callers

Enable the `async` feature to get `retry_async` and `ServiceMesh::call_async`.
They await each attempt and each backoff, so a runtime thread is not blocked:

```toml
mainstay-sdk = { version = "0.1", features = ["async"] }
```

```rust
let result = mesh.call_async(
    "lifecycle",
    None,
    &|| now_ms(),
    |ms| tokio::time::sleep(std::time::Duration::from_millis(ms)),
    |_attempt| async { submit_transaction().await },   // returns a Future<Output = Result<T, E>>
    |err| err.is_transient(),
).await;
```

`call_async` also cancels an attempt that passes `attempt_timeout_ms` or the
call's `deadline_ms`, so a hung RPC call ends in `TimedOut` or
`DeadlineExceeded`. The blocking `call` cannot interrupt a closure that never
returns. Async code should use the `_async` functions. Timeouts and the
deadline use tokio timers, while spans, the circuit breaker, and the rate
limiter still use the injected clock.

Timeouts bound latency without changing retry rules. `attempt_timeout_ms`
caps a single attempt, and a timed-out attempt is never retried because it may
still have taken effect. `deadline_ms` caps the whole call, including backoff:
the mesh stops with `DeadlineExceeded` rather than start a retry that would
cross the budget.
