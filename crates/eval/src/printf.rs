//! The C library `sprintf` conversions that `styled_format` (src/editfns.c)
//! delegates to: `%[+ ].*jd`, `%[#].*jo` / `jx` / `jX`, and `%[+ #].*e` /
//! `f` / `g`, as implemented by the platform libc (Darwin's: NaN prints
//! without a sign, infinities as `inf`). Only the parts Emacs uses: the
//! width and the `-`/`0` flags are applied by `styled_format` itself.

/// C: `sprintf (p, "%[+][ ].*jd", prec, x)` — `prec` of `None` is C's -1
/// (no precision); a zero value with precision 0 prints no digits.
pub fn fmt_signed(x: i128, prec: Option<usize>, plus: bool, space: bool) -> Vec<u8> {
    let mut out = Vec::new();
    if x < 0 {
        out.push(b'-');
    } else if plus {
        out.push(b'+');
    } else if space {
        out.push(b' ');
    }
    let digits = if x == 0 && prec == Some(0) {
        String::new()
    } else {
        x.unsigned_abs().to_string()
    };
    if let Some(p) = prec {
        out.extend(std::iter::repeat_n(b'0', p.saturating_sub(digits.len())));
    }
    out.extend_from_slice(digits.as_bytes());
    out
}

/// C: `sprintf (p, "%[#].*jo|jx|jX", prec, x)` — unsigned conversions,
/// for which libc ignores the `+` and space flags.
pub fn fmt_unsigned(x: u128, conversion: u8, prec: Option<usize>, sharp: bool) -> Vec<u8> {
    let mut digits = match conversion {
        b'o' => format!("{x:o}"),
        b'x' => format!("{x:x}"),
        b'X' => format!("{x:X}"),
        _ => unreachable!("unsigned conversion"),
    };
    if x == 0 && prec == Some(0) {
        digits.clear();
    }
    let mut out = Vec::new();
    if sharp && conversion != b'o' && x != 0 {
        out.push(b'0');
        out.push(conversion);
    }
    let mut zeros = prec.map_or(0, |p| p.saturating_sub(digits.len()));
    if sharp && conversion == b'o' && zeros == 0 && !digits.starts_with('0') {
        // The # flag increases the precision so that the first digit is 0.
        zeros = 1;
    }
    out.extend(std::iter::repeat_n(b'0', zeros));
    out.extend_from_slice(digits.as_bytes());
    out
}

/// C's `e`-style exponent: a sign and at least two digits.
fn c_exponent(exp: i32) -> String {
    let sign = if exp < 0 { '-' } else { '+' };
    format!("e{sign}{:02}", exp.abs())
}

/// Rust's `{:e}` output split into mantissa and exponent.
fn rust_exp_parts(x: f64, prec: usize) -> (String, i32) {
    let s = format!("{:.*e}", prec, x);
    let (m, e) = s.split_once('e').expect("exponent");
    (m.to_string(), e.parse().expect("exponent value"))
}

