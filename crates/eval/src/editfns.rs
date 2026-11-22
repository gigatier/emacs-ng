//! C: src/editfns.c — `format` / `format-message` (`styled_format`),
//! `message` (batch mode: stderr), `propertize`, `char-to-string`,
//! `byte-to-string`, `string-to-char`, `ngettext`, `char-equal` — plus
//! doc.c's `text-quoting-style`. The buffer-position functions of
//! editfns.c arrive with Phase 3.

use lisp_core::character::{
    ascii_char_p, byte8_to_char, char_byte8_p, char_string, str_as_unibyte, string_char_and_length,
};
use lisp_core::*;

use crate::interp::{EvalResult, Interp, Unwind};
use crate::printf::{fmt_float, fmt_signed, fmt_unsigned};

/// C: `USEFUL_PRECISION_MAX` = `1 - LDBL_MIN_EXP`. On this platform
/// `long double` is `double`, so `LDBL_MIN_EXP` is -1021.
const USEFUL_PRECISION_MAX: usize = 1022;

/// C: `uLSQM` / `uRSQM` — U+2018 and U+2019 in UTF-8.
const U_LSQM: &[u8] = "\u{2018}".as_bytes();
const U_RSQM: &[u8] = "\u{2019}".as_bytes();

/// C: `struct info` of `styled_format` — what is recorded per format spec.
#[derive(Clone, Copy)]
struct Spec {
    /// The corresponding argument, converted to string if conversion was
    /// needed.
    argument: LispObject,
    /// The start and end char positions in the output string.
    start: usize,
    end: usize,
    /// The start byte position of the spec in the format string.
    fbeg: usize,
    /// Whether the argument is a string with intervals.
    intervals: bool,
}

/// C: `str2num` — the ASCII decimal prefix of BYTES at POS; returns the
/// number (saturating) and the index after it.
fn str2num(bytes: &[u8], pos: usize) -> (usize, usize) {
    let mut n: usize = 0;
    let mut i = pos;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        n = n
            .saturating_mul(10)
            .saturating_add(usize::from(bytes[i] - b'0'));
        i += 1;
    }
    (n, i)
}

/// C: `CHAR_HEAD_P`.
fn char_head_p(byte: u8) -> bool {
    byte & 0xC0 != 0x80
}

/// C: `CHARACTER_WIDTH` / `char_width` with the default buffer settings
/// (`tab-width` 8, `ctl-arrow` t) and no display table. Non-ASCII widths
/// come from `char-width-table` in C (characters.el); until that table
/// exists (Phase 3), C1 controls and raw bytes are 4 columns (as the
/// oracle shows) and every other non-ASCII character is 1.
fn char_width(c: u32) -> usize {
    if (0x20..0x7f).contains(&c) {
        1
    } else if c == u32::from(b'\t') {
        8
    } else if c == u32::from(b'\n') {
        0
    } else if c < 0x80 {
        2
    } else if (0x80..0xA0).contains(&c) || char_byte8_p(c) {
        4
    } else {
        1
    }
}

impl Interp {
    /// C: `Ftext_quoting_style` (src/doc.c): the effective style, never
    /// nil. `default_to_grave_quoting_style` consults
    /// `internal--text-quoting-flag` and the standard display table.
    pub fn text_quoting_style(&self) -> LispObject {
        let v = self.var(Qtext_quoting_style);
        let grave_default = {
            if self.var(Qinternal__text_quoting_flag).is_nil() {
                true
            } else {
                // C: DISP_TABLE_P (Vstandard_display_table) — no display
                // tables yet, so curved quotes are presumed displayable.
                false
            }
        };
        if (v.is_nil() && grave_default) || v == Qgrave {
            Qgrave
        } else if v == Qstraight {
            Qstraight
        } else {
            Qcurve
        }
    }

    /// C: `lisp_string_width (string, 0, SCHARS, precision, &nchars,
    /// &nbytes, false)` — the display width of STRING, stopping before
    /// the character that would exceed PRECISION (> 0). Returns (width,
    /// chars, bytes) of the measured prefix.
    fn lisp_string_width(
        &self,
        string: LispObject,
        precision: Option<usize>,
    ) -> (usize, usize, usize) {
        let s = self.heap.string(string);
        let multibyte = s.nchars() < s.nbytes();
        let bytes = s.bytes();
        let (mut width, mut i, mut i_byte) = (0usize, 0usize, 0usize);
        while i_byte < bytes.len() {
            let (c, blen) = if multibyte {
                string_char_and_length(&bytes[i_byte..])
            } else {
                (u32::from(bytes[i_byte]), 1)
            };
            let thiswidth = char_width(c);
            if let Some(p) = precision
                && p > 0
                && p - width < thiswidth
            {
                return (width, i, i_byte);
            }
            width += thiswidth;
            i += 1;
            i_byte += blen;
        }
        (width, i, i_byte)
    }

