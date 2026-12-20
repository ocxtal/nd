// @file parser.rs
// @author Hajime Suzuki
// @date 2022/2/4

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
mod aarch64;

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
use aarch64::*;

#[cfg(all(target_arch = "x86_64", target_feature = "avx2"))]
mod x86_64;

#[cfg(all(target_arch = "x86_64", target_feature = "avx2"))]
use x86_64::*;

mod naive;
use naive::*;

use super::unpacker::Unpacker;
use super::{ColumnFormat, InoutFormat};
use crate::byte::ByteStream;
use crate::filluninit::FillUninit;
use crate::params::{BLOCK_SIZE, MARGIN_SIZE};
use anyhow::{anyhow, Context, Result};

#[cfg(test)]
use crate::byte::tester::*;

#[allow(unreachable_code)]
fn parse_hex_single(src: &[u8]) -> Option<(u64, usize)> {
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    return parse_hex_single_neon(src);

    #[cfg(all(target_arch = "x86_64", target_feature = "avx2"))]
    return parse_hex_single_avx2(src);

    // no optimized implementation available
    parse_hex_single_naive(src)
}

#[cfg(test)]
fn test_parse_hex_single_impl(f: &dyn Fn(&[u8]) -> Option<(u64, usize)>) {
    macro_rules! test {
        ( $input: expr, $expected: expr ) => {
            assert_eq!(f($input.as_bytes()), $expected);
        };
    }

    test!("                                ", Some((0, 0)));
    test!("4                               ", Some((0x4, 1)));
    test!("012                             ", Some((0x012, 3)));
    test!("abcdef01                        ", Some((0xabcdef01, 8)));
    test!("AbcDef01                        ", Some((0xabcdef01, 8)));

    test!(" |                              ", Some((0, 0)));
    test!("f |                             ", Some((0xf, 1)));
    test!("012 |                           ", Some((0x012, 3)));
    test!("abcdef01 |                      ", Some((0xabcdef01, 8)));
    test!("aBcDEF01 |                      ", Some((0xabcdef01, 8)));

    test!("          |                     ", Some((0, 0)));
    test!("E         |                     ", Some((0xe, 1)));
    test!("012                |            ", Some((0x012, 3)));
    test!("abcdef01           |            ", Some((0xabcdef01, 8)));

    test!("\n                               ", Some((0, 0)));
    test!("4\n                              ", Some((4, 1)));
    test!("4\n|                             ", Some((4, 1)));
    test!("4\n |                            ", Some((4, 1)));
    test!("4\n  |                           ", Some((4, 1)));
    test!("abcdef01\n                       ", Some((0xabcdef01, 8)));
    test!("abcdef01 \n                      ", Some((0xabcdef01, 8)));

    test!(":                               ", Some((0, 0)));
    test!("4:                              ", Some((4, 1)));
    test!("4:|                             ", Some((4, 1)));
    test!("4: |                            ", Some((4, 1)));
    test!("4:  |                           ", Some((4, 1)));
    test!("abcdef01:                       ", Some((0xabcdef01, 8)));
    test!("abcdef01 :                      ", Some((0xabcdef01, 8)));

    test!("/bcdef01                        ", None);
    test!("abcde;01                        ", None);
    test!("abcde@01                        ", None);
    test!("abcGef01                        ", None);
    test!("abcde@01                        ", None);
    test!("abcgef01                        ", None);
    test!("abcqef01                        ", None);

    test!("`bcdef01                        ", None);
    test!("abcde`01                        ", None);
    test!("abcde`01                        ", None);
    test!("abcGef01                        ", None);
    test!("abcde`01                        ", None);
    test!("abcgef01                        ", None);
    test!("abcqef01                        ", None);

    test!("xbcdef01                        ", None);
    test!("a-cdef01                        ", None);
    test!("abc|ef01                        ", None);
    test!("abcdef01|                       ", None);

    test!("abcdef01abcdef01abcdef01abcdef01", None);
    test!("abcdefxyabcdefxyabcdefxyabcdefxy", None);
}

#[test]
fn test_parse_hex_single() {
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    test_parse_hex_single_impl(&parse_hex_single_neon);

    #[cfg(all(target_arch = "x86_64", target_feature = "avx2"))]
    test_parse_hex_single_impl(&parse_hex_single_avx2);

    test_parse_hex_single_impl(&parse_hex_single_naive);
    test_parse_hex_single_impl(&parse_hex_single);
}

#[test]
fn test_text_parser_dec() {
    macro_rules! test {
        ( $input: expr, $expected_ret: expr, $expected_arr: expr ) => {{
            let input = Box::new(MockSource::new($input));
            let mut parser = TextParser::new(input, &InoutFormat::from_str("d").unwrap());
            let mut buf = Vec::new();
            let ret = parser.read_line(&mut buf).unwrap();
            assert_eq!(ret, $expected_ret);
            assert_eq!(&buf, $expected_arr);
        }};
    }

    test!(b"0 3\n", Some((0, 3)), &[]);
    test!(b"16 3\n", Some((16, 3)), &[]);
    test!(b"16 3", Some((16, 3)), &[]);
    test!(b"16 3 | 10 11 12\n", Some((16, 3)), &[0x10, 0x11, 0x12]);
    test!(b"18446744073709551615 1 | 41\n", Some((usize::MAX, 1)), &[0x41]);

    let input = Box::new(MockSource::new(b"18446744073709551616 1 | 41\n"));
    let mut parser = TextParser::new(input, &InoutFormat::from_str("d").unwrap());
    assert!(parser.read_line(&mut Vec::new()).is_err());
}

