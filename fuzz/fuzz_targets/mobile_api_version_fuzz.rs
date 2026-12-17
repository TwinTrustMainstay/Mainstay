//! Fuzz target for the mobile API version helpers (`parse_version` and
//! `negotiate_version`).
//!
//! Mobile clients send the requested API version as an untrusted string. This
//! target feeds arbitrary bytes into both functions and checks that:
//!
//! * neither function panics on any input;
//! * every accepted version is one of the supported majors, so a client can
//!   never be negotiated onto a version the server does not serve;
//! * a version negotiated successfully is the same value `parse_version` returns.
//!
//! # Usage
//!
//! ```bash
//! cd fuzz && cargo fuzz run mobile_api_version_fuzz -- -max_total_time=3600
//! ```

#![no_main]

use libfuzzer_sys::fuzz_target;
use mobile_api::{negotiate_version, parse_version};

/// Majors the fuzzed server claims to support.
const SUPPORTED: &[u32] = &[1, 2, 3];

fuzz_target!(|data: &[u8]| {
    let Ok(raw) = std::str::from_utf8(data) else {
        return;
    };

    let parsed = parse_version(raw).ok();

    if let Ok(major) = negotiate_version(raw, SUPPORTED) {
        assert!(
            SUPPORTED.contains(&major),
            "negotiated unsupported major {major} from {raw:?}"
        );
        assert_eq!(
            Some(major),
            parsed,
            "negotiation and parsing disagree for {raw:?}"
        );
    }
});
