# Asset Tokenization with NFTs

Tracking issue: #1736. Contract: `contracts/asset-nft`.

## Model

- **One NFT per asset.** The admin (asset registry bridge) mints an NFT for an asset to its
  current owner. `get_token_for_asset` maps the asset to its NFT.
- **NFT owner = asset owner.** `transfer` moves the NFT and the asset together. `get_asset_owner`
  returns the owner for any tokenized asset.
- **Metadata sync.** `sync_metadata` (admin only) refreshes the URI, collateral score and
  maintenance count from the asset registry. `synced_at` records the last sync.
- **Staleness.** Synced metadata older than the maximum sync age (default 30 days, set with
  `set_max_sync_age`; `0` disables the check) is flagged `stale` by `get_token`, and `buy` refuses
  to sell the NFT until the admin re-syncs it.
- **Listings.** The owner lists an NFT at a price in the payment token. `cancel_listing` removes
  it. A listed NFT cannot be transferred until delisted, so a sale can't race a transfer.
  An NFT holds at most one listing: a second `list_for_sale` fails with `AlreadyListed` (error
  #17) and leaves the existing price unchanged. To change the price, cancel and relist (issue
  #2139).
- **Sales.** `buy` pays the seller and transfers the NFT in one call. Owners cannot buy their own
  listing.
- **Listing expiry (issue #2140).** `list_for_sale` creates a listing that never expires.
  `list_for_sale_with_expiry` sets `Listing::expires_at` to a ledger timestamp that must be in the
  future (`InvalidExpiry`, #20). A listing is closed once the ledger time reaches `expires_at`:
  `buy` then fails with `ListingExpired` (#19), while `transfer` treats it as inactive and clears
  it. `cleanup_expired_listings(token_ids)` removes the expired listings among the given ids, is
  callable by anyone, and returns how many it removed (`nft_expd` event per removal). It does not
  touch active listings. `get_listing` still returns a stored listing until it is cleaned up, so
  check `expires_at` before relying on it.
- **Royalties (issues #2137, #2138).** The creator (original minter) earns a royalty on resales,
  not on their own sales. The rate is set by `set_royalty_bps` and copied into each token at
  mint, so a later rate change does not affect tokens already minted. The royalty is
  `price * royalty_bps / 10_000`, rounded **up** to the next payment-token unit. A royalty-bearing
  resale therefore never pays the creator zero, and the royalty never exceeds the price. For
  example, 10% of 5 is 1, and 10% of 15 is 2. The seller receives the price minus the royalty.
- **Liens (issue #1972).** Each NFT maps to exactly one registry asset (`AssetToken::asset_id`,
  the same id as `get_token_for_asset`). `list_for_sale`, `buy` and `transfer` call the asset
  registry's read-only `is_asset_locked` and fail with `AssetLocked` (error #12) while the asset
  is pledged. `buy` re-checks at sale time, so a lien placed after listing still blocks the sale.
  The registry address is set in `initialize`.
- **Trading history.** Mints, transfers and sales are recorded per NFT (`get_history`), capped at
  100 entries (`MAX_HISTORY`) with the oldest dropped first. Each dropped entry is announced with
  an `nft_trunc` event carrying `(token_id, trade)`, so older provenance remains recoverable from
  the event log (issue #1971).

## Operational notes

- **Pause.** The admin can `pause` the contract (`unpause` lifts it). While paused, `mint`,
  `transfer`, `sync_metadata`, `list_for_sale`, `list_for_sale_with_expiry`, `cancel_listing`,
  `cleanup_expired_listings` and `buy` fail with `Paused` (error #13). Read-only calls keep working (issue #1973).
- Mint only after the asset is registered and verified in `asset-registry`. Minting is the
  point where the on-chain asset owner is fixed.
- Keep the admin key aligned with the asset registry admin. Metadata sync trusts the admin.
- Lending collateral checks still read the asset registry. An NFT transfer does not by itself
  update liens; check `lending` before selling an encumbered asset.