#[allow(unreachable_code)]
pub fn parse_hex_body(is_in_tail: bool, src: &[u8], dst: &mut [u8]) -> Option<((usize, usize), usize)> {
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    return parse_hex_body_neon(is_in_tail, src, dst);

    #[cfg(all(target_arch = "x86_64", target_feature = "avx2"))]
    return parse_hex_body_avx2(is_in_tail, src, dst);

    // no optimized implementation available
    parse_hex_body_naive(is_in_tail, src, dst)
}

#[cfg(test)]
#[rustfmt::skip]
fn test_parse_hex_body_impl(f: &dyn Fn(bool, &[u8], &mut [u8]) -> Option<((usize, usize), usize)>) {
    macro_rules! test {
        ( $input: expr, $expected_arr: expr, $expected_counts: expr ) => {{
            let mut input = $input.as_bytes().to_vec();
            input.resize(input.len() + 256, b'\n');
            let mut buf = [0; 256];
            let counts = f(false, &input, &mut buf);
            assert_eq!(counts, $expected_counts);
            if let Some((_, n_elems)) = counts {
                assert_eq!(&buf[..n_elems], $expected_arr);
            }
        }};
    }

    // ends with '\n'
    test!("48 b1\n", [0x48, 0xb1], Some(((5, 5), 2)));
    test!("48 b1 \n", [0x48, 0xb1], Some(((6, 6), 2)));
    test!("48 b1  \n", [0x48, 0xb1], Some(((7, 7), 2)));
    test!("48 b1   \n", [0x48, 0xb1], Some(((8, 8), 2)));
    test!("48 b1    \n", [0x48, 0xb1], Some(((9, 9), 2)));
    test!("48 b1     \n", [0x48, 0xb1], Some(((10, 10), 2)));

    // ends with '|'
    test!("48 b1| H.\n", [0x48, 0xb1], Some(((9, 5), 2)));
    test!("48 b1 | H.\n", [0x48, 0xb1], Some(((10, 6), 2)));
    test!("48 b1  | H.\n", [0x48, 0xb1], Some(((11, 7), 2)));
    test!("48 b1    | H.\n", [0x48, 0xb1], Some(((13, 9), 2)));
    test!("48 b1     | H.\n", [0x48, 0xb1], Some(((14, 10), 2)));
    test!(
        "48 b1     |                                                                                                   \n",
        [0x48, 0xb1],
        Some(((110, 10), 2))
    );

    // invaid hex
    test!("48 g1 \n", [], None);
    test!("48 g1    \n", [], None);
    test!("48 bg | H.\n", [], None);
    test!("48 bg    | H.\n", [], None);

    // multiple chunks
    let e = [0x48u8, 0xb1, 0xe3, 0x9c, 0x98, 0xac, 0xa3, 0x27, 0xc9, 0x65, 0x48, 0x50, 0x2b, 0xb7, 0xbb, 0x6b, 0x48];
    test!("48 b1 e3 9c 98 ac a3 27 c9 65 48 50 2b b7 bb 6b\n", &e[..16], Some(((47, 47), 16)));
    test!("48 b1 e3 9c 98 ac a3 27 c9 65 48 50 2b b7 bb 6b \n", &e[..16], Some(((48, 48), 16)));
    test!("48 b1 e3 9c 98 ac a3 27 c9 65 48 50 2b b7 bb 6b  \n", &e[..16], Some(((49, 49), 16)));
    test!("48 b1 e3 9c 98 ac a3 27 c9 65 48 50 2b b7 bb 6b   \n", &e[..16], Some(((50, 50), 16)));
    test!("48 b1 e3 9c 98 ac a3 27 c9 65 48 50 2b b7 bb 6b    \n", &e[..16], Some(((51, 51), 16)));
    test!("48 b1 e3 9c 98 ac a3 27 c9 65 48 50 2b b7 bb 6b     \n", &e[..16], Some(((52, 52), 16)));

    test!("48 b1 e3 9c 98 ac a3 27 c9 65 48 50 2b b7 bb 6b 48 \n", e, Some(((51, 51), 17)));
    test!("48 b1 e3 9c 98 ac a3 27 c9 65 48 50 2b b7 bb 6b 48  \n", e, Some(((52, 52), 17)));
    test!("48 b1 e3 9c 98 ac a3 27 c9 65 48 50 2b b7 bb 6b 48   \n", e, Some(((53, 53), 17)));
    test!("48 b1 e3 9c 98 ac a3 27 c9 65 48 50 2b b7 bb 6b 48    \n", e, Some(((54, 54), 17)));

    // multiple chunks, ends with '|'
    test!("48 b1 e3 9c 98 ac a3 27 c9 65 48 50 2b b7 bb 6b|H......'.eHP+..k\n", &e[..16], Some(((64, 47), 16)));
    test!("48 b1 e3 9c 98 ac a3 27 c9 65 48 50 2b b7 bb 6b |H......'.eHP+..k\n", &e[..16], Some(((65, 48), 16)));
    test!("48 b1 e3 9c 98 ac a3 27 c9 65 48 50 2b b7 bb 6b  |H......'.eHP+..k\n", &e[..16], Some(((66, 49), 16)));
    test!("48 b1 e3 9c 98 ac a3 27 c9 65 48 50 2b b7 bb 6b   |H......'.eHP+..k\n", &e[..16], Some(((67, 50), 16)));
    test!("48 b1 e3 9c 98 ac a3 27 c9 65 48 50 2b b7 bb 6b    |H......'.eHP+..k\n", &e[..16], Some(((68, 51), 16)));
    test!("48 b1 e3 9c 98 ac a3 27 c9 65 48 50 2b b7 bb 6b     |H......'.eHP+..k\n", &e[..16], Some(((69, 52), 16)));

    // no comment section after the second '|'
    test!("48 b1 e3 9c 98 ac a3 27 c9 65 48 50 2b b7 bb 6b|\n", &e[..16], Some(((48, 47), 16)));
    test!("48 b1 e3 9c 98 ac a3 27 c9 65 48 50 2b b7 bb 6b |\n", &e[..16], Some(((49, 48), 16)));
    test!("48 b1 e3 9c 98 ac a3 27 c9 65 48 50 2b b7 bb 6b  |\n", &e[..16], Some(((50, 49), 16)));

    test!("48 b1 e3 9c 98 ac a3 27 c9 65 48 50 2b b7 bb 6b| \n", &e[..16], Some(((49, 47), 16)));
    test!("48 b1 e3 9c 98 ac a3 27 c9 65 48 50 2b b7 bb 6b | \n", &e[..16], Some(((50, 48), 16)));
    test!("48 b1 e3 9c 98 ac a3 27 c9 65 48 50 2b b7 bb 6b  | \n", &e[..16], Some(((51, 49), 16)));

    // intermediate blanks
    test!("48 b1 e3 9c    ac a3 27 c9 65 48 50 2b b7 bb 6b|H......'.eHP+..k\n", [0x48u8, 0xb1, 0xe3, 0x9c], Some(((64, 47), 4)));
    test!("            98                48 50 2b b7 bb 6b     |H......'.eHP+..k\n", [], Some(((69, 52), 0)));

    // after a null column
    test!("48    zz 11\n", [0x48u8], Some(((11, 11), 1)));
    test!("48    zz 11 | H.\n", [0x48u8], Some(((16, 12), 1)));
    test!("48 b1     e3 9c 98 ac a3 27 c9 65 48 50 2b b7 bb 6b 48 b1 e3\n", [0x48u8, 0xb1], Some(((60, 60), 2)));
    test!("48 b1 e3 9c 98 ac a3 27 c9 65 48 50 2b b7 bb 6b    b1 e3 9c 98 ac a3 27 c9 65 48 50 2b b7 bb 6b 48 b1\n", &e[..16], Some(((101, 101), 16)));

    // separators
    test!("00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00Z11\n", [], None);
    test!("00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00Z11 22 33 44 55 66 77 88 99 aa bb cc dd ee ff 00 11\n", [], None);
    test!("00 11Z\n", [], None);
    test!("00 11Z| H.\n", [], None);

    // ':' and '\n'
    test!("00 :: 11\n", [], None);
    test!("00 : 11\n", [], None);
    test!("00 11 ::\n", [], None);

    // already in the tail margin
    macro_rules! test {
        ( $input: expr, $expected_arr: expr, $expected_counts: expr ) => {{
            let mut input = $input.as_bytes().to_vec();
            input.resize(input.len() + 256, b'\n');
            let mut buf = [0; 256];
            let counts = f(true, &input, &mut buf);
            assert_eq!(counts, $expected_counts);
            if let Some((_, n_elems)) = counts {
                assert_eq!(&buf[..n_elems], $expected_arr);
            }
        }};
    }

    test!("\n", [], Some(((0, 0), 0)));
    test!("48 b1 \n", [], Some(((6, 0), 0)));
    test!("abcdef01\n", [], Some(((8, 0), 0)));
    test!("||||||||\n\n\n\n", [], Some(((8, 0), 0)));
}

