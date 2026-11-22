//! C: src/floatfns.c — floating-point primitives and the rounding
//! functions (`floor`, `ceiling`, `round`, `truncate` with their
//! float variants and exact two-argument division).
//!
//! The libm functions (`sin`, `exp`, `pow`, ...) come from Rust's std,
//! which calls the platform libm — the same library the oracle Emacs
//! links against on this machine.

use lisp_core::*;
use num_traits::{FromPrimitive, Signed, Zero};

use crate::interp::{EvalResult, Interp, Unwind};

/// C: `DBL_MANT_DIG`.
const DBL_MANT_DIG: i32 = 53;
/// C: `DBL_MIN_EXP`.
const DBL_MIN_EXP: i32 = -1021;

impl Interp {
    /// C: `CHECK_FLOAT`.
    fn check_float(&mut self, x: LispObject) -> Result<f64, Unwind> {
        if x.is_float() {
            Ok(self.heap.float_value(x))
        } else {
            Err(self.wrong_type_argument(Qfloatp, x))
        }
    }

    /// C: `extract_float` — a number as double (`CHECK_NUMBER` first).
    fn extract_float(&mut self, num: LispObject) -> Result<f64, Unwind> {
        self.check_number(num)?;
        Ok(self.xfloatint(num))
    }

    /// C: `rounding_driver`, src/floatfns.c.
    fn rounding_driver(
        &mut self,
        n: LispObject,
        d: LispObject,
        double_round: fn(f64) -> f64,
        int_divide: fn(&BigInt, &BigInt) -> BigInt,
        fixnum_divide: fn(i64, i64) -> i64,
    ) -> EvalResult {
        self.check_number(n)?;
        if d.is_nil() {
            if n.is_float() {
                let f = self.heap.float_value(n);
                return self.double_to_integer(double_round(f));
            }
            return Ok(n);
        }
        self.check_number(d)?;

        let mut dscale = 0i32;
        if let Some(dv) = d.as_fixnum() {
            if dv == 0 {
                return Err(self.xsignal0(Qarith_error));
            }
            // Divide fixnum by fixnum specially, for speed.
            if let Some(nv) = n.as_fixnum() {
                return self.make_int(fixnum_divide(nv, dv) as i128);
            }
        } else if d.is_float() {
            let f = self.heap.float_value(d);
            if f == 0.0 {
                return Err(self.xsignal0(Qarith_error));
            }
            dscale = double_integer_scale(f);
        }
        let nscale = if n.is_float() {
            double_integer_scale(self.heap.float_value(n))
        } else {
            0
        };

        // If the numerator is finite and the denominator infinite, the
        // quotient is zero and there is no need to try the impossible
        // task of rescaling the denominator.
        if dscale == DBL_MANT_DIG - DBL_MIN_EXP + 1 && nscale < dscale {
            return Ok(LispObject::from_fixnum(0));
        }

        let nz = self.rescale_for_division(n, nscale, dscale)?;
        let dz = self.rescale_for_division(d, dscale, nscale)?;
        let q = int_divide(&nz, &dz);
        self.make_integer(q)
    }

    /// C: `rescale_for_division`.
    fn rescale_for_division(
        &mut self,
        n: LispObject,
        nscale: i32,
        dscale: i32,
    ) -> Result<BigInt, Unwind> {
        let mut t = if n.is_float() {
            if DBL_MANT_DIG - DBL_MIN_EXP < nscale {
                return Err(self.overflow_error());
            }
            let f = scalbn(self.heap.float_value(n), nscale);
            // scalbn (f, nscale) is an integer by construction.
            BigInt::from_f64(f).expect("scaled double is integral")
        } else {
            self.integer_value(n)
        };
        if nscale < dscale {
            t <<= (dscale - nscale) as usize;
        }
        Ok(t)
    }
}

