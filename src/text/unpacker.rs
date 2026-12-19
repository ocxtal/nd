// @file unpacker.rs
// @author Hajime Suzuki
// @brief python struct-style unpacker

use anyhow::{anyhow, Context, Result};
use std::io::Write;

fn split_prefix(arr: &[u8]) -> Option<(usize, &[u8])> {
    // splits numeric prefix that precedes non-numeric character
    // if the input `arr` is empty or the prefix overflows, it returns None
    if arr.is_empty() {
        return None;
    }

    // if it starts with an non-numeric character, it spplements a prefix "1" at the head
    if !arr[0].is_ascii_digit() {
        return Some((1, arr));
    }

    let to_int = |x: u8| -> usize { x as usize - b'0' as usize };

    let mut acc = to_int(arr[0]);
    for (i, &x) in arr.iter().enumerate().skip(1) {
        // if a non-numeric character found before the end of the input, it's ok
        if !x.is_ascii_digit() {
            return Some((acc, &arr[i..]));
        }
        acc = acc.checked_mul(10)?.checked_add(to_int(x))?;
    }

    // if the input is not followed by an non-numeric character, it returns None
    None
}

#[test]
fn test_split_prefix() {
    // "if the input `arr` is empty or not followed by a non-numeric character, it returns None"
    assert_eq!(split_prefix(b""), None);
    assert_eq!(split_prefix(b"0"), None);
    assert_eq!(split_prefix(b"123"), None);

    // starts with a non-numeric character
    assert_eq!(split_prefix(b"."), Some((1, b".".as_slice())));
    assert_eq!(split_prefix(b"abcde"), Some((1, b"abcde".as_slice())));
    assert_eq!(split_prefix(b"-123c"), Some((1, b"-123c".as_slice())));

    // followed by a non-numeric character
    assert_eq!(split_prefix(b"0a"), Some((0, b"a".as_slice())));
    assert_eq!(split_prefix(b"10b"), Some((10, b"b".as_slice())));
    assert_eq!(split_prefix(b"123~"), Some((123, b"~".as_slice())));
    assert_eq!(split_prefix(b"123456.789"), Some((123456, b".789".as_slice())));
}

#[derive(Copy, Clone, Debug, PartialEq)]
enum ElemType {
    None,
    Boolean,
    SignedInt,
    UnsignedInt,
    Float,
    Char,
    String,
    PascalString,
}

#[derive(Copy, Clone, Debug, PartialEq)]
struct ElemAttr {
    is_little_endian: bool,
    offset: usize,
    elem_size: usize,
    elem_type: ElemType,
    count: usize,
}

fn parse_sig(sig: &str) -> Result<Vec<ElemAttr>> {
    if sig.is_empty() {
        return Err(anyhow!("empty signature found."));
    }

    let rem = sig.as_bytes();
    let (is_little_endian, rem) = match rem[0] {
        b'@' => {
            return Err(anyhow!(
                "prefix '@', which indicates (byteorder, size, alignment) = (native, native, native), is not supported."
            ));
        }
        b'=' => (cfg!(target_endian = "little"), &rem[1..]),
        b'<' => (true, &rem[1..]),
        b'>' => (false, &rem[1..]),
        b'!' => (false, &rem[1..]),
        _ => (cfg!(target_endian = "little"), rem),
    };

    let table = {
        let mut t = [(0usize, ElemType::None); 256];
        t[b'x' as usize] = (1, ElemType::None);
        t[b'?' as usize] = (1, ElemType::Boolean);
        t[b'c' as usize] = (1, ElemType::Char);
        t[b'b' as usize] = (1, ElemType::SignedInt);
        t[b'B' as usize] = (1, ElemType::UnsignedInt);
        t[b'h' as usize] = (2, ElemType::SignedInt);
        t[b'H' as usize] = (2, ElemType::UnsignedInt);
        t[b'i' as usize] = (4, ElemType::SignedInt);
        t[b'I' as usize] = (4, ElemType::UnsignedInt);
        t[b'l' as usize] = (4, ElemType::SignedInt);
        t[b'L' as usize] = (4, ElemType::UnsignedInt);
        t[b'q' as usize] = (8, ElemType::SignedInt);
        t[b'Q' as usize] = (8, ElemType::UnsignedInt);
        t[b'e' as usize] = (2, ElemType::Float);
        t[b'f' as usize] = (4, ElemType::Float);
        t[b'd' as usize] = (8, ElemType::Float);
        t[b's' as usize] = (1, ElemType::String);
        t[b'p' as usize] = (1, ElemType::PascalString);
        t
    };

    let mut offset = 0;
    let mut attrs = Vec::new();

    let mut rem = rem;
    while !rem.is_empty() {
        let (count, body) = split_prefix(rem).with_context(|| format!("no element specifier found after a repeat count: {:?}", sig))?;

        let (elem_size, elem_type) = table[body[0] as usize];
        if elem_size == 0 {
            return Err(anyhow!("unknown element specifier {:?} found in {:?}", body[0], sig));
        }

        let (rep, count) = match elem_type {
            ElemType::String | ElemType::PascalString => (1, count),
            _ => (count, 1),
        };

        for _ in 0..rep {
            attrs.push(ElemAttr {
                is_little_endian,
                offset,
                elem_size,
                elem_type,
                count,
            });
            offset += elem_size * count;
        }
        rem = &body[1..];
    }

    Ok(attrs)
}