#[test]
fn test_parse_hex_body() {
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    test_parse_hex_body_impl(&parse_hex_body_neon);

    #[cfg(all(target_arch = "x86_64", target_feature = "avx2"))]
    test_parse_hex_body_impl(&parse_hex_body_avx2);

    test_parse_hex_body_impl(&parse_hex_body_naive);
    test_parse_hex_body_impl(&parse_hex_body);
}

#[test]
fn test_parse_hex_body_consistency() {
    use rand::RngExt;

    let mut rng = rand::rng();
    let columns: [&[u8]; 8] = [b"48 ", b"b1 ", b"   ", b"Ab ", b"  ", b"4", b"| ", b"\n"];
    let chars = b"0aF g:|\nZ ";

    for _ in 0..10000 {
        let mut input = Vec::new();
        while input.len() < 4 * 48 + 16 {
            if rng.random_range(0..8) == 0 {
                input.push(chars[rng.random_range(0..chars.len())]);
            } else {
                input.extend_from_slice(columns[rng.random_range(0..columns.len() - 3)]);
            }
            if rng.random_range(0..64) == 0 {
                input.extend_from_slice(columns[rng.random_range(0..columns.len())]);
            }
        }
        input.resize(input.len() + 256, b'\n');

        macro_rules! test {
            ( $is_in_tail: expr ) => {{
                let mut expected = [0; 256];
                let mut actual = [0; 256];
                let e = parse_hex_body_naive($is_in_tail, &input, &mut expected);
                let a = parse_hex_body($is_in_tail, &input, &mut actual);

                assert_eq!(a, e, "{:?}", std::str::from_utf8(&input[..4 * 48]).unwrap());
                if let Some((_, n_elems)) = e {
                    assert_eq!(&actual[..n_elems], &expected[..n_elems]);
                }
            }};
        }

        test!(false);
        test!(true);
    }
}