/// C: `sprintf (p, "%[+][ ][#].*e|f|g", prec, x)` for a finite or
/// non-finite double, following the platform libc's spelling of
/// non-finite values.
pub fn fmt_float(
    x: f64,
    conversion: u8,
    prec: Option<usize>,
    plus: bool,
    space: bool,
    sharp: bool,
) -> Vec<u8> {
    let mut out = String::new();
    if x.is_nan() {
        // Darwin's libc prints NaN without a sign and ignores the sign
        // flags for it.
        out.push_str("nan");
        return out.into_bytes();
    }
    let negative = x.is_sign_negative();
    if negative {
        out.push('-');
    } else if plus {
        out.push('+');
    } else if space {
        out.push(' ');
    }
    let ax = x.abs();
    if x.is_infinite() {
        out.push_str("inf");
        return out.into_bytes();
    }
    match conversion {
        b'f' => {
            let p = prec.unwrap_or(6);
            out.push_str(&format!("{:.*}", p, ax));
            if sharp && p == 0 {
                out.push('.');
            }
        }
        b'e' => {
            let p = prec.unwrap_or(6);
            let (m, e) = rust_exp_parts(ax, p);
            out.push_str(&m);
            if sharp && p == 0 {
                out.push('.');
            }
            out.push_str(&c_exponent(e));
        }
        b'g' => {
            let mut p = prec.unwrap_or(6);
            if p == 0 {
                p = 1;
            }
            // The exponent a %e conversion with precision P-1 would have.
            let exp = if ax == 0.0 {
                0
            } else {
                rust_exp_parts(ax, p - 1).1
            };
            let mut body: String;
            let mut exp_part = String::new();
            if exp >= -4 && exp < p as i32 {
                body = format!("{:.*}", (p as i32 - 1 - exp) as usize, ax);
            } else {
                let (m, e) = rust_exp_parts(ax, p - 1);
                body = m;
                exp_part = c_exponent(e);
            }
            if sharp {
                if !body.contains('.') {
                    body.push('.');
                }
            } else if body.contains('.') {
                // Remove trailing zeros, and the decimal point if nothing
                // follows it.
                while body.ends_with('0') {
                    body.pop();
                }
                if body.ends_with('.') {
                    body.pop();
                }
            }
            out.push_str(&body);
            out.push_str(&exp_part);
        }
        _ => unreachable!("float conversion"),
    }
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: Vec<u8>) -> String {
        String::from_utf8(v).unwrap()
    }

    #[test]
    fn integers() {
        assert_eq!(s(fmt_signed(42, None, false, false)), "42");
        assert_eq!(s(fmt_signed(42, None, true, false)), "+42");
        assert_eq!(s(fmt_signed(42, None, false, true)), " 42");
        assert_eq!(s(fmt_signed(-42, Some(5), true, false)), "-00042");
        assert_eq!(s(fmt_signed(0, Some(0), false, false)), "");
        assert_eq!(s(fmt_signed(7, Some(3), false, false)), "007");
        assert_eq!(s(fmt_unsigned(255, b'x', None, true)), "0xff");
        assert_eq!(s(fmt_unsigned(255, b'X', None, true)), "0XFF");
        assert_eq!(s(fmt_unsigned(0, b'x', None, true)), "0");
        assert_eq!(s(fmt_unsigned(8, b'o', None, true)), "010");
        assert_eq!(s(fmt_unsigned(8, b'o', Some(3), true)), "010");
        assert_eq!(s(fmt_unsigned(0, b'o', None, true)), "0");
        assert_eq!(s(fmt_unsigned(255, b'x', Some(3), false)), "0ff");
    }

    #[test]
    fn floats() {
        assert_eq!(
            s(fmt_float(1.0, b'e', None, false, false, false)),
            "1.000000e+00"
        );
        assert_eq!(
            s(fmt_float(1.5, b'e', Some(0), false, false, false)),
            "2e+00"
        );
        assert_eq!(
            s(fmt_float(1.0, b'e', Some(0), false, false, true)),
            "1.e+00"
        );
        assert_eq!(s(fmt_float(1.0, b'g', None, false, false, false)), "1");
        assert_eq!(s(fmt_float(1e20, b'g', None, false, false, false)), "1e+20");
        assert_eq!(
            s(fmt_float(0.0001, b'g', None, false, false, false)),
            "0.0001"
        );
        assert_eq!(s(fmt_float(1.0, b'g', None, false, false, true)), "1.00000");
        assert_eq!(
            s(fmt_float(1234.5678, b'g', Some(3), false, false, false)),
            "1.23e+03"
        );
        assert_eq!(
            s(fmt_float(0.1, b'g', Some(10), false, false, false)),
            "0.1"
        );
        assert_eq!(
            s(fmt_float(100000.0, b'g', None, false, false, false)),
            "100000"
        );
        assert_eq!(
            s(fmt_float(1000000.0, b'g', None, false, false, false)),
            "1e+06"
        );
        assert_eq!(s(fmt_float(1e-5, b'g', None, false, false, false)), "1e-05");
        assert_eq!(
            s(fmt_float(15.0, b'g', Some(0), false, false, false)),
            "2e+01"
        );
        assert_eq!(
            s(fmt_float(15.0, b'g', Some(0), false, false, true)),
            "2.e+01"
        );
        assert_eq!(s(fmt_float(-0.0, b'g', None, false, false, false)), "-0");
        assert_eq!(s(fmt_float(0.5, b'f', Some(0), false, false, false)), "0");
        assert_eq!(s(fmt_float(2.5, b'f', Some(0), false, false, false)), "2");
        assert_eq!(s(fmt_float(-0.5, b'f', Some(0), false, false, false)), "-0");
        assert_eq!(
            s(fmt_float(f64::NAN, b'f', None, false, false, false)),
            "nan"
        );
        assert_eq!(
            s(fmt_float(-f64::NAN, b'f', None, false, false, false)),
            "nan"
        );
        assert_eq!(
            s(fmt_float(f64::NAN, b'e', None, true, false, false)),
            "nan"
        );
        assert_eq!(
            s(fmt_float(f64::INFINITY, b'e', None, true, false, false)),
            "+inf"
        );
        assert_eq!(
            s(fmt_float(
                f64::NEG_INFINITY,
                b'g',
                None,
                false,
                false,
                false
            )),
            "-inf"
        );
        assert_eq!(
            s(fmt_float(1e20, b'f', Some(1), false, false, false)),
            "100000000000000000000.0"
        );
    }
}