    /// C: `Fchar_to_string` — `make_string_from_bytes (str, 1, len)`:
    /// unibyte iff the character is ASCII.
    pub fn char_to_string(&mut self, character: LispObject) -> EvalResult {
        let c = self.check_character(character)?;
        let mut bytes = Vec::new();
        char_string(c, &mut bytes);
        if bytes.len() == 1 {
            Ok(self.heap.make_unibyte_string(&bytes))
        } else {
            Ok(self.heap.make_multibyte_string(bytes, 1))
        }
    }

    /// C: `styled_format`, src/editfns.c — `format-message` if MESSAGE,
    /// else `format`.
    pub fn styled_format(&mut self, args: &[LispObject], message: bool) -> EvalResult {
        self.check_string(args[0])?;
        let format_bytes: Vec<u8> = self.heap.string(args[0]).bytes().to_vec();
        let multibyte_format = self.heap.string(args[0]).is_multibyte();
        let formatlen = format_bytes.len();
        let fmt_props = !self.heap.string(args[0]).intervals().is_empty();
        let nargs = args.len();

        // True if the output should be a multibyte string, which is true
        // if any of the inputs is one.
        let mut multibyte = multibyte_format;
        for &a in &args[1..] {
            if a.is_string() && self.heap.string(a).is_multibyte() {
                multibyte = true;
            }
        }
        let quoting_style = if message {
            self.text_quoting_style()
        } else {
            Qnil
        };
        let binary_as_unsigned = !self.var(Qbinary_as_unsigned).is_nil();

        // The per-spec records survive a retry (`spec->argument` caches
        // the converted argument so prin1 is not run twice).
        let mut specs: Vec<Spec> = Vec::new();
        let mut nspec = 0usize;

        // If we start out planning a unibyte result, then discover it has
        // to be multibyte, we jump back to retry.
        'retry: loop {
            let mut buf: Vec<u8> = Vec::with_capacity(formatlen + 32);
            let mut nchars = 0usize;
            // discarded[I] is 1 if byte I of the format string was not
            // copied into the output. It is 2 if byte I was not the first
            // byte of its character.
            let mut discarded = vec![0u8; formatlen];
            let mut arg_intervals = false;
            // True if a string needs to be allocated to hold the result.
            let mut new_result = false;
            // N is the argument index, ISPEC is the specification index.
            let mut n: i64 = 0;
            let mut ispec = 0usize;
            let mut format = 0usize;

            while format != formatlen {
                let format0 = format;
                let format_char = format_bytes[format];
                format += 1;

                if format_char == b'%' {
                    // General format specifications look like
                    //   '%' [field-number] [flags] [field-width] [precision] format
                    if format < formatlen && format_bytes[format].is_ascii_digit() {
                        let (num, num_end) = str2num(&format_bytes, format);
                        if num_end < formatlen && format_bytes[num_end] == b'$' {
                            n = num as i64 - 1;
                            format = num_end + 1;
                        }
                    }
                    let mut minus_flag = false;
                    let mut plus_flag = false;
                    let mut space_flag = false;
                    let mut sharp_flag = false;
                    let mut zero_flag = false;
                    while format < formatlen {
                        match format_bytes[format] {
                            b'-' => minus_flag = true,
                            b'+' => plus_flag = true,
                            b' ' => space_flag = true,
                            b'#' => sharp_flag = true,
                            b'0' => zero_flag = true,
                            _ => break,
                        }
                        format += 1;
                    }
                    // Ignore flags when sprintf ignores them.
                    space_flag &= !plus_flag;
                    zero_flag &= !minus_flag;

                    let (field_width, mut num_end) = str2num(&format_bytes, format);
                    let precision_given = num_end < formatlen && format_bytes[num_end] == b'.';
                    let precision = if precision_given {
                        let (p, e) = str2num(&format_bytes, num_end + 1);
                        num_end = e;
                        p
                    } else {
                        usize::MAX
                    };
                    format = num_end;

                    if format == formatlen {
                        return Err(self.error("Format string ends in middle of format specifier"));
                    }
                    let mut conversion = format_bytes[format];
                    format += 1;
                    let disc_end = format - usize::from(conversion == b'%');
                    for d in &mut discarded[format0..disc_end] {
                        *d = 1;
                    }
                    if conversion == b'%' {
                        new_result = true;
                        // copy_char: the '%' itself.
                        buf.push(b'%');
                        nchars += 1;
                        continue;
                    }

                    n += 1;
                    if !(0 <= n && (n as usize) < nargs) {
                        return Err(self.error("Not enough arguments for format string"));
                    }
                    let n_idx = n as usize;
                    if nspec <= ispec {
                        specs.push(Spec {
                            argument: args[n_idx],
                            start: 0,
                            end: 0,
                            fbeg: format0,
                            intervals: false,
                        });
                        nspec = ispec + 1;
                    }
                    specs[ispec].fbeg = format0;
                    let spec_idx = ispec;
                    ispec += 1;
                    let mut arg = specs[spec_idx].argument;

                    // For 'S', prin1 the argument, and then treat like 's'.
                    // For 's', princ any argument that is not a string or
                    // symbol. But don't do this conversion twice, which
                    // might happen after retrying.
                    if conversion == b'S'
                        || (conversion == b's' && !arg.is_string() && !arg.is_symbol())
                    {
                        if arg == args[n_idx] {
                            // C: Fprin1_to_string — prints with the " prin1"
                            // buffer current.
                            let bytes = self.with_prin1_buffer(|it| {
                                let flags = it.print_flags();
                                if conversion == b'S' {
                                    reader::prin1_to_bytes(&it.heap, arg, &flags)
                                } else {
                                    reader::princ_to_bytes(&it.heap, arg, &flags)
                                }
                            });
                            arg = self.make_string_from_internal(&bytes);
                            specs[spec_idx].argument = arg;
                            if self.heap.string(arg).is_multibyte() && !multibyte {
                                multibyte = true;
                                continue 'retry;
                            }
                        }
                        conversion = b's';
                    } else if conversion == b'c' {
                        if let Some(c) = arg.as_fixnum()
                            && !(0..0x80).contains(&c)
                        {
                            if !multibyte {
                                multibyte = true;
                                continue 'retry;
                            }
                            arg = self.char_to_string(arg)?;
                            specs[spec_idx].argument = arg;
                        }
                        if arg != args[n_idx] {
                            conversion = b's';
                        }
                        zero_flag = false;
                    }

                    if arg.is_symbol() {
                        arg = self.heap.symbol(arg).name;
                        specs[spec_idx].argument = arg;
                        if self.heap.string(arg).is_multibyte() && !multibyte {
                            multibyte = true;
                            continue 'retry;
                        }
                    }

                    let float_conversion = matches!(conversion, b'e' | b'f' | b'g');

                    if conversion == b's' {
                        if format == formatlen && formatlen == 2 && !fmt_props {
                            return Ok(arg);
                        }
                        // handle case (precision[n] >= 0)
                        let prec: Option<usize> = if precision_given {
                            Some(precision)
                        } else {
                            None
                        };
                        // lisp_string_width ignores a precision of 0, but
                        // GNU libc functions print 0 characters when the
                        // precision is 0. Imitate libc behavior here.
                        let (width, nchars_string, nbytes) = if prec == Some(0) {
                            (0, 0, 0)
                        } else {
                            let (w, nch, nby) = self.lisp_string_width(arg, prec);
                            if prec.is_none() {
                                let s = self.heap.string(arg);
                                (w, s.nchars(), s.nbytes())
                            } else {
                                (w, nch, nby)
                            }
                        };
                        let padding = field_width.saturating_sub(width);
                        // If the format spec has properties, we should
                        // account for the padding on the left in the info[]
                        // array.
                        if fmt_props {
                            specs[spec_idx].start = nchars;
                        }
                        if !minus_flag {
                            buf.extend(std::iter::repeat_n(b' ', padding));
                            nchars += padding;
                        }
                        // If the properties will come from the argument, we
                        // don't extend them to the left due to padding.
                        if !fmt_props {
                            specs[spec_idx].start = nchars;
                        }
                        // C: copy_text (SDATA (arg), p, nbytes, STRING_MULTIBYTE (arg), multibyte).
                        let arg_multibyte = self.heap.string(arg).is_multibyte();
                        let src = &self.heap.string(arg).bytes()[..nbytes];
                        if arg_multibyte == multibyte {
                            buf.extend_from_slice(src);
                        } else if arg_multibyte {
                            // Multibyte to unibyte: non-ASCII keep their low 8 bits.
                            let mut i = 0;
                            while i < src.len() {
                                let (c, l) = string_char_and_length(&src[i..]);
                                buf.push(if ascii_char_p(c) {
                                    c as u8
                                } else {
                                    (c & 0xFF) as u8
                                });
                                i += l;
                            }
                        } else {
                            // Unibyte to multibyte: raw bytes become byte8 chars.
                            for &b in src {
                                if ascii_char_p(u32::from(b)) {
                                    buf.push(b);
                                } else {
                                    char_string(byte8_to_char(b), &mut buf);
                                }
                            }
                        }
                        nchars += nchars_string;
                        if minus_flag {
                            buf.extend(std::iter::repeat_n(b' ', padding));
                            nchars += padding;
                        }
                        specs[spec_idx].end = nchars;
                        // If this argument has text properties, record
                        // where in the result string it appears.
                        if !self.heap.string(arg).intervals().is_empty() {
                            specs[spec_idx].intervals = true;
                            arg_intervals = true;
                        }
                        new_result = true;
                    } else if !(matches!(conversion, b'c' | b'd' | b'i' | b'o' | b'x' | b'X')
                        || float_conversion)
                    {
                        let p = format - 1;
                        if multibyte_format {
                            let (c, _) = string_char_and_length(&format_bytes[p..]);
                            let mut cb = Vec::new();
                            char_string(c, &mut cb);
                            let cs = String::from_utf8_lossy(&cb).into_owned();
                            let shown = format!("%{cs}");
                            return Err(self.error_fmt("Invalid format operation %s", &[&shown]));
                        }
                        let byte = format_bytes[p];
                        if byte <= 127 {
                            let shown = format!("%{}", byte as char);
                            return Err(self.error_fmt("Invalid format operation %s", &[&shown]));
                        }
                        let shown = format!("#o{byte:03o}");
                        return Err(self.error_fmt("Invalid format operation char %s", &[&shown]));
                    } else if !(arg.is_fixnum()
                        || ((self.heap.bignum(arg).is_some() || arg.is_float())
                            && conversion != b'c'))
                    {
                        return Err(self.error("Format specifier doesn't match argument type"));
                    } else {
                        // Avoid undefined behavior in underlying sprintf.
                        if conversion == b'd' || conversion == b'i' {
                            sharp_flag = false;
                        }
                        // C: zero_flag &= ! precision_given for integer
                        // conversions (and %c has it cleared above).
                        if !(float_conversion || conversion == b'c') {
                            zero_flag &= !precision_given;
                        }
                        let prec: Option<usize> = if precision_given {
                            Some(precision.min(USEFUL_PRECISION_MAX))
                        } else {
                            None
                        };
                        // The C `prec` after the conversion-specific
                        // adjustments: -1 when no precision applies.
                        let mut prec_used: i64 = prec.map_or(-1, |p| p as i64);
                        // Characters to be inserted after spaces and before
                        // leading zeros. This can occur with bignums, since
                        // bignum_to_string does only leading '-'.
                        let mut prefix: Vec<u8> = Vec::new();
                        let mut p: Vec<u8>;

                        // Format a bignum (also reached from the %o/%x float case).
                        let bignum_arg = |it: &mut Interp,
                                          arg: LispObject,
                                          prefix: &mut Vec<u8>,
                                          prec_used: &mut i64|
                         -> Vec<u8> {
                            let base = match conversion {
                                b'd' | b'i' => 10,
                                b'o' => 8,
                                _ => 16,
                            };
                            let b = it.integer_value(arg);
                            let mut s = b.to_str_radix(base);
                            if conversion == b'X' {
                                s = s.to_uppercase();
                            }
                            let out = s.into_bytes();
                            let negative = out.first() == Some(&b'-');
                            *prec_used = (if precision_given {
                                precision
                            } else {
                                usize::MAX
                            })
                            .min(out.len()) as i64;
                            if (plus_flag || space_flag) && !negative {
                                prefix.push(if plus_flag { b'+' } else { b' ' });
                            }
                            if sharp_flag && base == 16 {
                                prefix.push(b'0');
                                prefix.push(conversion);
                            }
                            out
                        };

                        if float_conversion {
                            // Format as a double. (On this platform long
                            // double is double, so integers go through
                            // bignum_to_double / (double) XFIXNUM.)
                            let darg = if arg.is_float() {
                                self.heap.float_value(arg)
                            } else if let Some(i) = arg.as_fixnum() {
                                i as f64
                            } else {
                                self.bignum_to_double(arg)
                            };
                            p = fmt_float(
                                darg, conversion, prec, plus_flag, space_flag, sharp_flag,
                            );
                        } else if conversion == b'c' {
                            // Don't use sprintf here, as it might mishandle prec.
                            p = if prec_used == 0 {
                                Vec::new()
                            } else {
                                vec![arg.xfixnum() as u8]
                            };
                        } else if self.heap.bignum(arg).is_some() {
                            p = bignum_arg(self, arg, &mut prefix, &mut prec_used);
                        } else if conversion == b'd' || conversion == b'i' {
                            if let Some(x) = arg.as_fixnum() {
                                p = fmt_signed(i128::from(x), prec, plus_flag, space_flag);
                            } else {
                                // Truncate and then convert -0 to 0, to be
                                // more consistent with %x etc.; see Bug#31938.
                                let mut x = self.heap.float_value(arg).trunc();
                                if x == 0.0 {
                                    x = 0.0;
                                }
                                p = fmt_float(x, b'f', Some(0), plus_flag, space_flag, false);
                                let signedp = usize::from(!p[0].is_ascii_digit());
                                prec_used = (if precision_given {
                                    precision
                                } else {
                                    usize::MAX
                                })
                                .min(p.len() - signedp)
                                    as i64;
                            }
                        } else {
                            // %o, %x, %X.
                            let mut as_bignum: Option<LispObject> = None;
                            let mut fixed: (u128, bool) = (0, false);
                            if let Some(i) = arg.as_fixnum() {
                                fixed = if binary_as_unsigned {
                                    (u128::from(arg.xufixnum()), false)
                                } else {
                                    (u128::from(i.unsigned_abs()), i < 0)
                                };
                            } else {
                                let d = self.heap.float_value(arg);
                                let abs_d = d.abs();
                                if abs_d < 18446744073709551616.0 {
                                    fixed = (abs_d as u128, d <= -1.0);
                                } else {
                                    // C: arg = double_to_integer (d); goto bignum_arg.
                                    as_bignum = Some(self.double_to_integer(d)?);
                                }
                            }
                            if let Some(big) = as_bignum {
                                p = bignum_arg(self, big, &mut prefix, &mut prec_used);
                            } else {
                                let (x, negative) = fixed;
                                let signedp = negative || plus_flag || space_flag;
                                p = Vec::new();
                                if signedp {
                                    p.push(if negative {
                                        b'-'
                                    } else if plus_flag {
                                        b'+'
                                    } else {
                                        b' '
                                    });
                                }
                                p.extend(fmt_unsigned(x, conversion, prec, sharp_flag));
                            }
                        }

                        let out = self.assemble_number(
                            &mut buf,
                            &mut nchars,
                            p,
                            prefix,
                            conversion,
                            float_conversion,
                            precision_given,
                            precision,
                            prec_used,
                            field_width,
                            minus_flag,
                            zero_flag,
                            sharp_flag,
                        );
                        specs[spec_idx].start = out.0;
                        specs[spec_idx].end = out.1;
                        new_result = true;
                    }
                } else if (format_char == b'`' || format_char == b'\'') && quoting_style == Qcurve {
                    if !multibyte {
                        multibyte = true;
                        continue 'retry;
                    }
                    buf.extend_from_slice(if format_char == b'`' { U_LSQM } else { U_RSQM });
                    nchars += 1;
                    new_result = true;
                } else if format_char == b'`' && quoting_style == Qstraight {
                    buf.push(b'\'');
                    nchars += 1;
                    new_result = true;
                } else if multibyte_format {
                    // Copy a whole multibyte character.
                    while format < formatlen && !char_head_p(format_bytes[format]) {
                        format += 1;
                    }
                    buf.extend_from_slice(&format_bytes[format0..format]);
                    for d in &mut discarded[format0 + 1..format] {
                        *d = 2;
                    }
                    nchars += 1;
                } else if multibyte && !ascii_char_p(u32::from(format_char)) {
                    char_string(byte8_to_char(format_char), &mut buf);
                    nchars += 1;
                    new_result = true;
                } else {
                    buf.push(format_char);
                    nchars += 1;
                }
            }

            if !new_result {
                return Ok(args[0]);
            }
            let val = if multibyte {
                self.heap.make_multibyte_string(buf, nchars)
            } else {
                self.heap.make_unibyte_string(&buf)
            };

            // If the format string has text properties, or any of the
            // string arguments has text properties, set up text
            // properties of the result string.
            if fmt_props || arg_intervals {
                let len = self.heap.string(args[0]).nchars();
                let mut props = self.heap.text_property_list(args[0], 0, len);
                if !props.is_empty() {
                    // Adjust the bounds of each text property to the proper
                    // start and end in the output string.
                    let (mut bytepos, mut position, mut translated, mut fieldn) =
                        (0usize, 0usize, 0usize, 0usize);
                    let mut advance = |pos: usize| {
                        while position < pos {
                            if discarded[bytepos] == 0 {
                                position += 1;
                                translated += 1;
                            } else if discarded[bytepos] == 1 {
                                position += 1;
                                if fieldn < nspec
                                    && bytepos >= specs[fieldn].fbeg
                                    && translated == specs[fieldn].start
                                {
                                    translated += specs[fieldn].end - specs[fieldn].start;
                                    fieldn += 1;
                                }
                            }
                            bytepos += 1;
                        }
                        translated
                    };
                    for item in props.iter_mut() {
                        item.0 = advance(item.0);
                        item.1 = advance(item.1);
                    }
                    self.add_text_properties_from_list(val, &props, 0)?;
                }
                // Add text properties from arguments.
                if arg_intervals {
                    let with_props: Vec<(LispObject, usize, usize)> = specs[..nspec]
                        .iter()
                        .filter(|sp| sp.intervals)
                        .map(|sp| (sp.argument, sp.start, sp.end))
                        .collect();
                    for (arg, start, end) in with_props {
                        let len = self.heap.string(arg).nchars();
                        let new_len = end - start;
                        let mut props = self.heap.text_property_list(arg, 0, len);
                        extend_property_ranges(&mut props, len, new_len);
                        self.add_text_properties_from_list(val, &props, start)?;
                    }
                }
            }
            return Ok(val);
        }
    }

    /// The output assembly of a numeric conversion in `styled_format`:
    /// excess precision, prefix, zero padding and field padding around
    /// the sprintf output P. Appends to BUF; returns (start, end) char
    /// positions of the item.
    #[allow(clippy::too_many_arguments)]
    fn assemble_number(
        &mut self,
        buf: &mut Vec<u8>,
        nchars: &mut usize,
        p: Vec<u8>,
        prefix: Vec<u8>,
        conversion: u8,
        float_conversion: bool,
        precision_given: bool,
        precision: usize,
        prec_used: i64,
        field_width: usize,
        minus_flag: bool,
        zero_flag: bool,
        sharp_flag: bool,
    ) -> (usize, usize) {
        let sprintf_bytes = p.len();
        // Now the length of the formatted item is known, except it omits
        // padding and excess precision. Deal with excess precision first.
        let mut excess_precision: usize = if precision_given {
            precision.saturating_sub(prec_used.max(0) as usize)
        } else {
            0
        };
        let mut trailing_zeros = 0usize;
        if excess_precision != 0 && float_conversion {
            let last_digit = p.last().is_some_and(|c| c.is_ascii_digit());
            if !last_digit || (conversion == b'g' && !(sharp_flag && p.contains(&b'.'))) {
                excess_precision = 0;
            }
            trailing_zeros = excess_precision;
        }
        let mut leading_zeros = excess_precision - trailing_zeros;

        // Compute the total bytes needed for this item, including excess
        // precision and padding.
        let numwidth = prefix.len() + sprintf_bytes + excess_precision;
        let mut padding = field_width.saturating_sub(numwidth);

        let signedp = usize::from(matches!(p.first(), Some(b'-' | b'+' | b' ')));
        let beglen = signedp
            + if p.get(signedp) == Some(&b'0') && matches!(p.get(signedp + 1), Some(b'x' | b'X')) {
                2
            } else {
                0
            };
        if zero_flag && p.get(beglen).is_some_and(|c| c.is_ascii_hexdigit()) {
            leading_zeros += padding;
            padding = 0;
        }
        if leading_zeros == 0 && sharp_flag && conversion == b'o' && p.get(beglen) != Some(&b'0') {
            leading_zeros += 1;
            padding -= usize::from(padding != 0);
        }
        let mut endlen = 0usize;
        if trailing_zeros > 0
            && (conversion == b'e' || conversion == b'g')
            && let Some(epos) = p.iter().position(|&c| c == b'e')
        {
            endlen = sprintf_bytes - epos;
        }
        let midlen = sprintf_bytes - beglen - endlen;
        let leading_padding = if minus_flag { 0 } else { padding };
        let trailing_padding = padding - leading_padding;

        // LEADING_PADDING spaces, BEGLEN bytes of the sprintf output,
        // PREFIXLEN prefix bytes, LEADING_ZEROS zeros, MIDLEN bytes of
        // output, TRAILING_ZEROS zeros, ENDLEN bytes of output,
        // TRAILING_PADDING spaces.
        let start = *nchars;
        buf.extend(std::iter::repeat_n(b' ', leading_padding));
        buf.extend_from_slice(&p[..beglen]);
        buf.extend_from_slice(&prefix);
        buf.extend(std::iter::repeat_n(b'0', leading_zeros));
        buf.extend_from_slice(&p[beglen..beglen + midlen]);
        buf.extend(std::iter::repeat_n(b'0', trailing_zeros));
        buf.extend_from_slice(&p[beglen + midlen..]);
        buf.extend(std::iter::repeat_n(b' ', trailing_padding));
        let incr = padding + leading_zeros + prefix.len() + sprintf_bytes + trailing_zeros;
        *nchars += incr;
        (start, *nchars)
    }

    /// C: `add_text_properties_from_list` — `Fadd_text_properties` for
    /// each `(START END PLIST)`, shifted by DELTA.
    fn add_text_properties_from_list(
        &mut self,
        object: LispObject,
        list: &[(usize, usize, LispObject)],
        delta: usize,
    ) -> Result<(), Unwind> {
        for &(start, end, plist) in list {
            let s = LispObject::from_fixnum((start + delta) as i64);
            let e = LispObject::from_fixnum((end + delta) as i64);
            if let Err(err) = self.heap.add_text_properties(object, s, e, plist) {
                return Err(self.text_prop_error(err));
            }
        }
        Ok(())
    }

    /// The signals behind [`TextPropError`].
    pub fn text_prop_error(&mut self, e: TextPropError) -> Unwind {
        match e {
            TextPropError::OddLength => self.error("Odd length text property list"),
            TextPropError::ArgsOutOfRange(b, e) => self.args_out_of_range(b, e),
        }
    }

    /// C: `message3` in batch mode — `message_to_stderr`: a pending
    /// newline after stdout output, the text (encoded with the locale's
    /// UTF-8), and a newline. The `*Messages*` log needs buffers.
    fn message_to_stderr(&mut self, m: Option<LispObject>) {
        use std::io::Write;
        self.flush_out();
        let mut err = std::io::stderr();
        if self.noninteractive_need_newline {
            self.noninteractive_need_newline = false;
            let _ = err.write_all(b"\n");
        }
        if let Some(s) = m {
            let bytes = str_as_unibyte(self.heap.string(s).bytes());
            let _ = err.write_all(&bytes);
        }
        let _ = err.write_all(b"\n");
    }
}

