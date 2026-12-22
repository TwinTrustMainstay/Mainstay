# Incident Management Integration Guide

> **Last updated:** 2026-12-22 · **Doc version:** 0.1.0

This guide explains how external alerting tools and monitoring services integrate with the `contracts/incident-management` Soroban contract, which status transitions are enforced on-chain, which events to subscribe to, and how to wire a webhook handler.

For internal operational policy and severity definitions, see [incident-response.md](incident-response.md).

## 1. Status Lifecycle and Transitions

Every incident moves through a strict state machine (`Status` enum in `contracts/incident-management/src/lib.rs`):

```mermaid
stateDiagram-v2
    [*] --> Open: open_incident(reporter, title, severity)
    Open --> Mitigated: update_status(admin, id, Mitigated)
    Open --> Resolved: update_status(admin, id, Resolved)
    Mitigated --> Resolved: update_status(admin, id, Resolved)
    Resolved --> Open: reopen_incident(admin, id, reason)
    Resolved --> Closed: update_status(admin, id, Closed)
    Closed --> [*]
```

### Transition Rules

| From | To | Entrypoint | Authorization | Constraints & Side Effects |
|---|---|---|---|---|
| (none) | `Open` (`0`) | `open_incident(reporter, title, severity)` | `reporter.require_auth()` | Non-empty `title`. Deduplicates identical titles within `DUPLICATE_WINDOW_SECS` (`3600`s) by returning the existing `id`. Rejects if reporter has `MAX_OPEN_PER_REPORTER` (`10`) non-closed incidents. |
| `Open` (`0`) | `Mitigated` (`1`) | `update_status(admin, id, Status::Mitigated)` | Stored `Admin` | Marks impact contained while investigation continues. |
| `Open` (`0`) / `Mitigated` (`1`) | `Resolved` (`2`) | `update_status(admin, id, Status::Resolved)` | Stored `Admin` | Sets `resolved_at` to current ledger timestamp; sets `first_resolved_at` if `reopen_count == 0`. |
| `Resolved` (`2`) | `Open` (`0`) | `reopen_incident(admin, id, reason)` | Stored `Admin` | Non-empty `reason` required. Clears `resolved_at`, increments `reopen_count`, preserves `first_resolved_at` and `root_cause`. |
| `Resolved` (`2`) | `Closed` (`3`) | `update_status(admin, id, Status::Closed)` | Stored `Admin` | For `Sev1` or `Sev2`, requires non-empty `root_cause` recorded via `record_postmortem` (`PostmortemRequired`). Decrements reporter's `OpenCount`. Record becomes immutable. |

Other mutating entrypoints:
- `update_severity(admin, id, severity)` - Admin only. Re-checks the `Sev1`/`Sev2` postmortem requirement if the incident is already `Closed`.
- `record_postmortem(admin, id, root_cause)` - Admin only. Allowed only when status is `Resolved` (fails with `IncidentClosed` if `Closed`, `InvalidTransition` otherwise).
- `add_action_item(admin, id, description, owner)` - Admin only. Appends an `ActionItem` and returns its `item_id` (`u32`).
- `complete_action_item(owner, id, item_id)` - Action item `owner` only (`owner.require_auth()`). Rejected if incident is `Closed` (`IncidentClosed`).

Read-only entrypoints:
- `get_incident(id) -> Incident`
- `get_action_items(id) -> Vec<ActionItem>`
- `get_incident_count() -> u64`

## 2. Contract Events to Subscribe To

All events emitted by `IncidentManagement` use a single `symbol_short!` topic tuple `(topic,)` and publish a structured data tuple:

