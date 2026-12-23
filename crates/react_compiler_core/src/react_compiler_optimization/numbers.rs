//! Numeric coercions used by constant folding. Keep these independent of AST
//! libraries. The frontend conformance runner checks them against oxc_ecmascript.

use oxc_syntax::{identifier::is_white_space, line_terminator::is_line_terminator};

/// ECMAScript ToInt32 truncates before reducing modulo 2^32. The intermediate
/// signed integer handles negative remainders. A NaN remainder (including
/// either infinity modulo 2^32) converts to zero under Rust's float cast.
#[expect(clippy::cast_possible_truncation)]
pub fn int32(value: f64) -> i32 {
    (value % 4_294_967_296.0) as i64 as i32
}

pub fn string_to_number(text: &str) -> f64 {
    let text = text.trim_matches(|c| is_white_space(c) || is_line_terminator(c));
    match text {
        "" => 0.0,
        "+Infinity" | "Infinity" => f64::INFINITY,
        "-Infinity" => f64::NEG_INFINITY,
        _ => match text.as_bytes() {
            [b'0', b'x' | b'X', ..] => radix_number(&text[2..], 16),
            [b'0', b'o' | b'O', ..] => radix_number(&text[2..], 8),
            [b'0', b'b' | b'B', ..] => radix_number(&text[2..], 2),
            // Rust also accepts case-insensitive "inf" and "infinity".
            _ if text.contains(['i', 'I']) => f64::NAN,
            _ => text.parse().unwrap_or(f64::NAN),
        },
    }
}

/// For a power-of-two radix, keep enough leading bits to round once on
/// conversion to f64. Track any nonzero discarded bits to break exact ties.
#[expect(clippy::cast_precision_loss)]
fn radix_number(digits: &str, radix: u32) -> f64 {
    if digits.is_empty() || digits.starts_with('+') {
        return f64::NAN;
    }
    if let Ok(value) = u32::from_str_radix(digits, radix) {
        return f64::from(value);
    }
    let mut high = 0u64;
    let mut shift = 0u32;
    for byte in digits.bytes() {
        let Some(digit) = char::from(byte).to_digit(radix) else {
            return f64::NAN;
        };
        if high < (1 << 54) {
            high = high * u64::from(radix) + u64::from(digit);
        } else {
            high |= u64::from(digit != 0);
            shift = (shift + radix.ilog2()).min(1024);
        }
    }
    let scale = f64::from_bits(u64::from(shift + 1023) << 52);
    high as f64 * scale
}