/// C: `extend_property_ranges` — drop ranges starting at or past NEW_END;
/// clip ranges past it, and extend those ending exactly at OLD_END.
fn extend_property_ranges(
    list: &mut Vec<(usize, usize, LispObject)>,
    old_end: usize,
    new_end: usize,
) {
    list.retain(|&(b, _, _)| b < new_end);
    for item in list.iter_mut() {
        let end = item.1;
        if (end == old_end && end != new_end) || end > new_end {
            item.1 = new_end;
        }
    }
}

crate::defsubr! {
    /// C: `Fformat`.
    S_FORMAT = "format", min 1;
    fn f_format(it, &rest a) -> EvalResult {
        it.styled_format(a, false)
    }
}

crate::defsubr! {
    /// C: `Fformat_message`.
    S_FORMAT_MESSAGE = "format-message", min 1;
    fn f_format_message(it, &rest a) -> EvalResult {
        it.styled_format(a, true)
    }
}

crate::defsubr! {
    /// C: `Fmessage` — in batch mode the message goes to stderr.
    S_MESSAGE = "message", min 1;
    fn f_message(it, &rest a) -> EvalResult {
        let fmt = a[0];
        if fmt.is_nil() || (fmt.is_string() && it.heap.string(fmt).nbytes() == 0) {
            // C: message1 (0).
            it.message_to_stderr(None);
            return Ok(fmt);
        }
        let val = it.styled_format(a, true)?;
        // C: message3 — message_dolog (the *Messages* buffer) needs buffers;
        // then message3_nolog unless inhibited.
        if it.var(Qinhibit_message).is_nil() {
            it.message_to_stderr(Some(val));
        }
        Ok(val)
    }
}

