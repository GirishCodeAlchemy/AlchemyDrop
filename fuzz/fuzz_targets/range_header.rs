//! `transfer::parse_range` must never panic, and any partial range it accepts
//! must lie inside the file.
#![no_main]

use alchemydrop_core::transfer::{parse_range, RangeOutcome};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: (&str, u64)| {
    let (header, len) = input;
    if let RangeOutcome::Partial { start, end } = parse_range(Some(header), len) {
        assert!(start <= end && end < len, "bad range {start}-{end} for len {len}");
    }
});