#[test]
#[rustfmt::skip]
fn test_parse_sig() {
    // true if the system is the little endian
    let is_little_endian = cfg!(target_endian = "little");

    // error if the signature is empty
    assert!(parse_sig("").is_err());

    // simplest cases
    assert_eq!(
        parse_sig("=b").unwrap(),
        vec![ElemAttr { is_little_endian, offset: 0, elem_size: 1, elem_type: ElemType::SignedInt, count: 1 }]
    );
    assert_eq!(
        parse_sig("<b").unwrap(),
        vec![ElemAttr { is_little_endian: true, offset: 0, elem_size: 1, elem_type: ElemType::SignedInt, count: 1 }]
    );
    assert_eq!(
        parse_sig(">b").unwrap(),
        vec![ElemAttr { is_little_endian: false, offset: 0, elem_size: 1, elem_type: ElemType::SignedInt, count: 1 }]
    );
    assert_eq!(
        parse_sig("!b").unwrap(),
        vec![ElemAttr { is_little_endian: false, offset: 0, elem_size: 1, elem_type: ElemType::SignedInt, count: 1 }]
    );
    assert_eq!(
        parse_sig("b").unwrap(),
        vec![ElemAttr { is_little_endian, offset: 0, elem_size: 1, elem_type: ElemType::SignedInt, count: 1 }]
    );
    assert!(parse_sig("@b").is_err());

    // some unallowed characters
    assert!(parse_sig("=t").is_err());
    assert!(parse_sig("<t").is_err());
    assert!(parse_sig("t").is_err());
    assert!(parse_sig("=b:").is_err());
    assert!(parse_sig("b:").is_err());

    assert_eq!(
        parse_sig("=2b").unwrap(),
        vec![
            ElemAttr { is_little_endian, offset: 0, elem_size: 1, elem_type: ElemType::SignedInt, count: 1 },
            ElemAttr { is_little_endian, offset: 1, elem_size: 1, elem_type: ElemType::SignedInt, count: 1 }
        ]
    );
    assert_eq!(
        parse_sig("=bbbqhh").unwrap(),
        vec![
            ElemAttr { is_little_endian, offset: 0, elem_size: 1, elem_type: ElemType::SignedInt, count: 1 },
            ElemAttr { is_little_endian, offset: 1, elem_size: 1, elem_type: ElemType::SignedInt, count: 1 },
            ElemAttr { is_little_endian, offset: 2, elem_size: 1, elem_type: ElemType::SignedInt, count: 1 },
            ElemAttr { is_little_endian, offset: 3, elem_size: 8, elem_type: ElemType::SignedInt, count: 1 },
            ElemAttr { is_little_endian, offset: 11, elem_size: 2, elem_type: ElemType::SignedInt, count: 1 },
            ElemAttr { is_little_endian, offset: 13, elem_size: 2, elem_type: ElemType::SignedInt, count: 1 }
        ]
    );
    assert_eq!(
        parse_sig("=3b1q2h").unwrap(),
        vec![
            ElemAttr { is_little_endian, offset: 0, elem_size: 1, elem_type: ElemType::SignedInt, count: 1 },
            ElemAttr { is_little_endian, offset: 1, elem_size: 1, elem_type: ElemType::SignedInt, count: 1 },
            ElemAttr { is_little_endian, offset: 2, elem_size: 1, elem_type: ElemType::SignedInt, count: 1 },
            ElemAttr { is_little_endian, offset: 3, elem_size: 8, elem_type: ElemType::SignedInt, count: 1 },
            ElemAttr { is_little_endian, offset: 11, elem_size: 2, elem_type: ElemType::SignedInt, count: 1 },
            ElemAttr { is_little_endian, offset: 13, elem_size: 2, elem_type: ElemType::SignedInt, count: 1 }
        ]
    );
}