crate::defsubr! {
    /// C: `Fmessage_box`. A nil format is `message1 (0)`; otherwise the
    /// formatted text is handed to `x-popup-dialog`, which on the initial
    /// (non-window) frame of a batch session shows nothing, and the text is
    /// returned.
    S_MESSAGE_BOX = "message-box", min 1;
    fn f_message_box(it, &rest a) -> EvalResult {
        if a[0].is_nil() {
            it.message_to_stderr(None);
            return Ok(Qnil);
        }
        it.styled_format(a, true)
    }
}

crate::defsubr! {
    /// C: `Fmessage_or_box` — a dialog when the last event was not a
    /// keyboard event and `use-dialog-box` is set, else `message`.
    S_MESSAGE_OR_BOX = "message-or-box", min 1;
    fn f_message_or_box(it, &rest a) -> EvalResult {
        let last = it.heap.intern("last-nonmenu-event");
        let last = it.heap.symbol(last).value;
        let use_dialog_box = it.heap.intern("use-dialog-box");
        let use_dialog_box = it.heap.symbol(use_dialog_box).value;
        if (last.is_nil() || last.is_cons()) && !use_dialog_box.is_nil() && use_dialog_box != Qunbound {
            return f_message_box(it, a);
        }
        f_message(it, a)
    }
}