| Topic | Emitted By | Data Payload | Notes |
|---|---|---|---|
| `inc_open` | `open_incident` | `(id: u64, severity: Severity)` | New incident created (not emitted when deduplicated within 3600s). |
| `inc_stat` | `update_status` | `(id: u64, status: Status)` | `Status` values: `0 = Open`, `1 = Mitigated`, `2 = Resolved`, `3 = Closed`. |
| `inc_sev` | `update_severity` | `(id: u64, old: Severity, new: Severity)` | `Severity` values: `1 = Sev1`, `2 = Sev2`, `3 = Sev3`, `4 = Sev4`. |
| `inc_reop` | `reopen_incident` | `(id: u64, reopen_count: u32)` | Emitted when a `Resolved` incident regresses to `Open`. |
| `inc_pm` | `record_postmortem` | `(id: u64, previous_hash: BytesN<32>, new_hash: BytesN<32>)` | SHA-256 hashes of the XDR-encoded previous and new `root_cause` strings. |
| `inc_actn` | `add_action_item` | `(id: u64, item_id: u32, owner: Address)` | New lessons-learned action item assigned to `owner`. |
| `inc_act` | `complete_action_item` | `(id: u64, item_id: u32)` | Action item marked complete by its `owner`. |

## 3. Contract Error Reference

External callers and webhooks should handle these `ContractError` codes:

| Code | Variant | Meaning |
|---|---|---|
| `1` | `NotInitialized` | Contract `initialize` has not been called. |
| `2` | `AlreadyInitialized` | `initialize` was already called. |
| `3` | `UnauthorizedAdmin` | Signer is not the configured contract admin. |
| `4` | `IncidentNotFound` | No incident exists for the given `id`. |
| `5` | `InvalidTransition` | Disallowed status transition (or `record_postmortem` when not `Resolved`). |
| `6` | `PostmortemRequired` | `Sev1`/`Sev2` incident cannot be `Closed` (or reclassified to `Sev1`/`Sev2` while `Closed`) without `root_cause`. |
| `7` | `ActionItemNotFound` | `item_id` does not exist on the incident. |
| `8` | `EmptyField` | Empty `title`, `reason`, `root_cause`, or `description`. |
| `9` | `NotActionItemOwner` | Caller is not the assigned `owner` of the action item. |
| `10` | `IncidentIdExists` | Storage counter mismatch on incident creation. |
| `11` | `IncidentClosed` | Record is `Closed` and cannot be modified. |
| `12` | `ReporterLimitReached` | Reporter already has `10` non-closed incidents (`MAX_OPEN_PER_REPORTER`). |

## 4. Example Webhook Handler (Node.js / TypeScript)

The example below receives alerts from an external alerting tool (such as Alertmanager or PagerDuty), maps severity to the contract's `Severity` enum (`1..4`), and submits `open_incident` via `@stellar/stellar-sdk`. Duplicate titles within `DUPLICATE_WINDOW_SECS` (`3600`s) automatically return the existing incident id.