fn f16_to_f32(x: u16) -> f32 {
    let sign = if (x & 0x8000) != 0 { -1.0 } else { 1.0 };
    let exp = ((x >> 10) & 0x1f) as i32;
    let mant = (x & 0x3ff) as f32;

    sign * match exp {
        0 => mant * 2f32.powi(-24),
        0x1f if mant == 0.0 => f32::INFINITY,
        0x1f => f32::NAN,
        _ => (1024.0 + mant) * 2f32.powi(exp - 25),
    }
}

fn f64_to_f16(x: f64) -> u16 {
    // rounds to the nearest, ties to even
    let sign = if x.is_sign_negative() { 0x8000 } else { 0 };
    let x = x.abs();

    if x.is_nan() {
        return sign | 0x7e00;
    }
    if x >= 65520.0 {
        // halfway between the largest finite value (65504) and 2^16
        return sign | 0x7c00;
    }
    if x < 2f64.powi(-14) {
        // subnormal; the carry makes the smallest normal number
        return sign | (x * 2f64.powi(24)).round_ties_even() as u16;
    }

    let exp = ((x.to_bits() >> 52) as i32) - 1023;
    let mant = ((x * 2f64.powi(-exp) - 1.0) * 1024.0).round_ties_even() as u16;
    sign | ((((exp + 15) as u16) << 10) + mant)
}

fn quote(src: &[u8], buf: &mut Vec<u8>) {
    buf.push(b'"');
    for &x in src {
        match x {
            b'"' | b'\\' => buf.extend_from_slice(&[b'\\', x]),
            0x20..=0x7e => buf.push(x),
            _ => write!(buf, "\\x{:02x}", x).unwrap(),
        }
    }
    buf.push(b'"');
}

fn unquote(src: &[u8]) -> Result<(Vec<u8>, &[u8])> {
    // `src` begins after the opening quote; returns the contents and the rest after the closing quote
    let to_hex = |x: u8| (x as char).to_digit(16);

    let mut v = Vec::new();
    let mut rem = src;
    loop {
        match rem {
            [b'"', rem @ ..] => return Ok((v, rem)),
            [b'\\', x @ (b'"' | b'\\'), rem2 @ ..] => {
                v.push(*x);
                rem = rem2;
            }
            [b'\\', b'x', x, y, rem2 @ ..] => {
                let (x, y) = to_hex(*x)
                    .zip(to_hex(*y))
                    .with_context(|| format!("invalid escape sequence in {:?}", String::from_utf8_lossy(src)))?;
                v.push((16 * x + y) as u8);
                rem = rem2;
            }
            [b'\\', ..] => return Err(anyhow!("invalid escape sequence in {:?}", String::from_utf8_lossy(src))),
            [x, rem2 @ ..] => {
                v.push(*x);
                rem = rem2;
            }
            [] => return Err(anyhow!("unterminated string {:?}", String::from_utf8_lossy(src))),
        }
    }
}

enum Token<'a> {
    Word(&'a [u8]),
    Str(Vec<u8>),
}

fn tokenize(src: &[u8]) -> Result<Vec<Token<'_>>> {
    // reads space-separated values up to the end or the '|' before the mosaic
    let mut v = Vec::new();
    let mut rem = src;
    loop {
        let skip = rem.iter().position(|&x| x != b' ').unwrap_or(rem.len());
        rem = &rem[skip..];

        let (token, rem2) = match rem {
            [] | [b'|', ..] => return Ok(v),
            [b'"', rem @ ..] => {
                let (s, rem) = unquote(rem)?;
                (Token::Str(s), rem)
            }
            _ => {
                let len = rem.iter().position(|&x| x == b' ').unwrap_or(rem.len());
                (Token::Word(&rem[..len]), &rem[len..])
            }
        };
        if !matches!(rem2, [] | [b' ', ..]) {
            return Err(anyhow!("values must be separated by spaces: {:?}", String::from_utf8_lossy(src)));
        }
        v.push(token);
        rem = rem2;
    }
}