/// C: `double_integer_scale` — the E such that D * 2**E is an integer
/// with D's precision; sentinel values for zero/tiny, inf, NaN.
fn double_integer_scale(d: f64) -> i32 {
    if d.is_nan() {
        return DBL_MANT_DIG - DBL_MIN_EXP + 2;
    }
    if d.is_infinite() {
        return DBL_MANT_DIG - DBL_MIN_EXP + 1;
    }
    match ilogb(d) {
        Some(exponent) if DBL_MIN_EXP - 1 <= exponent => DBL_MANT_DIG - 1 - exponent,
        _ => DBL_MANT_DIG - DBL_MIN_EXP,
    }
}

/// C: `ilogb` for finite D: the unbiased exponent (floor of log2 |d|),
/// including subnormals; `None` for zero.
fn ilogb(d: f64) -> Option<i32> {
    if d == 0.0 {
        return None;
    }
    let bits = d.to_bits();
    let exp = ((bits >> 52) & 0x7ff) as i32;
    if exp == 0 {
        // Subnormal: value = mantissa * 2^-1074.
        let mantissa = bits & ((1u64 << 52) - 1);
        let top = 63 - mantissa.leading_zeros() as i32; // position of the top bit
        Some(top - 1074)
    } else {
        Some(exp - 1023)
    }
}

/// C: `scalbn` — D * 2**E with the result rounded only if it leaves
/// the normal range.
fn scalbn(d: f64, e: i32) -> f64 {
    let mut d = d;
    let mut e = e;
    // Multiply by powers of two in chunks that are themselves exact.
    while e > 1023 {
        d *= f64::from_bits(0x7FE0_0000_0000_0000); // 2^1023
        e -= 1023;
    }
    while e < -1022 {
        d *= f64::from_bits(0x0010_0000_0000_0000); // 2^-1022
        e += 1022;
    }
    d * f64::from_bits(((e + 1023) as u64) << 52)
}

/// C: `frexp`.
fn frexp(f: f64) -> (f64, i32) {
    if f == 0.0 || !f.is_finite() {
        return (f, 0);
    }
    let e = ilogb(f).unwrap() + 1;
    (scalbn(f, -e), e)
}

/// C: `emacs_rint` — round half to even.
fn emacs_rint(d: f64) -> f64 {
    d.round_ties_even()
}

fn identity(d: f64) -> f64 {
    d
}

// Fixnum division helpers. C: ceiling2 / floor2 / truncate2 / round2.
fn ceiling2(n: i64, d: i64) -> i64 {
    n / d + ((n % d != 0) & ((n < 0) == (d < 0))) as i64
}
fn floor2(n: i64, d: i64) -> i64 {
    n / d - ((n % d != 0) & ((n < 0) != (d < 0))) as i64
}
fn truncate2(n: i64, d: i64) -> i64 {
    n / d
}
fn round2(n: i64, d: i64) -> i64 {
    // The C language's division operator gives us the remainder R
    // corresponding to truncated division, but we want the remainder R1
    // on the other side of 0 if R1 is closer to 0 than R is; because we
    // want to round to even, we also want R1 if R and R1 are the same
    // distance from 0 and if the truncated quotient is odd.
    let mut q = n / d;
    let r = n % d;
    let neg_d = d < 0;
    let neg_r = r < 0;
    let abs_r = r.abs();
    let abs_r1 = d.abs() - abs_r;
    if abs_r1 < abs_r + (q & 1) {
        q += if neg_d == neg_r { 1 } else { -1 };
    }
    q
}

