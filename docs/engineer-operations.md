# Engineer Operations

> **Last updated:** 2026-09-25 · **Doc version:** 0.1.0

Mainstay records the operational information needed to develop engineers and
respond to maintenance risk without relying on informal spreadsheets.

## Mentorship

`start_apprenticeship` creates a mentor-owned agreement with a required number
of hours. The mentor records progress with `record_apprenticeship_hours` and
completes the agreement with `complete_apprenticeship`. `get_apprenticeship`
returns the active agreement, while `MNT_START`, `MNT_HOURS`, and
`MNT_DONE` events provide an audit trail.

## Continuing education

`register_ce_completion` (admin only) records a completion for an engineer, and
`set_ce_requirement` (admin only) sets the hours and frequency required for a
specialization. Each call publishes an event so compliance changes can be tracked
off-chain:

- `CE_REG` with topics `(CE_REG, engineer)` and data `(hours, completed_at, topic)`
  for each registered completion.
- `CE_RQSET` with topics `(CE_RQSET, specialization)` and data
  `(hours, frequency_secs)` for each requirement update.

## Safety incidents

Any authenticated participant can call `report_safety_incident` for a
registered asset. Reports retain the reporter, severity, description, and
timestamps. Administrators resolve incidents with
`resolve_safety_incident`; `get_safety_incidents` returns the retained history.

## Emergency on-call

Engineers publish bounded regional coverage windows with `schedule_on_call`.
`get_on_call_schedules` and `get_on_call_engineers` return only active coverage
at a requested timestamp. Engineers can withdraw a schedule with
`cancel_on_call`.

## Availability and workload

Engineers declare a capacity-limited availability window with
`set_availability`. Administrators assign tasks through `assign_task`; the
contract rejects assignments outside the window or when overlapping work has
reached the declared capacity. Engineers update task state with
`update_assignment_status`, and clients can inspect all assignments with
`get_engineer_workload`.
