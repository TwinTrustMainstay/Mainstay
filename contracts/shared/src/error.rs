use soroban_sdk::contracterror;

/// Common error variants shared across all contracts.
///
/// Each contract defines its own `ContractError` enum with contract-specific
/// discriminant values. This enum captures the overlapping variants and provides
/// a canonical mapping via `From<SharedContractError>` impls in each contract.
///
/// # Stable discriminants
///
/// The numeric values below are a stable public interface: never renumber an
/// existing variant or reuse its value for a different meaning, even if the
/// variant is retired. Keep explicit assignments when reordering variants.
///
/// - `0` is unassigned and must not be used for a shared error.
/// - `1..=8` are the allocated, stable shared error codes listed below.
/// - `9..=u32::MAX` are unassigned and available for future shared errors.
///   Allocate new values without changing existing assignments and extend the
///   stability test with the new mapping.
///
/// These ranges describe this enum only. Per-contract error mappings retain
/// their own numeric values; a conversion need not preserve the shared code.
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum SharedContractError {
    NotInitialized = 1,
    AlreadyInitialized = 2,
    UnauthorizedAdmin = 3,
    Paused = 4,
    TimelockNotExpired = 5,
    ProposalNotFound = 6,
    PendingAdminAlreadyExists = 7,
    InvalidSuspensionPeriod = 8,
}

#[cfg(test)]
mod tests {
    use super::SharedContractError;

    // Fixed expectations, intentionally independent of declaration order.
    // Run by the existing `cargo test --workspace --locked` CI step.
    #[test]
    fn shared_error_discriminants_are_stable() {
        let expected = [
            (SharedContractError::NotInitialized, 1u32),
            (SharedContractError::AlreadyInitialized, 2),
            (SharedContractError::UnauthorizedAdmin, 3),
            (SharedContractError::Paused, 4),
            (SharedContractError::TimelockNotExpired, 5),
            (SharedContractError::ProposalNotFound, 6),
            (SharedContractError::PendingAdminAlreadyExists, 7),
            (SharedContractError::InvalidSuspensionPeriod, 8),
        ];
        for (variant, code) in expected {
            assert_eq!(variant as u32, code, "stable code changed for {variant:?}");
        }
    }
}