// Bignum division helpers. C: mpz_cdiv_q / mpz_fdiv_q / mpz_tdiv_q /
// rounddiv_q.
fn tdiv_q(n: &BigInt, d: &BigInt) -> BigInt {
    n / d
}
fn fdiv_q(n: &BigInt, d: &BigInt) -> BigInt {
    let q = n / d;
    let r = n % d;
    if !r.is_zero() && (r.is_negative() != d.is_negative()) {
        q - 1
    } else {
        q
    }
}
fn cdiv_q(n: &BigInt, d: &BigInt) -> BigInt {
    let q = n / d;
    let r = n % d;
    if !r.is_zero() && (r.is_negative() == d.is_negative()) {
        q + 1
    } else {
        q
    }
}
fn rounddiv_q(n: &BigInt, d: &BigInt) -> BigInt {
    // Mimic the source code of round2, using BigInt instead of EMACS_INT.
    let mut q = n / d;
    let r = n % d;
    let neg_d = d.is_negative();
    let neg_r = r.is_negative();
    let abs_r = r.abs();
    let abs_r1 = d.abs() - &abs_r;
    let odd = q.bit(0);
    // C: if (mpz_cmp (abs_r1, abs_r) < (mpz_odd_p (q) != 0))
    let cmp = match abs_r1.cmp(&abs_r) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    };
    if cmp < odd as i32 {
        if neg_d == neg_r {
            q += 1;
        } else {
            q -= 1;
        }
    }
    q
}