type ParseSingle = fn(&[u8]) -> Option<(u64, usize)>;
type ParseBody = fn(bool, &[u8], &mut [u8]) -> Option<((usize, usize), usize)>;

struct LineCache {
    // cache for error messages
    cache: [[u8; 32]; 2],
    curr: usize,
}

impl LineCache {
    fn new() -> Self {
        LineCache {
            cache: [[b'\n'; 32]; 2],
            curr: 0,
        }
    }

    fn append(&mut self, stream: &[u8]) {
        let src = stream.as_ptr();
        let dst = self.cache[self.curr].as_mut_ptr();

        unsafe { std::ptr::copy_nonoverlapping(src, dst, 32) };
        self.curr ^= 1;
    }

    fn format(&self, include_prev: bool) -> String {
        let (curr, prev) = if self.curr == 1 {
            (&self.cache[0], &self.cache[1])
        } else {
            (&self.cache[1], &self.cache[0])
        };

        let append = |input: &[u8], v: &mut String| {
            assert!(input.len() == 32);

            let len = input.iter().position(|x| *x == b'\n').unwrap_or(32);
            if len == 0 {
                v.push_str("(none)");
                return;
            }

            let is_truncated = len == 32;
            let len = if is_truncated { len - 1 } else { len };

            v.push('"');
            // the input may contain arbitrary bytes
            v.push_str(&String::from_utf8_lossy(&input[..len]));
            if is_truncated {
                v.push_str("...");
            }
            v.push('"');
        };

        let mut s = String::new();

        if include_prev {
            append(prev, &mut s);
            s.push_str(" and ")
        }
        append(curr, &mut s);

        s
    }
}

#[test]
fn test_line_cache() {
    let mut cache = LineCache::new();

    assert_eq!(cache.format(false), "(none)");
    assert_eq!(cache.format(true), "(none) and (none)");

    cache.append(b"abcde\n                          ");
    assert_eq!(cache.format(false), "\"abcde\"");
    assert_eq!(cache.format(true), "(none) and \"abcde\"");

    cache.append(b"fghij\n                          ");
    assert_eq!(cache.format(false), "\"fghij\"");
    assert_eq!(cache.format(true), "\"abcde\" and \"fghij\"");

    cache.append(b"abcde\n                          ");
    assert_eq!(cache.format(false), "\"abcde\"");
    assert_eq!(cache.format(true), "\"fghij\" and \"abcde\"");

    cache.append(b"fghij\n                          ");
    assert_eq!(cache.format(false), "\"fghij\"");
    assert_eq!(cache.format(true), "\"abcde\" and \"fghij\"");

    cache.append(b"abcdefghijklmnopqrstuvwxyz01234\n");
    assert_eq!(cache.format(false), "\"abcdefghijklmnopqrstuvwxyz01234\"");
    assert_eq!(cache.format(true), "\"fghij\" and \"abcdefghijklmnopqrstuvwxyz01234\"");

    cache.append(b"abcdefghijklmnopqrstuvwxyz012345\n");
    assert_eq!(cache.format(false), "\"abcdefghijklmnopqrstuvwxyz01234...\"");
    assert_eq!(
        cache.format(true),
        "\"abcdefghijklmnopqrstuvwxyz01234\" and \"abcdefghijklmnopqrstuvwxyz01234...\""
    );
}

#[test]
fn test_text_parser_non_utf8_err() {
    let input = Box::new(MockSource::new(b"\xff\xfe\xc3 0000 01\n"));
    let mut parser = TextParser::new(input, &InoutFormat::from_str("xxx").unwrap());
    let mut buf = Vec::new();
    let err = parser.read_line(&mut buf).unwrap_err();
    assert_eq!(
        format!("{err}"),
        "failed to parse the header at record \"\u{fffd}\u{fffd}\u{fffd} 0000 01\""
    );
}

pub struct TextParser {
    src: Box<dyn ByteStream>,

