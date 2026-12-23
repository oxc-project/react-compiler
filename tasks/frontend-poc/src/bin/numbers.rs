//! Compare constant folding coercions against the pinned OXC implementation.
#[path = "../../../../crates/react_compiler_core/src/react_compiler_optimization/numbers.rs"]
mod numbers;
use oxc_ecmascript::{StringToNumber, ToInt32};

fn check(text: &str) {
    let expected = text.string_to_number();
    let actual = numbers::string_to_number(text);
    assert!(
        actual.to_bits() == expected.to_bits() || actual.is_nan() && expected.is_nan(),
        "{text:?}: got {actual}, expected {expected}"
    );
}

fn main() {
    for text in [
        "",
        "  ",
        "\u{feff}42\u{2029}",
        "\u{85}1",
        "1.5e+4",
        "-0",
        "inf",
        "InFinity",
        "+Infinity",
        "-Infinity",
        "0x",
        "0x+1",
        "-0x1",
        "0b-1",
        "0o+77",
        "0x١",
        "1_000",
        "1e999",
        "1e-999",
    ] {
        check(text);
    }
    for (prefix, one) in [("0b", "1"), ("0o", "7"), ("0X", "f")] {
        for n in 0..=1030 {
            let digits = one.repeat(n);
            check(&format!("{prefix}{digits}"));
            check(&format!("{prefix}1{}1", "0".repeat(n)));
        }
    }
    for bits in 53..128 {
        let midpoint = (1u128 << bits) + (1u128 << (bits - 53));
        for n in [midpoint - 1, midpoint, midpoint + 1] {
            check(&format!("{n:#b}"));
            check(&format!("{n:#o}"));
            check(&format!("{n:#x}"));
        }
    }
    for exponent in 0..2048u64 {
        for fraction in [0, 1, 0x7_ffff_ffff_ffff, 0xf_ffff_ffff_ffff] {
            let value = f64::from_bits((exponent << 52) | fraction);
            for n in [value, -value] {
                assert_eq!(numbers::int32(n), n.to_int_32(), "{n}");
            }
        }
    }
}