crate::defsubr! {
    S_ACOS = "acos", min 1;
    fn f_acos(it, arg) -> EvalResult {
        let d = it.extract_float(arg)?;
        Ok(it.heap.make_float(d.acos()))
    }
}
crate::defsubr! {
    S_ASIN = "asin", min 1;
    fn f_asin(it, arg) -> EvalResult {
        let d = it.extract_float(arg)?;
        Ok(it.heap.make_float(d.asin()))
    }
}
crate::defsubr! {
    S_ATAN = "atan", min 1;
    fn f_atan(it, y, x) -> EvalResult {
        let d = it.extract_float(y)?;
        let r = if x.is_nil() {
            d.atan()
        } else {
            let d2 = it.extract_float(x)?;
            d.atan2(d2)
        };
        Ok(it.heap.make_float(r))
    }
}
crate::defsubr! {
    S_COS = "cos", min 1;
    fn f_cos(it, arg) -> EvalResult {
        let d = it.extract_float(arg)?;
        Ok(it.heap.make_float(d.cos()))
    }
}
crate::defsubr! {
    S_SIN = "sin", min 1;
    fn f_sin(it, arg) -> EvalResult {
        let d = it.extract_float(arg)?;
        Ok(it.heap.make_float(d.sin()))
    }
}
crate::defsubr! {
    S_TAN = "tan", min 1;
    fn f_tan(it, arg) -> EvalResult {
        let d = it.extract_float(arg)?;
        Ok(it.heap.make_float(d.tan()))
    }
}
crate::defsubr! {
    S_ISNAN = "isnan", min 1;
    fn f_isnan(it, x) -> EvalResult {
        let d = it.check_float(x)?;
        Ok(if d.is_nan() { Qt } else { Qnil })
    }
}
crate::defsubr! {
    S_COPYSIGN = "copysign", min 2;
    fn f_copysign(it, x1, x2) -> EvalResult {
        let f1 = it.check_float(x1)?;
        let f2 = it.check_float(x2)?;
        // Use signbit instead of copysign, to avoid calling make_float when
        // the result is X1.
        if f1.is_sign_negative() != f2.is_sign_negative() {
            Ok(it.heap.make_float(-f1))
        } else {
            Ok(x1)
        }
    }
}
crate::defsubr! {
    S_FREXP = "frexp", min 1;
    fn f_frexp(it, x) -> EvalResult {
        let f = it.extract_float(x)?;
        let (sgnfcand, exponent) = frexp(f);
        let s = it.heap.make_float(sgnfcand);
        Ok(it.heap.cons(s, LispObject::from_fixnum(exponent as i64)))
    }
}
crate::defsubr! {
    S_LDEXP = "ldexp", min 2;
    fn f_ldexp(it, sgnfcand, exponent) -> EvalResult {
        let e = it.check_fixnum(exponent)?;
        let e = e.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        let f = it.extract_float(sgnfcand)?;
        Ok(it.heap.make_float(scalbn(f, e)))
    }
}
crate::defsubr! {
    S_EXP = "exp", min 1;
    fn f_exp(it, arg) -> EvalResult {
        let d = it.extract_float(arg)?;
        Ok(it.heap.make_float(d.exp()))
    }
}
crate::defsubr! {
    /// C: `Fexpt`.
    S_EXPT = "expt", min 2;
    fn f_expt(it, arg1, arg2) -> EvalResult {
        it.check_number(arg1)?;
        it.check_number(arg2)?;
        // Common Lisp spec: don't promote if both are integers, and if the
        // result is not fractional.
        let natnum2 = match arg2.as_fixnum() {
            Some(n) => n >= 0,
            None => it.heap.bignum(arg2).is_some_and(|b| !b.is_negative()),
        };
        if it.integerp(arg1) && natnum2 {
            return it.expt_integer(arg1, arg2);
        }
        let (x, y) = (it.xfloatint(arg1), it.xfloatint(arg2));
        Ok(it.heap.make_float(x.powf(y)))
    }
}
crate::defsubr! {
    S_LOG = "log", min 1;
    fn f_log(it, arg, base) -> EvalResult {
        let d = it.extract_float(arg)?;
        let r = if base.is_nil() {
            d.ln()
        } else {
            let b = it.extract_float(base)?;
            if b == 10.0 {
                d.log10()
            } else if b == 2.0 {
                d.log2()
            } else {
                d.ln() / b.ln()
            }
        };
        Ok(it.heap.make_float(r))
    }
}
crate::defsubr! {
    S_SQRT = "sqrt", min 1;
    fn f_sqrt(it, arg) -> EvalResult {
        let d = it.extract_float(arg)?;
        Ok(it.heap.make_float(d.sqrt()))
    }
}
crate::defsubr! {
    /// C: `Fabs`.
    S_ABS = "abs", min 1;
    fn f_abs(it, arg) -> EvalResult {
        it.check_number(arg)?;
        if let Some(n) = arg.as_fixnum() {
            if n < 0 {
                return it.make_int(-(n as i128));
            }
            return Ok(arg);
        }
        if arg.is_float() {
            let f = it.heap.float_value(arg);
            if f.is_sign_negative() {
                return Ok(it.heap.make_float(-f));
            }
            return Ok(arg);
        }
        let b = it.integer_value(arg);
        if b.is_negative() {
            return it.make_integer(-b);
        }
        Ok(arg)
    }
}
crate::defsubr! {
    /// C: `Ffloat`.
    S_FLOAT = "float", min 1;
    fn f_float(it, arg) -> EvalResult {
        it.check_number(arg)?;
        if arg.is_float() {
            return Ok(arg);
        }
        let f = it.xfloatint(arg);
        Ok(it.heap.make_float(f))
    }
}
crate::defsubr! {
    /// C: `Flogb`.
    S_LOGB = "logb", min 1;
    fn f_logb(it, arg) -> EvalResult {
        it.check_number(arg)?;
        let value: i64;
        if arg.is_float() {
            let f = it.heap.float_value(arg);
            if f == 0.0 {
                return Ok(it.heap.make_float(f64::NEG_INFINITY));
            }
            if !f.is_finite() {
                return if f < 0.0 {
                    Ok(it.heap.make_float(-f))
                } else {
                    Ok(arg)
                };
            }
            let (_, e) = frexp(f);
            value = (e - 1) as i64;
        } else if let Some(i) = arg.as_fixnum() {
            if i == 0 {
                return Ok(it.heap.make_float(f64::NEG_INFINITY));
            }
            // C: elogb (eabs (i)) — floor (log2 |i|).
            value = 63 - i.unsigned_abs().leading_zeros() as i64;
        } else {
            value = it.integer_value(arg).bits() as i64 - 1;
        }
        Ok(LispObject::from_fixnum(value))
    }
}
crate::defsubr! {
    S_CEILING = "ceiling", min 1;
    fn f_ceiling(it, arg, divisor) -> EvalResult {
        it.rounding_driver(arg, divisor, f64::ceil, cdiv_q, ceiling2)
    }
}
crate::defsubr! {
    S_FLOOR = "floor", min 1;
    fn f_floor(it, arg, divisor) -> EvalResult {
        it.rounding_driver(arg, divisor, f64::floor, fdiv_q, floor2)
    }
}
crate::defsubr! {
    S_ROUND = "round", min 1;
    fn f_round(it, arg, divisor) -> EvalResult {
        it.rounding_driver(arg, divisor, emacs_rint, rounddiv_q, round2)
    }
}
crate::defsubr! {
    S_TRUNCATE = "truncate", min 1;
    fn f_truncate(it, arg, divisor) -> EvalResult {
        it.rounding_driver(arg, divisor, identity, tdiv_q, truncate2)
    }
}
crate::defsubr! {
    S_FCEILING = "fceiling", min 1;
    fn f_fceiling(it, arg) -> EvalResult {
        let d = it.check_float(arg)?;
        Ok(it.heap.make_float(d.ceil()))
    }
}
crate::defsubr! {
    S_FFLOOR = "ffloor", min 1;
    fn f_ffloor(it, arg) -> EvalResult {
        let d = it.check_float(arg)?;
        Ok(it.heap.make_float(d.floor()))
    }
}
crate::defsubr! {
    S_FROUND = "fround", min 1;
    fn f_fround(it, arg) -> EvalResult {
        let d = it.check_float(arg)?;
        Ok(it.heap.make_float(emacs_rint(d)))
    }
}
crate::defsubr! {
    S_FTRUNCATE = "ftruncate", min 1;
    fn f_ftruncate(it, arg) -> EvalResult {
        let d = it.check_float(arg)?;
        Ok(it.heap.make_float(d.trunc()))
    }
}

