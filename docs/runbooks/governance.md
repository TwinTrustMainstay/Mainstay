# Governance Operator Runbook

Step-by-step operational guide for managing proposals in the on-chain governance contract (`contracts/governance`).

For protocol concepts, quorum/approval math, and storage details, see [docs/governance.md](../governance.md). The source of truth for contract behavior and error codes is `contracts/governance/src/lib.rs`.

## Prerequisites

Set the target network and contract ID before running any commands:

```bash
export STELLAR_NETWORK=testnet
export GOVERNANCE_CONTRACT_ID=<your-governance-contract-id>
export OPERATOR_IDENTITY=<your-stellar-key-name>
```

Check current configuration and treasury balance:

```bash
stellar contract invoke \
  --id "$GOVERNANCE_CONTRACT_ID" \
  --source "$OPERATOR_IDENTITY" \
  --network "$STELLAR_NETWORK" \
  -- get_config

stellar contract invoke \
  --id "$GOVERNANCE_CONTRACT_ID" \
  --source "$OPERATOR_IDENTITY" \
  --network "$STELLAR_NETWORK" \
  -- get_treasury_balance
```

### Roles

| Role | Capabilities |
| --- | --- |
| Admin | `initialize`, `mint_shares` (epoch-capped), `set_token` (only when treasury is empty), `fund_treasury`, `set_guardians` |
| Share holder | `transfer_shares`, `create_proposal` (if `>= min_proposal_shares`), `vote` |
| Anyone | `finalize_proposal` (once voting ends), `execute_proposal` (once passed and delay elapsed) |
| Guardians (M-of-N) | `cancel_proposal` on a `Passed` proposal before execution (requires a reason) |

---

## 1. Creating a Proposal

### Pre-flight checks

1. **Proposer shares**: The proposer must hold at least `min_proposal_shares` (measured at the start of the current ledger, so borrowed-and-returned intra-ledger shares do not count).
2. **Active proposal limit**: Each address may have at most `MAX_ACTIVE_PROPOSALS_PER_ADDRESS` (5) open proposals at once. If a previous proposal's voting period has ended, the proposer's next `create_proposal` frees the slot automatically.
3. **Title**: Non-empty and at most `MAX_TITLE_LEN` (128) bytes.
4. **Proposal kind**:
   - **Parameter**: Name must be in `GOVERNABLE_PARAMS` and value within inclusive bounds:
     - `FEE_BPS`: `0..=1_000`
     - `SLASH_BPS`: `0..=5_000`
     - `HEARTBEAT`: `60..=86_400`
   - **Funding**: `amount` must be `> 0`. Ensure the treasury token is configured (`set_token`) and plan to have sufficient balance before execution.

### Command

```bash
# Parameter proposal example
stellar contract invoke \
  --id "$GOVERNANCE_CONTRACT_ID" \
  --source "$OPERATOR_IDENTITY" \
  --network "$STELLAR_NETWORK" \
  -- create_proposal \
  --proposer "$OPERATOR_IDENTITY" \
  --title "Set FEE_BPS to 250" \
  --kind '{"Parameter":["FEE_BPS",250]}'

# Funding proposal example
stellar contract invoke \
  --id "$GOVERNANCE_CONTRACT_ID" \
  --source "$OPERATOR_IDENTITY" \
  --network "$STELLAR_NETWORK" \
  -- create_proposal \
  --proposer "$OPERATOR_IDENTITY" \
  --title "Fund maintenance grant" \
  --kind '{"Funding":["<RECIPIENT_ADDRESS>",10000]}'
```

Record the returned `proposal_id`. Verify the proposal state:

```bash
stellar contract invoke \
  --id "$GOVERNANCE_CONTRACT_ID" \
  --source "$OPERATOR_IDENTITY" \
  --network "$STELLAR_NETWORK" \
  -- get_proposal \
  --proposal_id <PROPOSAL_ID>
```

---

## 2. The Voting Window

Voting is open while status is `Active` and `now < voting_ends_at` (`created_at + voting_period_secs`).

### Key rules

- **One vote per holder per proposal**.
- **Weight snapshot**: Vote weight equals the voter's balance *at proposal creation*. Shares received after creation carry no weight on that proposal.
- **Share lock**: Voting locks the voter's balance until `voting_ends_at`. Locked shares cannot be transferred until the voting window closes.
- **Dust filter**: A vote must carry at least `MIN_VOTE_WEIGHT_BPS` (1 bps / 0.01%) of the total share supply at creation, otherwise it fails with `VoteWeightTooLow` (and does not consume a vote slot).
- **Vote cap**: Each proposal records at most `MAX_VOTES_PER_PROPOSAL` (500) votes.

### Casting a vote

```bash
stellar contract invoke \
  --id "$GOVERNANCE_CONTRACT_ID" \
  --source "$OPERATOR_IDENTITY" \
  --network "$STELLAR_NETWORK" \
  -- vote \
  --voter "$OPERATOR_IDENTITY" \
  --proposal_id <PROPOSAL_ID> \
  --support true
```

### Monitoring during the window