crate::defsubr! {
    /// C: `Fpropertize`.
    S_PROPERTIZE = "propertize", min 1;
    fn f_propertize(it, &rest a) -> EvalResult {
        let nargs = a.len();
        // Number of args must be odd.
        if nargs & 1 == 0 {
            let n = LispObject::from_fixnum(nargs as i64);
            return Err(it.xsignal2(Qwrong_number_of_arguments, Qpropertize, n));
        }
        it.check_string(a[0])?;
        let string = it.fcopy_sequence(a[0])?;
        let mut properties = Qnil;
        let mut i = 1;
        while i < nargs {
            let inner = it.heap.cons(a[i + 1], properties);
            properties = it.heap.cons(a[i], inner);
            i += 2;
        }
        let len = LispObject::from_fixnum(it.heap.string(string).nchars() as i64);
        if let Err(e) = it
            .heap
            .add_text_properties(string, LispObject::from_fixnum(0), len, properties)
        {
            return Err(it.text_prop_error(e));
        }
        Ok(string)
    }
}

crate::defsubr! {
    /// C: `Fchar_to_string`.
    S_CHAR_TO_STRING = "char-to-string", min 1;
    fn f_char_to_string(it, character) -> EvalResult {
        it.char_to_string(character)
    }
}

crate::defsubr! {
    /// C: `Fbyte_to_string`.
    S_BYTE_TO_STRING = "byte-to-string", min 1;
    fn f_byte_to_string(it, byte) -> EvalResult {
        let b = it.check_fixnum(byte)?;
        if !(0..=255).contains(&b) {
            return Err(it.error("Invalid byte"));
        }
        Ok(it.heap.make_unibyte_string(&[b as u8]))
    }
}