    // parser for non-binary streams; bypassed for binary streams (though the functions are valid)
    parse_offset: ParseSingle,
    parse_span: ParseSingle,
    parse_body: ParseBody,
    unpacker: Option<Unpacker>,

    cache: LineCache,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct BodyState {
    is_in_tail: bool, // after the '|' delimiter; only the tail '\n' is scanned
    is_padding: bool, // after the last element; only spaces are allowed until '|' or '\n'
}

// only spaces may follow the last element until '|' or '\n' (this also rejects a dangling digit
// like "48 b"). checked here, not in the SIMD body parsers, as only the end of an array needs it.
fn check_padding(stream: &[u8], end: usize, n_elems: usize, is_padding: bool) -> Option<bool> {
    let start = if is_padding { 0 } else { std::cmp::min(3 * n_elems, end) };
    if stream[start..end].iter().any(|&x| x != b' ') {
        return None;
    }
    Some(is_padding || 3 * n_elems < end)
}

impl TextParser {
    pub fn new(src: Box<dyn ByteStream>, format: &InoutFormat) -> Self {
        assert!(!format.is_binary());
        let parse_offset = match &format.offset {
            ColumnFormat::None => parse_hex_single, // TODO: parse_none_single
            ColumnFormat::Decimal => parse_dec_single,
            ColumnFormat::Hexadecimal => parse_hex_single,
            _ => panic!("unsupported parser for header.offset: {:?}", format.offset),
        };
        let parse_span = match &format.span {
            ColumnFormat::None => parse_hex_single, // TODO: parse_none_single
            ColumnFormat::Decimal => parse_dec_single,
            ColumnFormat::Hexadecimal => parse_hex_single,
            _ => panic!("unsupported parser for header.span: {:?}", format.span),
        };
        let parse_body = match &format.body {
            ColumnFormat::None => parse_hex_body, // TODO: parse_none_body
            ColumnFormat::Hexadecimal => parse_hex_body,
            ColumnFormat::Struct(_) => parse_hex_body, // unused; parsed by the unpacker
            _ => panic!("unsupported parser for header.body: {:?}", format.body),
        };
        let unpacker = match &format.body {
            ColumnFormat::Struct(sig) => Some(Unpacker::new(sig).unwrap()),
            _ => None,
        };

        TextParser {
            src,
            parse_offset,
            parse_span,
            parse_body,
            unpacker,
            cache: LineCache::new(),
        }
    }

    pub fn format_cache(&self, include_prev: bool) -> String {
        self.cache.format(include_prev)
    }

    fn read_head(&self, stream: &[u8]) -> Option<(usize, usize, usize)> {
        let (offset, fwd1) = (self.parse_offset)(stream)?;
        if stream[fwd1] != b' ' {
            return None;
        }

        let (span, fwd2) = (self.parse_span)(&stream[fwd1 + 1..])?;

        Some((fwd1 + fwd2 + 1, offset as usize, span as usize))
    }

    fn read_body(&self, stream: &[u8], len: usize, is_eof: bool, state: BodyState, buf: &mut Vec<u8>) -> Option<(usize, BodyState, bool)> {
        debug_assert!(stream.len() >= len + MARGIN_SIZE);

        let mut stream = stream;
        let mut rem_len = len;
        let mut state = state;

        while rem_len >= 4 * 48 {
            let ret = buf.fill_uninit_on_option_with_ret(4 * 16, |arr| (self.parse_body)(state.is_in_tail, stream, arr))?;
            let ((scanned, parsed), n_elems) = ret;

            debug_assert!(!state.is_in_tail || parsed == 0);
            if !state.is_in_tail {
                state.is_padding = check_padding(stream, parsed, n_elems, state.is_padding)?;
            }

            let (_, rem_stream) = stream.split_at(scanned);
            rem_len -= scanned;

            if scanned < 4 * 48 {
                return Some((len - rem_len, state, true));
            }

            state.is_in_tail = parsed < 4 * 48;

            stream = rem_stream;
        }

        if rem_len == 0 {
            return Some((len, state, false));
        }

        // tail; the parser may scan beyond `rem_len`, into the margin. the bytes in the margin are
        // not part of the record (they are typically filled with '\n'), so the results that depend
        // on them must be discarded.
        debug_assert!(rem_len < 4 * 48);
        let base_len = buf.len();
        let ret = buf.fill_uninit_on_option_with_ret(4 * 16, |arr| (self.parse_body)(state.is_in_tail, stream, arr))?;
        let ((scanned, parsed), n_elems) = ret;

        debug_assert!(!state.is_in_tail || parsed == 0);
        if state.is_in_tail || scanned < rem_len || parsed < rem_len || is_eof {
            if !state.is_in_tail {
                // don't look into the margin
                state.is_padding = check_padding(stream, parsed.min(rem_len), n_elems, state.is_padding)?;
            }
            if scanned < rem_len {
                // '\n' found in the valid range
                state.is_in_tail |= parsed < scanned;
                return Some((len - rem_len + scanned, state, true));
            }

            // '|' found in the valid range, or the record ends at the end of the stream (without a trailing '\n')
            state.is_in_tail |= parsed < rem_len;
            return Some((len, state, false));
        }

        // the last column might be incomplete; we keep the complete columns and feed the rest again
        let keep = rem_len / 3;
        let n_elems = std::cmp::min(n_elems, keep);
        state.is_padding = check_padding(stream, keep * 3, n_elems, state.is_padding)?;
        buf.truncate(base_len + n_elems);
        Some((len - rem_len + keep * 3, state, false))
    }

