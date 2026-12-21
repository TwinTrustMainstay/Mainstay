# Engineer Performance Bonds

Tracking issue: #1735. Contract: `contracts/engineer-bond`.

## Purpose

Engineers who sign maintenance records put their own capital at risk. A bonded engineer has a
direct financial stake in the quality of their work. Bonds are denominated in any Stellar Asset
Contract token, typically native XLM.

## Economics

| Parameter | Value | Set by |
|-----------|-------|--------|
| Minimum bond | `min_bond` (in token base units) | Admin at `initialize`, changed by `set_min_bond` |
| Treasury | Address receiving slashed funds | Admin at `initialize` |
| Recovery streak | `RECOVERY_STREAK` = 3 good jobs | Contract constant |
| History cap | `MAX_HISTORY` = 50 events per engineer | Contract constant |
| Dispute reason cap | `MAX_REASON_LEN` = 256 bytes | Contract constant |
| Slash exit window | `SLASH_EXIT_SECS` = 180 days after the last slash | Contract constant |

- **Bonding**: an engineer calls `post_bond`. Tokens move into the contract. The engineer is
  bonded once the balance is at or above `min_bond` and no dispute is open.
- **Good performance**: `record_performance(good = true)` extends the good-job streak.
- **Poor performance**: `record_performance(good = false)` resets the streak to zero.
- **Contesting a poor job**: an engineer calls `open_performance_dispute(engineer, entry_index,
  reason, evidence_hash)`, where `entry_index` is the position of a `PoorJob` entry in
  `get_history`. The dispute references a copy of that entry. It uses the same freeze and
  resolution as an admin dispute, and only the admin can close it with `resolve_dispute`. The
  engineer cannot contest a non-poor entry, and only one dispute can be open at a time.
  Contesting emits `perf_cnt`.
- **Dispute**: `open_dispute` freezes withdrawals and makes the engineer not bonded.
  The reason must be non-empty and at most 256 bytes. The admin also states the amount the
  dispute claims (`claimed_amount`, positive), stored with the dispute. Slashes linked to the
  dispute (`slash` with a `dispute_id`) may not push its total above that claim. `resolve_dispute`
  lifts the freeze without penalty.
- **Dispute timeout**: a dispute that stays open for `DISPUTE_TIMEOUT_SECS` (30 days) lapses
  when the engineer next calls `withdraw_bond`. Its outcome is recorded as `TimedOut`, and the
  history logs a `DisputeTimedOut` event. A timeout is not a finding that the engineer was
  cleared, so it is never recorded as `Dismissed` or as `DisputeResolved`. `resolve_dispute`
  rejects `Pending` and `TimedOut` as outcomes.
- **Slashing**: `slash` moves part of the bond to the treasury. It also resets the streak.
- **Recovery**: after any slash, the engineer must reach `RECOVERY_STREAK` consecutive good
  jobs before withdrawing. Good performance is what restores withdrawal rights. If the streak
  does not recover, the engineer may withdraw once `SLASH_EXIT_SECS` (180 days) has passed since
  the most recent slash. This exit does not depend on the admin, see threat model EB-01.
- **Withdrawal**: `withdraw_bond` returns tokens. A remainder above zero must stay at or above
  the bond's floor, so the engineer either withdraws fully or keeps a valid bond.
- **Minimum changes**: `set_min_bond` (admin) changes `min_bond` for bonds opened afterwards.
  A bond's floor is fixed when it is opened from zero (`post_bond` into an empty bond), so an
  existing bond keeps the minimum it was opened under. Top-ups do not change the floor.
  `bond_floor` returns it. A bond that predates floor tracking uses the current minimum.

## History

Every bond movement and performance outcome is appended to the engineer's history
(`get_history`): posts, slashes, withdrawals, good and poor jobs, and dispute open and resolve.
Entries are capped at 50 per engineer, and the oldest are dropped first.

Long histories can be read in pages with `get_history_page(engineer, offset, limit)`, oldest
first. `limit` is capped at 50. An `offset` past the end returns an empty list. Use
`get_history_dropped` to see how many entries were removed by the cap.

## Operating guidance

- Slash only for documented, verifiable failures: a disputed record that was upheld, or a
  demonstrably poor maintenance outcome. Record the reason in the operations log.
- Use `open_dispute` while investigating. Do not slash during an open dispute unless the
  dispute is being upheld.
- Keep the treasury under multisig control, since it holds all slashed funds.
- Review engineer contests before resolving them. Resolving does not change the streak.
  Record a good job if the contested poor job was wrong, so recovery is earned on the record.
- Pause during an exploit or a bad slashing campaign. `pause` (admin only) blocks every
  state-changing call: `post_bond`, `record_performance`, `open_dispute`, `open_performance_dispute`,
  `resolve_dispute`, `slash` and `withdraw_bond`. Read-only calls stay available, and `is_paused` reports the
  state. `unpause` restores normal operation. Pause and unpause emit `bond_pau` and `bond_unp`.