```ts
import http from "node:http";
import {
  Contract,
  Keypair,
  Networks,
  TransactionBuilder,
  nativeToScVal,
  rpc,
  scValToNative,
  xdr,
} from "@stellar/stellar-sdk";

const RPC_URL = process.env.SOROBAN_RPC_URL ?? "https://soroban-testnet.stellar.org";
const NETWORK_PASSPHRASE = process.env.STELLAR_NETWORK_PASSPHRASE ?? Networks.TESTNET;
const CONTRACT_ID = process.env.INCIDENT_CONTRACT_ID!;
const REPORTER_KEYPAIR = Keypair.fromSecret(process.env.REPORTER_SECRET_KEY!);

const SEVERITY_MAP: Record<string, number> = {
  critical: 1, // Severity::Sev1
  major: 2,    // Severity::Sev2
  minor: 3,    // Severity::Sev3
  info: 4,     // Severity::Sev4
};

function severityToScVal(level: string): xdr.ScVal {
  const code = SEVERITY_MAP[level.toLowerCase()] ?? 3;
  return nativeToScVal(code, { type: "u32" });
}

async function openIncidentOnChain(title: string, severityLevel: string): Promise<bigint> {
  const trimmed = title.trim();
  if (!trimmed) {
    throw new Error("Alert title must be non-empty (ContractError::EmptyField)");
  }

  const server = new rpc.Server(RPC_URL);
  const account = await server.getAccount(REPORTER_KEYPAIR.publicKey());
  const contract = new Contract(CONTRACT_ID);

  const tx = new TransactionBuilder(account, {
    fee: "100000",
    networkPassphrase: NETWORK_PASSPHRASE,
  })
    .addOperation(
      contract.call(
        "open_incident",
        nativeToScVal(REPORTER_KEYPAIR.publicKey(), { type: "address" }),
        nativeToScVal(trimmed, { type: "string" }),
        severityToScVal(severityLevel),
      ),
    )
    .setTimeout(30)
    .build();

  const prepared = await server.prepareTransaction(tx);
  prepared.sign(REPORTER_KEYPAIR);

  const sent = await server.sendTransaction(prepared);
  if (sent.status === "ERROR") {
    throw new Error(`sendTransaction failed: ${JSON.stringify(sent.errorResult)}`);
  }

  // Poll until ledger inclusion
  for (let i = 0; i < 15; i += 1) {
    const result = await server.getTransaction(sent.hash);
    if (result.status === rpc.Api.GetTransactionStatus.SUCCESS) {
      return BigInt(scValToNative(result.returnValue!));
    }
    if (result.status === rpc.Api.GetTransactionStatus.FAILED) {
      throw new Error(`Transaction failed (check ContractError #8/#12): ${sent.hash}`);
    }
    await new Promise((r) => setTimeout(r, 1000));
  }
  throw new Error(`Timed out waiting for transaction ${sent.hash}`);
}

const server = http.createServer(async (req, res) => {
  if (req.method !== "POST" || req.url !== "/webhooks/incident") {
    res.writeHead(404).end();
    return;
  }

  try {
    const chunks: Buffer[] = [];
    for await (const chunk of req) chunks.push(chunk as Buffer);
    const payload = JSON.parse(Buffer.concat(chunks).toString("utf8")) as {
      title?: string;
      severity?: string;
    };

    const incidentId = await openIncidentOnChain(
      payload.title ?? "",
      payload.severity ?? "minor",
    );
    res.writeHead(200, { "content-type": "application/json" });
    res.end(JSON.stringify({ incidentId: incidentId.toString() }));
  } catch (err) {
    const message = err instanceof Error ? err.message : "Unknown error";
    res.writeHead(500, { "content-type": "application/json" });
    res.end(JSON.stringify({ error: message }));
  }
});

server.listen(Number(process.env.PORT ?? 8080));
```

## 5. Subscribing to Contract Events via Soroban RPC

Poll `getEvents` against `CONTRACT_ID` and filter on the `symbol` topics listed above:

```ts
import { rpc, scValToNative, xdr } from "@stellar/stellar-sdk";

const server = new rpc.Server(process.env.SOROBAN_RPC_URL ?? "https://soroban-testnet.stellar.org");

export async function pollIncidentEvents(contractId: string, startLedger: number) {
  const response = await server.getEvents({
    startLedger,
    filters: [
      {
        type: "contract",
        contractIds: [contractId],
        topics: [
          [xdr.ScVal.scvSymbol("inc_open").toXDR("base64")],
          [xdr.ScVal.scvSymbol("inc_stat").toXDR("base64")],
          [xdr.ScVal.scvSymbol("inc_sev").toXDR("base64")],
          [xdr.ScVal.scvSymbol("inc_reop").toXDR("base64")],
          [xdr.ScVal.scvSymbol("inc_pm").toXDR("base64")],
          [xdr.ScVal.scvSymbol("inc_actn").toXDR("base64")],
          [xdr.ScVal.scvSymbol("inc_act").toXDR("base64")],
        ],
      },
    ],
  });

  return response.events.map((ev) => ({
    ledger: ev.ledger,
    txHash: ev.txHash,
    topic: scValToNative(ev.topic[0]),
    data: scValToNative(ev.value),
  }));
}
```