impl ElemAttr {
    fn unpack(&self, src: &[u8], buf: &mut Vec<u8>) {
        debug_assert!(src.len() == self.elem_size * self.count);

        // zero-extended
        let int = || {
            let mut x = [0u8; 8];
            if self.is_little_endian {
                x[..src.len()].copy_from_slice(src);
                u64::from_le_bytes(x)
            } else {
                x[8 - src.len()..].copy_from_slice(src);
                u64::from_be_bytes(x)
            }
        };

        match (self.elem_type, src.len()) {
            (ElemType::None, _) => {}
            (ElemType::Boolean, _) => buf.extend_from_slice(if int() != 0 { b"true" } else { b"false" }),
            (ElemType::SignedInt, len) => {
                let shift = 64 - 8 * len;
                write!(buf, "{}", ((int() << shift) as i64) >> shift).unwrap();
            }
            (ElemType::UnsignedInt, _) => write!(buf, "{}", int()).unwrap(),
            (ElemType::Float, 2) => write!(buf, "{:?}", f16_to_f32(int() as u16)).unwrap(),
            (ElemType::Float, 4) => write!(buf, "{:?}", f32::from_bits(int() as u32)).unwrap(),
            (ElemType::Float, _) => write!(buf, "{:?}", f64::from_bits(int())).unwrap(),
            (ElemType::Char | ElemType::String, _) => quote(src, buf),
            (ElemType::PascalString, _) => {
                // the first byte is the length
                let (len, body) = src.split_first().map_or((0, src), |(&len, body)| (len as usize, body));
                quote(&body[..std::cmp::min(len, body.len())], buf);
            }
        }
    }

    fn pack(&self, token: &Token, buf: &mut Vec<u8>) -> Result<()> {
        let size = self.elem_size * self.count;
        let put_int = |x: u64, buf: &mut Vec<u8>| {
            if self.is_little_endian {
                buf.extend_from_slice(&x.to_le_bytes()[..size]);
            } else {
                buf.extend_from_slice(&x.to_be_bytes()[8 - size..]);
            }
        };

        let word = || match token {
            Token::Word(x) => std::str::from_utf8(x).ok(),
            Token::Str(_) => None,
        };
        let invalid = || anyhow!("invalid value for {:?}: {}", self.elem_type, word().unwrap_or("(string)"));

        match (self.elem_type, token) {
            (ElemType::Boolean, _) => match word() {
                Some("true") => put_int(1, buf),
                Some("false") => put_int(0, buf),
                _ => return Err(invalid()),
            },
            (ElemType::SignedInt | ElemType::UnsignedInt, Token::Word(_)) => {
                let x = word().and_then(|x| x.parse::<i128>().ok()).ok_or_else(invalid)?;
                let range = if self.elem_type == ElemType::SignedInt {
                    -(1i128 << (8 * size - 1))..1i128 << (8 * size - 1)
                } else {
                    0..1i128 << (8 * size)
                };
                if !range.contains(&x) {
                    return Err(invalid());
                }
                put_int(x as u64, buf);
            }
            (ElemType::Float, Token::Word(_)) => {
                let x = word().ok_or_else(invalid)?;
                let x = match size {
                    2 => x.parse::<f64>().map(|x| f64_to_f16(x) as u64).ok(),
                    4 => x.parse::<f32>().map(|x| x.to_bits() as u64).ok(),
                    _ => x.parse::<f64>().map(|x| x.to_bits()).ok(),
                };
                put_int(x.ok_or_else(invalid)?, buf);
            }
            (ElemType::Char, Token::Str(x)) if x.len() == 1 => buf.push(x[0]),
            (ElemType::String, Token::Str(x)) if x.len() <= size => {
                buf.extend_from_slice(x);
                buf.resize(buf.len() + size - x.len(), 0);
            }
            (ElemType::PascalString, Token::Str(x)) if size == 0 && x.is_empty() => {}
            (ElemType::PascalString, Token::Str(x)) if size > 0 && x.len() <= std::cmp::min(size - 1, 255) => {
                buf.push(x.len() as u8);
                buf.extend_from_slice(x);
                buf.resize(buf.len() + size - 1 - x.len(), 0);
            }
            _ => return Err(invalid()),
        }
        Ok(())
    }
}

pub struct Unpacker {
    attrs: Vec<ElemAttr>,
    size: usize,
    values: usize, // #values in a struct
}

impl Unpacker {
    pub fn new(sig: &str) -> Result<Self> {
        let attrs = parse_sig(sig)?;
        let size = attrs.last().map_or(0, |x| x.offset + x.elem_size * x.count);
        let values = attrs.iter().filter(|x| x.elem_type != ElemType::None).count();

        // the number of structs in a record is determined from the number of values in parsing
        if size == 0 || values == 0 {
            return Err(anyhow!("struct signature must have a value and a nonzero size: {:?}", sig));
        }
        Ok(Unpacker { attrs, size, values })
    }