    fn read_body_to_eol(&mut self, buf: &mut Vec<u8>) -> Result<()> {
        let mut state = BodyState::default();
        loop {
            let (is_eof, len) = self.src.fill_buf(BLOCK_SIZE)?;
            if is_eof && len == 0 {
                return Ok(());
            }

            let (fwd, next_state, eol_found) = self
                .read_body(self.src.as_slice(), len, is_eof, state, buf)
                .with_context(|| format!("failed to parse array at {}", self.cache.format(false)))?;
            state = next_state;

            if eol_found {
                self.src.consume(std::cmp::min(fwd + 1, len));
                return Ok(());
            }
            self.src.consume(fwd);
        }
    }

    fn read_struct_body_to_eol(&mut self, buf: &mut Vec<u8>) -> Result<()> {
        let mut line = Vec::new();
        loop {
            let (is_eof, len) = self.src.fill_buf(BLOCK_SIZE)?;
            let stream = &self.src.as_slice()[..len];

            if let Some(pos) = memchr::memchr(b'\n', stream) {
                line.extend_from_slice(&stream[..pos]);
                self.src.consume(pos + 1);
                break;
            }
            line.extend_from_slice(stream);
            self.src.consume(len);

            if is_eof {
                break;
            }
        }

        let unpacker = self.unpacker.as_ref().unwrap();
        unpacker
            .pack(&line, buf)
            .with_context(|| format!("failed to parse struct at {}", self.cache.format(false)))
    }

