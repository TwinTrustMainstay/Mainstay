#!/usr/bin/env bash
# Validates that all symbol_short! usages in event topic position follow
# the UPPER_SNAKE_CASE naming convention.
#
# Fails CI if any violations are found.
#
# Usage: scripts/check_event_topic_naming.sh

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# Track violations
violations=0

# Find all Rust source files and check for symbol_short! violations
while IFS= read -r file; do
  # Extract all symbol_short!("...") usages
  # Pattern matches: symbol_short!("string_literal")
  matches=$(grep -oE 'symbol_short!\("([^"]+)"\)' "$file" || true)

  while IFS= read -r match; do
    # Skip empty lines
    [ -z "$match" ] && continue

    # Extract the string content (between quotes)
    # From: symbol_short!("example")
    # Extract: example
    str=$(echo "$match" | sed -E 's/symbol_short!\("([^"]+)"\)/\1/')

    # Check if the string contains any lowercase letters or mixed case
    # UPPER_SNAKE_CASE should be all uppercase letters, digits, and underscores
    # Check if there are any lowercase characters
    has_lowercase=$(echo "$str" | grep -c '[a-z]' || true)

    if [ "$has_lowercase" -gt 0 ]; then
      # Check if it's already all uppercase (valid UPPER_SNAKE_CASE)
      is_upper=$(echo "$str" | grep -cE '^[A-Z0-9_]+$' || true)
      if [ "$is_upper" -eq 0 ]; then
        echo "VIOLATION: symbol_short!(\"${str}\") in ${file} is not UPPER_SNAKE_CASE (contains lowercase letters without being all uppercase/digits/underscores)"
        violations=$((violations + 1))
      fi
    fi
  done <<< "$matches"
done < <(find "$REPO_ROOT/contracts" -name "*.rs" -type f)

if [ "$violations" -ne 0 ]; then
  echo ""
  echo "Found ${violations} symbol_short! naming violation(s)."
  echo "All event topic symbols must use UPPER_SNAKE_CASE (e.g., TS_NEW, INC_OPEN, NFT_XFER, BOND_WDRW)."
  exit 1
fi

echo "All symbol_short! event topic usages comply with UPPER_SNAKE_CASE convention."