    pub fn unpack(&self, src: &[u8], buf: &mut Vec<u8>) -> Result<()> {
        if src.len() % self.size != 0 {
            return Err(anyhow!(
                "slice length ({}) is not a multiple of the struct size ({})",
                src.len(),
                self.size
            ));
        }

        let mut delim: &[u8] = b"";
        for chunk in src.chunks_exact(self.size) {
            for attr in self.attrs.iter().filter(|x| x.elem_type != ElemType::None) {
                buf.extend_from_slice(delim);
                delim = b" ";
                attr.unpack(&chunk[attr.offset..attr.offset + attr.elem_size * attr.count], buf);
            }
        }
        Ok(())
    }

    pub fn pack(&self, src: &[u8], buf: &mut Vec<u8>) -> Result<()> {
        let tokens = tokenize(src)?;
        if tokens.len() % self.values != 0 {
            return Err(anyhow!(
                "the number of values ({}) is not a multiple of the number of values in the struct ({})",
                tokens.len(),
                self.values
            ));
        }

        let mut tokens = tokens.iter();
        while tokens.len() > 0 {
            for attr in &self.attrs {
                if attr.elem_type == ElemType::None {
                    buf.resize(buf.len() + attr.elem_size * attr.count, 0);
                    continue;
                }
                attr.pack(tokens.next().unwrap(), buf)?;
            }
        }
        Ok(())
    }
}