    pub fn read_line(&mut self, buf: &mut Vec<u8>) -> Result<Option<(usize, usize)>> {
        // "<offset (up to 16 digits)> <span (up to 16 digits)> | " fits in this length
        const MAX_HEADER_LEN: usize = 64;

        // the header (and the delimiter after it) must be in the valid range; otherwise the parser
        // reads the margin ('\n') and takes a header split in the middle as a complete record
        let (is_eof, len) = loop {
            let (is_eof, len) = self.src.fill_buf(BLOCK_SIZE)?;
            if is_eof || len >= MAX_HEADER_LEN || self.src.as_slice()[..len].contains(&b'\n') {
                break (is_eof, len);
            }
            self.src.consume(0);
        };
        if is_eof && len == 0 {
            return Ok(None);
        }

        let stream = self.src.as_slice();
        debug_assert!(stream.len() >= MARGIN_SIZE);

        // save the head of the current line for formatting error messages
        self.cache.append(stream);

        let (fwd, offset, span) = self
            .read_head(stream)
            .with_context(|| format!("failed to parse the header at record {}", self.cache.format(false)))?;

        // match the delimiters after the second field of the head
        let mut delims = [0u8; 4];
        delims.copy_from_slice(&stream[fwd..fwd + 4]);
        let delims = u32::from_le_bytes(delims);

        if (delims & 0xff) == b'\n' as u32 {
            let fwd = std::cmp::min(fwd + 1, len);
            self.src.consume(fwd);
            return Ok(Some((offset, span)));
        }
        // 0x207c20 == " | "
        if (delims & 0xffffff) != 0x00207c20 {
            return Err(anyhow!(
                "invalid delimiter found after the header at record {}",
                self.cache.format(false)
            ));
        }

        self.src.consume(fwd + 3);
        if self.unpacker.is_some() {
            self.read_struct_body_to_eol(buf)?;
        } else {
            self.read_body_to_eol(buf)?;
        }
        Ok(Some((offset, span)))
    }
}

#[test]
fn test_text_parser_hex_err() {
    macro_rules! test {
        ( $input: expr ) => {{
            let input = Box::new(MockSource::new($input));
            let mut parser = TextParser::new(input, &InoutFormat::from_str("xxx").unwrap());
            let mut buf = Vec::new();
            assert!(parser.read_line(&mut buf).is_err());
        }};
    }

    // test!(b"0001 02\n"); // not an error; treated as an empty array
    test!(b"0001 02 \n");
    test!(b"0001 02|\n");
    test!(b"0001 02  |\n");
    test!(b"0001 02| \n");
    test!(b"0001 02  | \n");

    test!(b"0001 02; 10 11 12\n");
    test!(b"0001 02; 10 11 12 |\n");
    test!(b"0001 02; 10 11 12 | \n");
    test!(b"0001 02 ; 10 11 12\n");
    test!(b"0001 02 ; 10 11 12 |\n");
    test!(b"0001 02 ; 10 11 12 | \n");

    // each element must be exactly two hex digits
    test!(b"0001 01 | b\n");
    test!(b"0001 01 | b");
    test!(b"0001 02 | 48 b\n");
    test!(b"0001 02 | 48 b");
    test!(b"0001 02 | 48 b| H.\n");
    test!(b"0001 02 | 48 b | H.\n");
    test!(b"0001 02 | 48 b \n");
    test!(b"0001 03 | 48 b 62\n");
    test!(b"0001 03 | 48 621\n");
    test!(b"0001 02 | 48 Z\n");

    // only spaces are allowed after a null column
    test!(b"0001 03 | 48    63\n");
    test!(b"0001 03 | 48    zz\n");
    test!(b"0001 03 | 48    63 | H.c\n");
    test!(b"0001 04 | 48 62    63 64 | Hbcd\n");
    test!(b"0001 02 | 48       b\n");
    test!(b"0001 02 | 48       b | H\n");
}

#[test]
fn test_text_parser_hex_padding() {
    macro_rules! test {
        ( $input: expr, $expected_arr: expr ) => {{
            let input = Box::new(MockSource::new($input));
            let mut parser = TextParser::new(input, &InoutFormat::from_str("xxx").unwrap());
            let mut buf = Vec::new();
            assert!(parser.read_line(&mut buf).unwrap().is_some());
            assert_eq!(&buf, &$expected_arr);
        }};
    }

    // spaces after the last element are allowed, regardless of their count
    test!(b"0001 02 | 48 62\n", [0x48u8, 0x62]);
    test!(b"0001 02 | 48 62", [0x48u8, 0x62]);
    test!(b"0001 02 | 48 62 \n", [0x48u8, 0x62]);
    test!(b"0001 02 | 48 62     \n", [0x48u8, 0x62]);
    test!(b"0001 02 | 48 62  | Hb\n", [0x48u8, 0x62]);
    test!(b"0001 02 | 48 62          | Hb\n", [0x48u8, 0x62]);
    test!(b"0001 02 | 48 62          | H b  c\n", [0x48u8, 0x62]);
}

#[test]
fn test_text_parser_hex_long_padding() {
    use crate::byte::RawStream;

    let body = (0..100).map(|i| format!("{:02x}", i)).collect::<Vec<_>>().join(" ");
    let padding = " ".repeat(300);

    macro_rules! test {
        ( $tail: expr, $is_ok: expr ) => {
            let input = format!("0001 64 | {}{}", body, $tail);
            for _ in 0..10 {
                let src = Box::new(RawStream::new(Box::new(MockSource::new(input.as_bytes())), 1, 0));
                let mut parser = TextParser::new(src, &InoutFormat::from_str("xxx").unwrap());
                assert_eq!(parser.read_line(&mut Vec::new()).is_ok(), $is_ok, "{:?}", $tail);
            }
        };
    }

    test!(format!("{padding}| abc\n"), true);
    test!(format!("{padding}\n"), true);
    test!(format!("{padding}ff | abc\n"), false);
    test!(" b\n", false);
}

#[test]
fn test_text_parser_hex() {
    macro_rules! test {
        ( $input: expr, $expected_ret: expr, $expected_arr: expr ) => {{
            let input = Box::new(MockSource::new($input));
            let mut parser = TextParser::new(input, &InoutFormat::from_str("xxx").unwrap());
            let mut buf = Vec::new();
            let ret = parser.read_line(&mut buf).unwrap();
            assert_eq!(ret, $expected_ret);
            assert_eq!(&buf, $expected_arr);
        }};
    }

    test!(b"0000 00\n", Some((0, 0)), &[]);
    test!(b"0010 00\n", Some((0x10, 0)), &[]);
    test!(b"0000 fe\n", Some((0, 0xfe)), &[]);

    test!(b"0000 00 | \n", Some((0, 0)), &[]);
    test!(b"0010 00 | \n", Some((0x10, 0)), &[]);
    test!(b"0000 fe | \n", Some((0, 0xfe)), &[]);

    test!(b"00001 fe | \n", Some((1, 0xfe)), &[]);
    test!(b"00000001 fe | \n", Some((1, 0xfe)), &[]);
    test!(b"00000000001 fe | \n", Some((1, 0xfe)), &[]);
    test!(b"00000000000001 fe | \n", Some((1, 0xfe)), &[]);

    test!(b"0001 000fe | \n", Some((1, 0xfe)), &[]);
    test!(b"0001 000000fe | \n", Some((1, 0xfe)), &[]);
    test!(b"0001 000000000fe | \n", Some((1, 0xfe)), &[]);
    test!(b"0001 000000000000fe | \n", Some((1, 0xfe)), &[]);

    test!(b"0001 02 | |\n", Some((1, 2)), &[]);
    test!(b"0001 02 | |  \n", Some((1, 2)), &[]);
    test!(b"0001 02 | |xx\n", Some((1, 2)), &[]);
    test!(b"0001 02 | | abcde\n", Some((1, 2)), &[]);

    test!(b"0001 02 | 10 11 12\n", Some((1, 2)), &[0x10, 0x11, 0x12]);
    test!(b"0001 02 | 10 11 12 |\n", Some((1, 2)), &[0x10, 0x11, 0x12]);
    test!(b"0001 02 | 10 11 12 |  \n", Some((1, 2)), &[0x10, 0x11, 0x12]);

    test!(
        b"0001 02 | \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          \n",
        Some((1, 2)),
        &rep!(&[0x10u8, 0x11, 0x12], 64)
    );

    test!(
        b"0001 02 | \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          \n",
        Some((1, 2)),
        &rep!(&[0x10u8, 0x11, 0x12], 192)
    );

    test!(
        b"0001 02 | \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 | \
          aaaaaa\n",
        Some((1, 2)),
        &rep!(&[0x10u8, 0x11, 0x12], 64)
    );

    test!(
        b"0001 02 | \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 | \
          bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\
          bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\
          bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\
          bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\
          bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\
          bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\
          bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\
          \n",
        Some((1, 2)),
        &rep!(&[0x10u8, 0x11, 0x12], 64)
    );

    // without tail '\n'
    test!(
        b"0001 02 | \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 ",
        Some((1, 2)),
        &rep!(&[0x10u8, 0x11, 0x12], 64)
    );

    test!(
        b"0001 02 | \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 \
          10 11 12 10 11 12 10 11 12 10 11 12 | \
          bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\
          bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\
          bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\
          bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\
          bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\
          bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\
          bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        Some((1, 2)),
        &rep!(&[0x10u8, 0x11, 0x12], 64)
    );
}

#[test]
fn test_text_parser_hex_multiline() {
    macro_rules! test {
        ( $input: expr, $ex_offset_and_spans: expr, $ex_arr: expr ) => {{
            let input = Box::new(MockSource::new($input));
            let mut parser = TextParser::new(input, &InoutFormat::from_str("xxx").unwrap());

            let mut offset_and_spans = Vec::new();
            let mut buf = Vec::new();
            while let Some((offset, span)) = parser.read_line(&mut buf).unwrap() {
                offset_and_spans.push((offset, span));
            }
            assert_eq!(&offset_and_spans, $ex_offset_and_spans);
            assert_eq!(&buf, $ex_arr);
        }};
    }

    test!(
        b"0001 02 | 01 02 03\n\
          0012 003\n\
          0023 00004 | \n\
          0034 5 | 11 12 13 |\n\
          0045 000006 | 21 22 23    |\n\
          0056 07",
        &[(0x01, 0x02), (0x12, 0x03), (0x23, 0x04), (0x34, 0x05), (0x45, 0x06), (0x56, 0x07)],
        &[0x01u8, 0x02, 0x03, 0x11, 0x12, 0x13, 0x21, 0x22, 0x23]
    );
}

#[test]
fn test_text_parser_multiline() {
    macro_rules! test {
        ( $input: expr, $ex_offset_and_spans: expr, $ex_arr: expr ) => {{
            let input = Box::new(MockSource::new($input));
            let mut parser = TextParser::new(input, &InoutFormat::from_str("xxx").unwrap());

            let mut offset_and_spans = Vec::new();
            let mut buf = Vec::new();
            while let Some((offset, span)) = parser.read_line(&mut buf).unwrap() {
                offset_and_spans.push((offset, span));
            }
            assert_eq!(&offset_and_spans, $ex_offset_and_spans);
            assert_eq!(&buf, $ex_arr);
        }};
    }

    test!(
        b"0001 02 | 01 02 03\n\
          0012 003\n\
          0023 00004 | \n\
          0034 5 | 11 12 13 |\n\
          0045 000006 | 21 22 23    |\n\
          0056 07",
        &[(0x01, 0x02), (0x12, 0x03), (0x23, 0x04), (0x34, 0x05), (0x45, 0x06), (0x56, 0x07)],
        &[0x01u8, 0x02, 0x03, 0x11, 0x12, 0x13, 0x21, 0x22, 0x23]
    );
}

#[test]
fn test_text_parser_hex_long_line() {
    // a long record split at arbitrary positions by RawStream, whose margin is filled with '\n'
    use crate::byte::RawStream;

    let elems: Vec<u8> = (0..1000).map(|i| (i * 7 + 3) as u8).collect();

    macro_rules! test {
        ( $tail: expr ) => {{
            let mut input = format!("0001 {:x} | ", elems.len());
            let body: Vec<String> = elems.iter().map(|x| format!("{:02x}", x)).collect();
            input.push_str(&body.join(" "));
            input.push_str($tail);
            input.push_str("0100 02 | 01 02\n");

            for _ in 0..100 {
                let src = Box::new(MockSource::new(input.as_bytes()));
                let src = Box::new(RawStream::new(src, 1, 0));
                let mut parser = TextParser::new(src, &InoutFormat::from_str("xxx").unwrap());

                let mut buf = Vec::new();
                assert_eq!(parser.read_line(&mut buf).unwrap(), Some((1, elems.len())));
                assert_eq!(&buf, &elems);

                buf.clear();
                assert_eq!(parser.read_line(&mut buf).unwrap(), Some((0x100, 2)));
                assert_eq!(&buf, &[1u8, 2]);
                assert_eq!(parser.read_line(&mut buf).unwrap(), None);
            }
        }};
    }

    test!("\n");
    test!(" \n");
    test!(" | abcdefghijklmnopqrstuvwxyz\n");
    test!("    | abcdefghijklmnopqrstuvwxyz\n");
}

// end of parser.rs