/// C: `syms_of_floatfns`.
pub fn syms_of_floatfns(it: &mut Interp) {
    it.register_subrs(&[
        S_ACOS,
        S_ASIN,
        S_ATAN,
        S_COS,
        S_SIN,
        S_TAN,
        S_ISNAN,
        S_COPYSIGN,
        S_FREXP,
        S_LDEXP,
        S_FCEILING,
        S_FFLOOR,
        S_FROUND,
        S_FTRUNCATE,
        S_EXP,
        S_EXPT,
        S_LOG,
        S_SQRT,
        S_ABS,
        S_FLOAT,
        S_LOGB,
        S_CEILING,
        S_FLOOR,
        S_ROUND,
        S_TRUNCATE,
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ilogb_matches_exponents() {
        assert_eq!(ilogb(1.0), Some(0));
        assert_eq!(ilogb(0.5), Some(-1));
        assert_eq!(ilogb(1024.0), Some(10));
        assert_eq!(ilogb(-3.0), Some(1));
        assert_eq!(ilogb(f64::MIN_POSITIVE), Some(-1022));
        assert_eq!(ilogb(5e-324), Some(-1074));
        assert_eq!(ilogb(0.0), None);
    }

    #[test]
    fn frexp_and_scalbn_round_trip() {
        for &f in &[1.0, 0.1, -123.456, 1e300, 5e-324, 3.0] {
            let (m, e) = frexp(f);
            assert!((0.5..1.0).contains(&m.abs()), "{f}: m={m}");
            assert_eq!(scalbn(m, e), f);
        }
        assert_eq!(scalbn(1.0, -1074), 5e-324);
        assert_eq!(scalbn(1.0, 1023), f64::from_bits(0x7FE0_0000_0000_0000));
    }

    #[test]
    fn round2_is_half_even() {
        assert_eq!(round2(5, 2), 2);
        assert_eq!(round2(7, 2), 4);
        assert_eq!(round2(-5, 2), -2);
        assert_eq!(round2(-7, 2), -4);
        assert_eq!(round2(5, -2), -2);
        assert_eq!(floor2(-7, 2), -4);
        assert_eq!(ceiling2(-7, 2), -3);
        assert_eq!(ceiling2(7, 2), 4);
    }
}
