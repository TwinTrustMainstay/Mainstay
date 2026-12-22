#!/usr/bin/env bash
# examples/mobile_api_register_subscribe_sync.sh
# Register-subscribe-sync walkthrough for the Mainstay Mobile API contract
# (issue #2208).
#
# Call sequence:
#   initialize      → admin sets up the contract (skip if already initialized)
#   register_client → mobile client registers itself with the API gateway
#   subscribe       → client subscribes to a set of change topics
#   publish_change  → admin (or backend relayer) pushes a change record
#   sync            → client polls for new changes since its last sequence
#   pull_notifications → client drains pending notifications
#   get_subscription → verify the subscription is live
#
# Prerequisites:
#   - Stellar CLI (`stellar`) installed.
#   - Mobile API contract deployed.
#
# Required env vars:
#   CONTRACT_MOBILE_API   Deployed mobile-api contract id (C…)
#   ADMIN_ADDRESS         Admin signer
#   CLIENT_ADDRESS        Mobile client address (device or user wallet)
#
# Optional:
#   STELLAR_NETWORK       Default: testnet
#   STELLAR_RPC_URL       Default: https://soroban-testnet.stellar.org
#   SUBSCRIBE_TOPICS      Space-separated symbol names. Default: "asset_update score_update"
#   CHANGE_TOPIC          Topic for the synthetic change pushed in this example. Default: asset_update
#   CHANGE_PAYLOAD        Bytes (hex) for the change payload. Default: deadbeef
#   SYNC_LIMIT            Max records returned by sync. Default: 10
#   CONTRACT_MOBILE_INITIALIZED  Set to 1 to skip initialization.
#
# Usage:
#   chmod +x examples/mobile_api_register_subscribe_sync.sh
#   ./examples/mobile_api_register_subscribe_sync.sh

set -euo pipefail

NETWORK="${STELLAR_NETWORK:-testnet}"
RPC_URL="${STELLAR_RPC_URL:-https://soroban-testnet.stellar.org}"
CONTRACT="${CONTRACT_MOBILE_API:?CONTRACT_MOBILE_API not set}"
ADMIN="${ADMIN_ADDRESS:?ADMIN_ADDRESS not set}"
CLIENT="${CLIENT_ADDRESS:?CLIENT_ADDRESS not set}"
SUBSCRIBE_TOPICS="${SUBSCRIBE_TOPICS:-asset_update score_update}"
CHANGE_TOPIC="${CHANGE_TOPIC:-asset_update}"
CHANGE_PAYLOAD="${CHANGE_PAYLOAD:-deadbeef}"
SYNC_LIMIT="${SYNC_LIMIT:-10}"

invoke() {
    stellar contract invoke \
        --network "$NETWORK" \
        --rpc-url "$RPC_URL" \
        --id "$CONTRACT" \
        -- "$@"
}

echo "=== Mobile API: register → subscribe → sync example ==="
echo "Network:         $NETWORK"
echo "Contract:        $CONTRACT"
echo "Client address:  $CLIENT"
echo ""

# ── Step 0: initialize ───────────────────────────────────────────────────────
if [ "${CONTRACT_MOBILE_INITIALIZED:-0}" != "1" ]; then
    echo "[0/6] Initializing contract..."
    invoke initialize --admin "$ADMIN"
    echo "      Done."
else
    echo "[0/6] Skipping initialization (CONTRACT_MOBILE_INITIALIZED=1)."
fi

# ── Step 1: register_client ──────────────────────────────────────────────────
echo ""
echo "[1/6] Registering client $CLIENT..."
invoke register_client \
    --admin  "$ADMIN" \
    --client "$CLIENT"
echo "      Registered. Client info:"
invoke get_client --client "$CLIENT"

# ── Step 2: subscribe ────────────────────────────────────────────────────────
echo ""
echo "[2/6] Subscribing to topics: $SUBSCRIBE_TOPICS"
# Build a Soroban Vec<Symbol> from the space-separated list.
TOPIC_ARGS=""
for topic in $SUBSCRIBE_TOPICS; do
    TOPIC_ARGS="$TOPIC_ARGS --topics $topic"
done

# shellcheck disable=SC2086
invoke subscribe \
    --client "$CLIENT" \
    $TOPIC_ARGS

echo "      Subscribed. Active subscription:"
invoke get_subscription --client "$CLIENT"

# ── Step 3: check latest sequence before publishing ─────────────────────────
echo ""
echo "[3/6] Latest sequence seen by client (should be 0 on a fresh contract):"
invoke get_latest_seq --client "$CLIENT" || true

# ── Step 4: publish a change ─────────────────────────────────────────────────
echo ""
echo "[4/6] Admin publishing a change on topic '$CHANGE_TOPIC'..."
invoke publish_change \
    --publisher "$ADMIN" \
    --topic     "$CHANGE_TOPIC" \
    --payload   "$CHANGE_PAYLOAD"
echo "      Change published."

# ── Step 5: sync ─────────────────────────────────────────────────────────────
echo ""
echo "[5/6] Client syncing (since_seq=0, limit=$SYNC_LIMIT)..."
invoke sync \
    --client    "$CLIENT" \
    --since_seq "0" \
    --limit     "$SYNC_LIMIT"

# ── Step 6: pull_notifications ───────────────────────────────────────────────
echo ""
echo "[6/6] Client pulling pending notifications..."
invoke pull_notifications \
    --client    "$CLIENT" \
    --since_seq "0" \
    --limit     "$SYNC_LIMIT"

echo ""
echo "=== Walkthrough complete ==="
echo "Final client state:"
invoke get_client --client "$CLIENT"