crate::defsubr! {
    /// C: `Fstring_to_char` — the first character, 0 for an empty string.
    S_STRING_TO_CHAR = "string-to-char", min 1;
    fn f_string_to_char(it, string) -> EvalResult {
        it.check_string(string)?;
        let s = it.heap.string(string);
        let c = if s.bytes().is_empty() {
            0
        } else if s.is_multibyte() {
            string_char_and_length(s.bytes()).0
        } else {
            u32::from(s.bytes()[0])
        };
        Ok(LispObject::from_fixnum(i64::from(c)))
    }
}

crate::defsubr! {
    /// C: `Fngettext` — the placeholder implementation.
    S_NGETTEXT = "ngettext", min 3;
    fn f_ngettext(it, msgid, msgid_plural, n) -> EvalResult {
        it.check_string(msgid)?;
        it.check_string(msgid_plural)?;
        it.check_integer(n)?;
        Ok(if n == LispObject::from_fixnum(1) {
            msgid
        } else {
            msgid_plural
        })
    }
}

crate::defsubr! {
    /// C: `Fchar_equal`. Case folding uses the ASCII range only until the
    /// case tables arrive (Phase 4); `case-fold-search` is a plain variable
    /// until buffer-locals (Phase 3).
    S_CHAR_EQUAL = "char-equal", min 2;
    fn f_char_equal(it, arg0, arg1) -> EvalResult {
        let c1 = it.check_character(arg0)?;
        let c2 = it.check_character(arg1)?;
        if c1 == c2 {
            return Ok(Qt);
        }
        if it.var(Qcase_fold_search).is_nil() {
            return Ok(Qnil);
        }
        let down = |c: u32| {
            if (b'A' as u32..=b'Z' as u32).contains(&c) {
                c + 32
            } else {
                c
            }
        };
        Ok(if down(c1) == down(c2) { Qt } else { Qnil })
    }
}