#[test]
fn test_unpack() {
    macro_rules! test {
        ( $sig: expr, $input: expr, $expected: expr ) => {{
            let unpacker = Unpacker::new($sig).unwrap();
            let mut buf = Vec::new();
            unpacker.unpack($input, &mut buf).unwrap();
            assert_eq!(std::str::from_utf8(&buf).unwrap(), $expected);
        }};
    }

    // integers
    test!("<b", b"\xfe", "-2");
    test!("<B", b"\xfe", "254");
    test!("<h", b"\xfe\xff", "-2");
    test!(">h", b"\xff\xfe", "-2");
    test!("<H", b"\x34\x12", "4660");
    test!(">H", b"\x12\x34", "4660");
    test!("<i", b"\x00\x00\x00\x80", "-2147483648");
    test!("<I", b"\xff\xff\xff\xff", "4294967295");
    test!("<l", b"\xff\xff\xff\x7f", "2147483647");
    test!("<q", b"\x00\x00\x00\x00\x00\x00\x00\x80", "-9223372036854775808");
    test!("<Q", b"\xff\xff\xff\xff\xff\xff\xff\xff", "18446744073709551615");
    test!("<?", b"\x00", "false");
    test!("<?", b"\x02", "true");

    // floats
    test!("<e", b"\x00\x3c", "1.0");
    test!(">e", b"\x3c\x00", "1.0");
    test!("<e", b"\xff\x7b", "65504.0");
    test!("<e", b"\x01\x00", "5.9604645e-8");
    test!("<e", b"\x00\xfc", "-inf");
    test!("<e", b"\x01\x7c", "NaN");
    test!("<f", b"\x00\x00\x60\x40", "3.5");
    test!(">d", b"\x40\x0c\x00\x00\x00\x00\x00\x00", "3.5");
    test!("<d", b"\x00\x00\x00\x00\x00\x00\x00\x80", "-0.0");

    // chars and strings
    test!("<c", b"a", r#""a""#);
    test!("<c", b"\"", r#""\"""#);
    test!("<4s", b"a\\\x00\xff", r#""a\\\x00\xff""#);
    test!("<4p", b"\x02abc", r#""ab""#);
    test!("<4p", b"\x09abc", r#""abc""#);

    // pad bytes are skipped
    test!("<bxxb", b"\x01\x02\x03\x04", "1 4");

    // multiple structs
    test!("<bh", b"", "");
    test!("<bh", b"\x01\x02\x00\x03\x04\x00", "1 2 3 4");
}

#[test]
fn test_unpack_err() {
    // no value or zero-sized
    assert!(Unpacker::new("<").is_err());
    assert!(Unpacker::new("<4x").is_err());
    assert!(Unpacker::new("<0s").is_err());

    // native sizes and alignments are not supported
    assert!(Unpacker::new("@b").is_err());
    assert!(Unpacker::new("<n").is_err());
    assert!(Unpacker::new("<N").is_err());
    assert!(Unpacker::new("<P").is_err());

    // not a multiple of the struct size
    let unpacker = Unpacker::new("<bh").unwrap();
    assert!(unpacker.unpack(b"\x01\x02", &mut Vec::new()).is_err());
    assert!(unpacker.unpack(b"\x01\x02\x00\x03", &mut Vec::new()).is_err());
}

#[test]
fn test_pack() {
    macro_rules! test {
        ( $sig: expr, $input: expr, $expected: expr ) => {{
            let unpacker = Unpacker::new($sig).unwrap();
            let mut buf = Vec::new();
            unpacker.pack($input, &mut buf).unwrap();
            assert_eq!(&buf, $expected);
        }};
    }

    // integers
    test!("<b", b"-2", b"\xfe");
    test!("<B", b"254", b"\xfe");
    test!("<h", b"-2", b"\xfe\xff");
    test!(">h", b"-2", b"\xff\xfe");
    test!("<H", b"4660", b"\x34\x12");
    test!(">H", b"4660", b"\x12\x34");
    test!("<i", b"-2147483648", b"\x00\x00\x00\x80");
    test!("<I", b"4294967295", b"\xff\xff\xff\xff");
    test!("<q", b"-9223372036854775808", b"\x00\x00\x00\x00\x00\x00\x00\x80");
    test!("<Q", b"18446744073709551615", b"\xff\xff\xff\xff\xff\xff\xff\xff");
    test!("<?", b"false", b"\x00");
    test!("<?", b"true", b"\x01");

    // floats; half-precision values are rounded to the nearest, ties to even
    test!("<e", b"1.0", b"\x00\x3c");
    test!(">e", b"1", b"\x3c\x00");
    test!("<e", b"1.00048828125", b"\x00\x3c");
    test!("<e", b"1.00146484375", b"\x02\x3c");
    test!("<e", b"65519", b"\xff\x7b");
    test!("<e", b"65520", b"\x00\x7c");
    test!("<e", b"5.9604645e-8", b"\x01\x00");
    test!("<e", b"2.98023223876953125e-8", b"\x00\x00");
    test!("<e", b"-inf", b"\x00\xfc");
    test!("<f", b"3.5", b"\x00\x00\x60\x40");
    test!(">d", b"3.5", b"\x40\x0c\x00\x00\x00\x00\x00\x00");
    test!("<d", b"-0.0", b"\x00\x00\x00\x00\x00\x00\x00\x80");

    // chars and strings; shorter strings are padded with zeros
    test!("<c", br#""a""#, b"a");
    test!("<c", br#""\"""#, b"\"");
    test!("<4s", br#""a\\\x00\xff""#, b"a\\\x00\xff");
    test!("<4s", br#""ab""#, b"ab\x00\x00");
    test!("<4s", br#""a|b ""#, b"a|b ");
    test!("<4p", br#""ab""#, b"\x02ab\x00");

    // pad bytes are filled with zeros
    test!("<bxxb", b"1 4", b"\x01\x00\x00\x04");

    // multiple structs, followed by a mosaic
    test!("<bh", b"", b"");
    test!("<bh", b"1 2 3 4", b"\x01\x02\x00\x03\x04\x00");
    test!("<bh", b"  1  2 ", b"\x01\x02\x00");
    test!("<bh", b"1 2 | ...", b"\x01\x02\x00");
}

#[test]
fn test_pack_err() {
    macro_rules! test {
        ( $sig: expr, $input: expr ) => {{
            let unpacker = Unpacker::new($sig).unwrap();
            assert!(unpacker.pack($input, &mut Vec::new()).is_err());
        }};
    }

    // out of range or malformed numbers
    test!("<b", b"128");
    test!("<b", b"-129");
    test!("<B", b"-1");
    test!("<B", b"256");
    test!("<b", b"0x1");
    test!("<b", b"1.0");
    test!("<b", br#""1""#);
    test!("<b", b"1|");
    test!("<?", b"1");
    test!("<f", b"abc");

    // strings not fitting in
    test!("<c", b"a");
    test!("<c", br#""ab""#);
    test!("<4s", br#""abcde""#);
    test!("<4p", br#""abcd""#);

    // malformed strings
    test!("<4s", br#""ab"#);
    test!("<4s", br#""a\q""#);
    test!("<4s", br#""a\x4""#);
    test!("<4s", br#""ab"c"#);

    // not a multiple of the number of values in the struct
    test!("<bh", b"1");
    test!("<bh", b"1 2 3");
}

// end of unpacker.rs
