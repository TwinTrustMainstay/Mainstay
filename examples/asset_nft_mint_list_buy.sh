#!/usr/bin/env bash
# examples/asset_nft_mint_list_buy.sh
# Mint-list-buy walkthrough for the Mainstay Asset NFT contract (issue #2208).
#
# Call sequence:
#   initialize  → (admin sets up payment token + asset registry)
#   mint        → admin mints an NFT for an already-registered asset
#   sync_metadata → admin pushes current collateral score + maintenance count
#   list_for_sale → owner lists the NFT at a fixed price
#   buy         → buyer purchases the NFT; royalty is paid to the creator
#   get_token   → verify new ownership and updated trading history
#
# Prerequisites:
#   - Stellar CLI (`stellar`) installed.
#   - Asset NFT contract deployed and NOT yet initialized (for a fresh run), or
#     already initialized (the script skips `initialize` if CONTRACT_NFT_INITIALIZED=1).
#   - A Stellar asset contract deployed for the payment token.
#   - The asset registry contract deployed (asset-registry).
#   - The asset referenced by ASSET_ID already registered in the registry.
#
# Required env vars:
#   CONTRACT_NFT          Deployed asset-nft contract id  (C…)
#   CONTRACT_PAYMENT      Payment-token contract id        (C…)
#   CONTRACT_REGISTRY     Asset-registry contract id       (C…)
#   ADMIN_ADDRESS         Admin signer (must hold minting rights)
#   OWNER_ADDRESS         Initial NFT owner (the asset owner)
#   BUYER_ADDRESS         Buyer who will purchase the listed NFT
#   ASSET_ID              u64 id of the asset to tokenize
#
# Optional:
#   STELLAR_NETWORK       Default: testnet
#   STELLAR_RPC_URL       Default: https://soroban-testnet.stellar.org
#   NFT_URI               Metadata URI. Default: https://assets.mainstay.io/{ASSET_ID}.json
#   COLLATERAL_SCORE      u32, 0–100. Default: 75
#   MAINTENANCE_COUNT     u32. Default: 12
#   LIST_PRICE            i128 payment-token units. Default: 1000
#   ROYALTY_BPS           u32, 0–10000. Default: 500 (5 %)
#   CONTRACT_NFT_INITIALIZED  Set to 1 to skip initialization.
#
# Usage:
#   chmod +x examples/asset_nft_mint_list_buy.sh
#   ./examples/asset_nft_mint_list_buy.sh

set -euo pipefail

NETWORK="${STELLAR_NETWORK:-testnet}"
RPC_URL="${STELLAR_RPC_URL:-https://soroban-testnet.stellar.org}"
NFT="${CONTRACT_NFT:?CONTRACT_NFT not set}"
PAYMENT="${CONTRACT_PAYMENT:?CONTRACT_PAYMENT not set}"
REGISTRY="${CONTRACT_REGISTRY:?CONTRACT_REGISTRY not set}"
ADMIN="${ADMIN_ADDRESS:?ADMIN_ADDRESS not set}"
OWNER="${OWNER_ADDRESS:?OWNER_ADDRESS not set}"
BUYER="${BUYER_ADDRESS:?BUYER_ADDRESS not set}"
ASSET_ID="${ASSET_ID:?ASSET_ID not set}"
NFT_URI="${NFT_URI:-https://assets.mainstay.io/${ASSET_ID}.json}"
COLLATERAL_SCORE="${COLLATERAL_SCORE:-75}"
MAINTENANCE_COUNT="${MAINTENANCE_COUNT:-12}"
LIST_PRICE="${LIST_PRICE:-1000}"
ROYALTY_BPS="${ROYALTY_BPS:-500}"

invoke_nft() {
    stellar contract invoke \
        --network "$NETWORK" \
        --rpc-url "$RPC_URL" \
        --id "$NFT" \
        -- "$@"
}

echo "=== Asset NFT: mint → list → buy example ==="
echo "Network:      $NETWORK"
echo "NFT contract: $NFT"
echo "Asset id:     $ASSET_ID"
echo ""

# ── Step 0: initialize (skip if CONTRACT_NFT_INITIALIZED=1) ──────────────────
if [ "${CONTRACT_NFT_INITIALIZED:-0}" != "1" ]; then
    echo "[0/5] Initializing contract..."
    invoke_nft initialize \
        --admin   "$ADMIN" \
        --payment_token   "$PAYMENT" \
        --asset_registry  "$REGISTRY"

    echo "      Setting royalty to ${ROYALTY_BPS} bps..."
    invoke_nft set_royalty_bps \
        --admin "$ADMIN" \
        --bps   "$ROYALTY_BPS"
    echo "      Done."
else
    echo "[0/5] Skipping initialization (CONTRACT_NFT_INITIALIZED=1)."
fi

# ── Step 1: mint ─────────────────────────────────────────────────────────────
echo ""
echo "[1/5] Minting NFT for asset $ASSET_ID to owner $OWNER..."
TOKEN_ID=$(invoke_nft mint \
    --admin    "$ADMIN" \
    --asset_id "$ASSET_ID" \
    --owner    "$OWNER" \
    --uri      "$NFT_URI")
echo "      Minted token id: $TOKEN_ID"

# ── Step 2: sync metadata ────────────────────────────────────────────────────
echo ""
echo "[2/5] Syncing metadata (score=$COLLATERAL_SCORE, maintenance=$MAINTENANCE_COUNT)..."
invoke_nft sync_metadata \
    --admin             "$ADMIN" \
    --token_id          "$TOKEN_ID" \
    --uri               "$NFT_URI" \
    --collateral_score  "$COLLATERAL_SCORE" \
    --maintenance_count "$MAINTENANCE_COUNT"
echo "      Metadata synced."

# ── Step 3: read-back token before listing ───────────────────────────────────
echo ""
echo "[3/5] Token state before listing:"
invoke_nft get_token --token_id "$TOKEN_ID"

# ── Step 4: list for sale ────────────────────────────────────────────────────
echo ""
echo "[4/5] Listing token $TOKEN_ID at price $LIST_PRICE..."
invoke_nft list_for_sale \
    --owner    "$OWNER" \
    --token_id "$TOKEN_ID" \
    --price    "$LIST_PRICE"

echo "      Listing created. Current listing:"
invoke_nft get_listing --token_id "$TOKEN_ID"

# ── Step 5: buy ──────────────────────────────────────────────────────────────
echo ""
echo "[5/5] Buyer $BUYER purchasing token $TOKEN_ID..."
# The buyer must have approved the NFT contract to spend LIST_PRICE tokens.
# This approval step is performed against the payment-token contract.
stellar contract invoke \
    --network "$NETWORK" \
    --rpc-url "$RPC_URL" \
    --id "$PAYMENT" \
    -- approve \
        --from   "$BUYER" \
        --spender "$NFT" \
        --amount  "$LIST_PRICE" \
        --expiration_ledger 999999

invoke_nft buy \
    --buyer    "$BUYER" \
    --token_id "$TOKEN_ID"

echo ""
echo "=== Purchase complete ==="
echo "New token owner:"
invoke_nft get_token --token_id "$TOKEN_ID"

echo ""
echo "Trading history for token $TOKEN_ID:"
invoke_nft get_history --token_id "$TOKEN_ID"
