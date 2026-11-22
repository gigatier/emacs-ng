//! C: lib/filevercmp.c (gnulib) — version-aware string comparison behind
//! `string-version-lessp`.

/// C: `file_prefixlen` — the length of the prefix of S that precedes the
/// suffix matched by `(\.[A-Za-z~][A-Za-z0-9~]*)*$`, never all of a
/// nonempty S.
fn file_prefixlen(s: &[u8]) -> usize {
    let n = s.len();
    let mut prefixlen = 0;
    let mut i = 0;
    loop {
        if i == n {
            return prefixlen;
        }
        i += 1;
        prefixlen = i;
        while i + 1 < n && s[i] == b'.' && (s[i + 1].is_ascii_alphabetic() || s[i + 1] == b'~') {
            i += 2;
            while i < n && (s[i].is_ascii_alphanumeric() || s[i] == b'~') {
                i += 1;
            }
        }
    }
}

/// C: `order` — a version sort comparison value for S's byte at POS; at
/// the end, sort before all non-'~' bytes.
fn order(s: &[u8], pos: usize, len: usize) -> i32 {
    if pos == len {
        return -1;
    }
    let c = s[pos];
    if c.is_ascii_digit() {
        0
    } else if c.is_ascii_alphabetic() {
        i32::from(c)
    } else if c == b'~' {
        -2
    } else {
        i32::from(c) + 256
    }
}

/// C: `verrevcmp` — dpkg's version comparison (Debian Policy 5.6.12).
fn verrevcmp(s1: &[u8], s1_len: usize, s2: &[u8], s2_len: usize) -> i32 {
    let mut s1_pos = 0;
    let mut s2_pos = 0;
    while s1_pos < s1_len || s2_pos < s2_len {
        let mut first_diff: i32 = 0;
        while (s1_pos < s1_len && !s1[s1_pos].is_ascii_digit())
            || (s2_pos < s2_len && !s2[s2_pos].is_ascii_digit())
        {
            let s1_c = order(s1, s1_pos, s1_len);
            let s2_c = order(s2, s2_pos, s2_len);
            if s1_c != s2_c {
                return s1_c - s2_c;
            }
            s1_pos += 1;
            s2_pos += 1;
        }
        while s1_pos < s1_len && s1[s1_pos] == b'0' {
            s1_pos += 1;
        }
        while s2_pos < s2_len && s2[s2_pos] == b'0' {
            s2_pos += 1;
        }
        while s1_pos < s1_len
            && s2_pos < s2_len
            && s1[s1_pos].is_ascii_digit()
            && s2[s2_pos].is_ascii_digit()
        {
            if first_diff == 0 {
                first_diff = i32::from(s1[s1_pos]) - i32::from(s2[s2_pos]);
            }
            s1_pos += 1;
            s2_pos += 1;
        }
        if s1_pos < s1_len && s1[s1_pos].is_ascii_digit() {
            return 1;
        }
        if s2_pos < s2_len && s2[s2_pos].is_ascii_digit() {
            return -1;
        }
        if first_diff != 0 {
            return first_diff;
        }
    }
    0
}

/// C: `filenvercmp` — compare versions A and B; negative, zero, positive.
pub fn filenvercmp(a: &[u8], b: &[u8]) -> i32 {
    // Special case for empty versions.
    let aempty = a.is_empty();
    let bempty = b.is_empty();
    if aempty {
        return -i32::from(!bempty);
    }
    if bempty {
        return 1;
    }
    // Special cases for leading ".": "." sorts first, then "..", then
    // other names with leading ".", then other names.
    if a[0] == b'.' {
        if b[0] != b'.' {
            return -1;
        }
        let adot = a.len() == 1;
        let bdot = b.len() == 1;
        if adot {
            return -i32::from(!bdot);
        }
        if bdot {
            return 1;
        }
        let adotdot = a[1] == b'.' && a.len() == 2;
        let bdotdot = b[1] == b'.' && b.len() == 2;
        if adotdot {
            return -i32::from(!bdotdot);
        }
        if bdotdot {
            return 1;
        }
    } else if b[0] == b'.' {
        return 1;
    }
    // Cut file suffixes.
    let aprefixlen = file_prefixlen(a);
    let bprefixlen = file_prefixlen(b);
    // If both suffixes are empty, a second pass would return the same thing.
    let one_pass_only = aprefixlen == a.len() && bprefixlen == b.len();
    let result = verrevcmp(a, aprefixlen, b, bprefixlen);
    // Return the initial result if nonzero, or if no second pass is
    // needed. Otherwise, restore the suffixes and try again.
    if result != 0 || one_pass_only {
        result
    } else {
        verrevcmp(a, a.len(), b, b.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documented_examples() {
        assert!(filenvercmp(b"foo2.png", b"foo12.png") < 0);
        assert!(filenvercmp(b"foo12.png", b"foo2.png") > 0);
        assert_eq!(filenvercmp(b"a", b"a"), 0);
        assert!(filenvercmp(b"", b"a") < 0);
        assert!(filenvercmp(b".", b"..") < 0);
        assert!(filenvercmp(b"..", b".a") < 0);
        assert!(filenvercmp(b"a~", b"a") < 0);
        assert!(filenvercmp(b"1.0", b"1.0.1") < 0);
        assert!(filenvercmp(b"foo-1.2.tar.gz", b"foo-1.10.tar.gz") < 0);
    }
}