Periodically check `get_proposal` for:
- `votes_for` and `votes_against` relative to `total_shares_snapshot`
- Whether quorum (`votes_cast * 10_000 >= total_shares_snapshot * quorum_bps`) is on track
- Time remaining until `voting_ends_at`

---

## 3. Finalizing a Proposal

Once `now >= voting_ends_at`, **anyone** can finalize the proposal.

```bash
stellar contract invoke \
  --id "$GOVERNANCE_CONTRACT_ID" \
  --source "$OPERATOR_IDENTITY" \
  --network "$STELLAR_NETWORK" \
  -- finalize_proposal \
  --proposal_id <PROPOSAL_ID>
```

### Interpreting outcomes

| Status | Meaning | Next step |
| --- | --- | --- |
| `Passed` | Quorum met and `votes_for / votes_cast >= approval_threshold_bps` | Wait for `execution_delay_secs`, then execute before `execution_window_secs` closes |
| `Rejected` | Quorum met, approval threshold not met | No further action; re-propose with revisions if needed |
| `NoQuorum` | Zero votes cast or turnout below `quorum_bps` | No further action; re-propose when participation is ready |

---

## 4. Executing a Proposal

Only `Passed` proposals can be executed, and only within the execution window:

- **Start**: `finalized_at + execution_delay_secs` (`0` disables the delay)
- **Deadline**: `finalized_at + execution_delay_secs + execution_window_secs`

```bash
stellar contract invoke \
  --id "$GOVERNANCE_CONTRACT_ID" \
  --source "$OPERATOR_IDENTITY" \
  --network "$STELLAR_NETWORK" \
  -- execute_proposal \
  --proposal_id <PROPOSAL_ID>
```

### Post-execution verification

- **Parameter proposal**: Confirm the updated value with `get_parameter --name <PARAM_NAME>`.
- **Funding proposal**: Confirm the treasury balance decreased via `get_treasury_balance`, the recipient received tokens, and a `GOV_FUND` event was emitted.

### Emergency cancellation (before execution)

If a `Passed` proposal is discovered to be harmful during the delay/execution window, the configured guardian multisig (M-of-N) can cancel it with a required reason (`<= 256` bytes). A `GOV_CNCL` event is emitted and the proposal can no longer be executed.

---

## 5. Troubleshooting Stuck Proposals

| Symptom / Error | Code | Cause | Operator action |
| --- | --- | --- | --- |
| `ProposalLimitReached` | 18 | Proposer already has `MAX_ACTIVE_PROPOSALS_PER_ADDRESS` (5) open proposals | Finalize any ended proposals with `finalize_proposal`, or wait until an active proposal's `voting_ends_at` passes. |
| `SharesLocked` | 7 | Attempted to transfer shares locked by an active vote | Wait until `voting_ends_at` for all proposals the holder voted on, then retry `transfer_shares`. |
| `VotingStillOpen` | 12 | `finalize_proposal` called before `voting_ends_at` | Wait until ledger time is `>= voting_ends_at`, then retry. |
| `VotingClosed` | 10 | `vote` called after `voting_ends_at` or on a non-`Active` proposal | Voting cannot be reopened. Finalize the proposal and submit a new one if needed. |
| `ExecutionDelayActive` | 21 | `execute_proposal` called before `finalized_at + execution_delay_secs` | Wait until the delay elapses, then retry before the execution window expires. |
| `ProposalExpired` | 23 | `execute_proposal` called after `execution_window_secs` closed | The proposal cannot be executed. Submit a new proposal if the change is still desired. |
| `InsufficientBudget` | 16 | Treasury balance is lower than the funding grant at execution | Have the admin top up the treasury with `fund_treasury`, then retry `execute_proposal` before the execution window expires. |
| `TokenNotConfigured` | 25 | `fund_treasury` or funding execution ran before `set_token` | Have the admin call `set_token` (only allowed while treasury is empty). |
| `ProposalCancelled` | 32 | Guardian multisig cancelled the `Passed` proposal | Terminal state. Review the `GOV_CNCL` event reason before deciding whether to submit a revised proposal. |
| `VoteWeightTooLow` | 24 | Voter holds less than `MIN_VOTE_WEIGHT_BPS` (0.01%) of supply snapshot | Only holders meeting the minimum weight can cast a vote slot. |
| `TooManyVotes` | 17 | Proposal reached `MAX_VOTES_PER_PROPOSAL` (500) | No additional votes can be recorded; wait for `voting_ends_at` and finalize. |
| `UnknownParameter` / `ParameterOutOfRange` | 19 / 20 | Parameter name not in `GOVERNABLE_PARAMS` or value out of bounds | Create a new proposal with a valid parameter name and value within the documented bounds. |
| `AlreadyFinalized` / `AlreadyExecuted` | 13 / 15 | Duplicate finalize or execute call | No action needed; check `get_proposal` for current status. |

---

## Related Documents

- [Governance reference](../governance.md)
- [Deployment runbook](../deployment-runbook.md)
- [Emergency pause operator runbook](../operator-runbook-emergency-pause.md)
- [Access control](../access-control.md)
- [Error reference](../error-reference.md)