crate::defsubr! {
    /// C: `Ftext_quoting_style` (src/doc.c).
    S_TEXT_QUOTING_STYLE = "text-quoting-style", min 0;
    fn f_text_quoting_style(it) -> EvalResult {
        Ok(it.text_quoting_style())
    }
}

/// C: the ported part of `syms_of_editfns` (+ `syms_of_doc` for the
/// quoting style, `syms_of_xdisp` for `inhibit-message`).
pub fn syms_of_editfns(it: &mut Interp) {
    it.defvar_bool(Qbinary_as_unsigned, false);
    it.defvar_lisp(Qtext_quoting_style, Qnil);
    // C: `internal--text-quoting-flag` defaults to false and startup.el
    // sets it to t before any user code runs, in batch mode too (the
    // reference Emacs reports `curve'); start where the running Emacs is.
    it.defvar_bool(Qinternal__text_quoting_flag, true);
    it.defvar_lisp(Qstandard_display_table, Qnil);
    // C: a DEFVAR_PER_BUFFER (src/buffer.c), default t.
    it.defvar_lisp(Qcase_fold_search, Qt);
    it.defvar_bool(Qinhibit_message, false);
    // C: keyboard.c `last-nonmenu-event` (nil until a key is read) and
    // fns.c `use-dialog-box` (DEFVAR_BOOL, default t).
    let v = it.heap.intern("last-nonmenu-event");
    it.defvar_lisp(v, Qnil);
    let v = it.heap.intern("use-dialog-box");
    it.defvar_bool(v, true);

    it.register_subrs(&[
        S_FORMAT,
        S_FORMAT_MESSAGE,
        S_MESSAGE,
        S_MESSAGE_BOX,
        S_MESSAGE_OR_BOX,
        S_PROPERTIZE,
        S_CHAR_TO_STRING,
        S_BYTE_TO_STRING,
        S_STRING_TO_CHAR,
        S_NGETTEXT,
        S_CHAR_EQUAL,
        S_TEXT_QUOTING_STYLE,
    ]);
}
