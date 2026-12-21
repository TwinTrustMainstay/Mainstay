# Incident Response and Postmortem Process

Tracking issue: #1734. On-chain register: `contracts/incident-management`.

## Severity classification

| Severity | Meaning | Examples | Postmortem required before close |
|----------|---------|----------|----------------------------------|
| Sev1 | Critical. Customer-facing outage or loss of funds. | Lending contract paused with funds at risk; bad settlement | Yes |
| Sev2 | Major. Significant degradation with no safe workaround. | Maintenance submissions rejected for a whole task type | Yes |
| Sev3 | Minor. Degradation with a workaround. | Single engineer cannot sign until credential is renewed | No |
| Sev4 | Cosmetic or informational. | Docs error, misleading log message | No |

When in doubt, classify higher and downgrade once the impact is understood.

## Lifecycle

```
Open ──► Mitigated ──► Resolved ──► Closed
  └──────────────────► Resolved ──┘
```

- **Open**: incident reported. Any signed reporter can open one with `open_incident`.
- **Mitigated**: impact stopped or contained. Customers have a workaround.
- **Resolved**: fix is deployed and verified. `resolved_at` is recorded.
- **Closed**: the record is final. Sev1/Sev2 incidents need a postmortem first.

Invalid transitions (for example `Open` → `Closed`) are rejected by the contract.

### Correcting severity

Severity is set when the incident is opened and can be corrected later with `update_severity` (admin only). Each change emits an `inc_sev` event with the old and new severity, so the audit trail keeps both values. The postmortem requirement is checked again after a change: a `Closed` incident cannot be moved to Sev1/Sev2 until it has a recorded root cause.

### Opening limits and duplicates

- **Reporter limit:** a reporter may hold at most 10 incidents that are not yet `Closed`. Opening an eleventh fails with `ReporterLimitReached` (error 10). Closing one of their incidents frees a slot.
- **Duplicate window:** if an incident with the same title was opened less than 3600 seconds earlier, `open_incident` returns that incident's existing id and creates nothing. The severity argument is ignored for a duplicate, and the reporter's limit is not charged.

### Resolution timestamps and MTTR

The contract stores two resolution timestamps:

- `first_resolved_at`: the first time the incident reached `Resolved`. A reopen never changes it.
- `resolved_at`: the most recent resolution. A reopen clears it to `0` until the incident is resolved again.

**The MTTR dashboard uses `first_resolved_at`** (time from `opened_at` to `first_resolved_at`). A reopened incident is therefore not reported as resolved at its final fix, which would make it look faster than it was. Use `resolved_at` only for "time since the most recent resolution" questions, such as how long a current fix has held.

## Postmortem (root-cause analysis)

1. Within five working days of `Resolved`, the incident owner drafts a blameless postmortem covering timeline, impact, root cause, and detection gaps.
2. The admin records the root cause on-chain with `record_postmortem`. Only `Resolved` or `Closed` incidents accept a postmortem.
3. Each lesson or fix becomes an action item with `add_action_item`, assigned to one owner.
4. Owners mark items done with `complete_action_item`. Items stay visible on-chain as the lessons-learned record.
5. Sev1/Sev2 incidents move to `Closed` only after step 2 is done.

## Roles

- **Reporter**: anyone who observes the incident. Opens it and may link evidence.
- **Incident admin**: the contract admin. Manages status, postmortems and action items.
- **Action item owner**: the engineer or team responsible for a follow-up. Completes their own items.

## Related docs

- [Operations runbook](operations-runbook.md)
- [Disaster recovery plan](disaster-recovery-plan.md)
- [Operator runbook: emergency pause](operator-runbook-emergency-pause.md)
