//! C: `float_to_string`, src/print.c, with gnulib's `dtoastr`
//! (lib/ftoastr.c) for the default `float-output-format = nil` case.
//!
//! `dtoastr` finds the smallest precision P — starting at `DBL_DIG`
//! (15), or 1 for zero/subnormals — such that `%.*g` round-trips
//! through `strtod`, and returns that `%g` rendering. `float_to_string`
//! then guarantees a decimal point (appending ".0" when needed) so the
//! result reads back as a float.

/// C: `float_to_string` with `Vfloat_output_format` nil.
pub fn float_to_string(data: f64) -> String {
    if data.is_infinite() {
        return if data < 0.0 { "-1.0e+INF" } else { "1.0e+INF" }.to_string();
    }
    if data.is_nan() {
        // C prints the 51 payload bits (mantissa sans quiet bit) as the
        // integer part: "<payload>.0e+NaN", with a sign.
        let bits = data.to_bits();
        let payload = bits & 0x0007_FFFF_FFFF_FFFF;
        let sign = if bits >> 63 != 0 { "-" } else { "" };
        return format!("{sign}{payload}.0e+NaN");
    }

    let mut buf = dtoastr(data);

    // C tail: make sure there is a decimal point with a digit after it,
    // or an exponent, so the value reads back as a float.
    let digits_end = buf
        .char_indices()
        .find(|&(_, c)| !c.is_ascii_digit() && c != '-')
        .map(|(i, _)| i);
    match digits_end {
        None => buf.push_str(".0"),
        Some(i) if buf[i..].starts_with('.') && buf.len() == i + 1 => buf.push('0'),
        _ => {}
    }
    buf
}

/// gnulib `dtoastr` (lib/ftoastr.c): smallest precision that
/// round-trips, rendered like `printf %.*g`.
fn dtoastr(x: f64) -> String {
    let start_prec = if x.abs() < f64::MIN_POSITIVE { 1 } else { 15 };
    for prec in start_prec..=17 {
        let s = format_g(x, prec);
        // C compares with `strtod (buf) == x` — *value* equality
        // (so -0.0 matches 0.0, exactly as in C).
        if s.parse::<f64>().unwrap() == x {
            return s;
        }
    }
    unreachable!("17 significant digits always round-trip an f64")
}

/// `printf ("%.*g", prec, x)` for finite x: round to PREC significant
/// digits, strip trailing zeros, choose %e-style iff the decimal
/// exponent X satisfies X < -4 || X >= PREC (C99 rules).
fn format_g(x: f64, prec: usize) -> String {
    debug_assert!(prec >= 1);
    // {:.*e} rounds correctly to prec-1 fractional mantissa digits,
    // i.e. prec significant digits, e.g. 1.2345e2 for prec 5.
    let sci = format!("{:.*e}", prec - 1, x);

    let (mantissa, exp) = sci.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let neg = mantissa.starts_with('-');
    let digits: String = mantissa.chars().filter(|c| c.is_ascii_digit()).collect();
    let digits = digits.trim_end_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    let sign = if neg { "-" } else { "" };

    if exp < -4 || exp >= prec as i32 {
        // %e style: d[.ddd]e±XX with at least two exponent digits.
        let rest = &digits[1..];
        let point = if rest.is_empty() {
            String::new()
        } else {
            format!(".{rest}")
        };
        let esign = if exp < 0 { '-' } else { '+' };
        format!("{sign}{}{point}e{esign}{:02}", &digits[..1], exp.abs())
    } else if exp < 0 {
        // 0.000ddd
        let zeros = "0".repeat((-exp - 1) as usize);
        format!("{sign}0.{zeros}{digits}")
    } else if (exp as usize) + 1 >= digits.len() {
        // dddd00 (integral; ".0" comes from float_to_string's fixup)
        let zeros = "0".repeat(exp as usize + 1 - digits.len());
        format!("{sign}{digits}{zeros}")
    } else {
        // dd.dd
        let (int_part, frac) = digits.split_at(exp as usize + 1);
        format!("{sign}{int_part}.{frac}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_formats() {
        assert_eq!(float_to_string(0.0), "0.0");
        assert_eq!(float_to_string(-0.0), "-0.0");
        assert_eq!(float_to_string(1.0), "1.0");
        assert_eq!(float_to_string(-1.5), "-1.5");
        assert_eq!(float_to_string(100.0), "100.0");
        assert_eq!(float_to_string(0.5), "0.5");
        assert_eq!(float_to_string(0.0001), "0.0001");
        assert_eq!(float_to_string(1e21), "1e+21");
        assert_eq!(float_to_string(1e-5), "1e-05");
        assert_eq!(float_to_string(1.5e300), "1.5e+300");
        assert_eq!(float_to_string(5e-324), "5e-324");
    }

    #[test]
    fn shortest_round_trip_digits() {
        assert_eq!(float_to_string(0.1), "0.1");
        assert_eq!(float_to_string(0.30000000000000004), "0.30000000000000004");
        assert_eq!(float_to_string(1.0 / 3.0), "0.3333333333333333");
    }

    #[test]
    fn nonfinite() {
        assert_eq!(float_to_string(f64::INFINITY), "1.0e+INF");
        assert_eq!(float_to_string(f64::NEG_INFINITY), "-1.0e+INF");
        assert_eq!(
            float_to_string(f64::from_bits(0x7FF8_0000_0000_0000)),
            "0.0e+NaN"
        );
        assert_eq!(
            float_to_string(f64::from_bits(0xFFF8_0000_0000_0000)),
            "-0.0e+NaN"
        );
        assert_eq!(
            float_to_string(f64::from_bits(0x7FF8_0000_0000_0001)),
            "1.0e+NaN"
        );
    }
}
