// @file mod.rs
// @author Hajime Suzuki
// @brief formatter implementations

mod dec;
mod hex;

use self::dec::format_dec_single;
use self::hex::{format_hex_body, format_hex_single, format_mosaic};
use super::unpacker::Unpacker;
use super::{ColumnFormat, InoutFormat};
use crate::filluninit::FillUninit;
use crate::segment::Segment;
use anyhow::Result;

fn format_segments_binary(_offset: usize, _min_width: usize, stream: &[u8], segments: &[Segment], buf: &mut Vec<u8>) {
    for s in segments {
        buf.fill_uninit(s.len, |dst: &mut [u8]| {
            let src = &stream[s.as_range()];
            unsafe { std::ptr::copy_nonoverlapping(src.as_ptr(), dst.as_mut_ptr(), s.len) };
            Ok(s.len)
        })
        .unwrap();
    }
}

fn format_header_hh(dst: &mut [u8], offset: usize, len: usize) -> usize {
    let len_active_bytes = 8 - ((len | 0xffff).leading_zeros() as usize) / 8;
    let len_cols = 2 * len_active_bytes;

    format_hex_single(dst, offset, 6);
    format_hex_single(&mut dst[13..], len, len_active_bytes);
    dst[14 + len_cols] = b'|';
    dst[15 + len_cols] = b' ';

    16 + len_cols
}

unsafe fn format_line_hhh(dst: &mut [u8], src: &[u8], offset: usize, width: usize) -> usize {
    let mut dst = dst;
    let p = format_header_hh(dst, offset, src.len());

    // body
    let (body, rem) = dst[p..].split_at_mut(3 * width);
    format_hex_body(body, src);
    dst = rem;

    let (delim, rem) = dst.split_at_mut(2);
    delim[0] = b'|';
    delim[1] = b' ';
    dst = rem;

    // mosaic
    let (mosaic, rem) = dst.split_at_mut(width);
    format_mosaic(mosaic, src);
    dst = rem;
    dst[0] = b'\n';

    if src.len() < width {
        // unlikely
        for i in src.len()..width {
            body[3 * i] = b' ';
            body[3 * i + 1] = b' ';
            body[3 * i + 2] = b' ';
            mosaic[i] = b' ';
        }
    }

    p + 3 + 4 * width
}

fn format_segments_hhh(offset: usize, min_width: usize, stream: &[u8], segments: &[Segment], buf: &mut Vec<u8>) {
    // TODO: unroll the loop
    for s in segments {
        let src = &stream[s.as_range()];

        let len = std::cmp::max(min_width, s.len);
        let reserve = 4 * ((len + 15) & !15) + 8 * 32;

        buf.fill_uninit(reserve, |dst: &mut [u8]| {
            let offset = offset + s.pos;
            let len = unsafe { format_line_hhh(dst, src, offset, s.len.max(min_width)) };
            Ok(len)
        })
        .unwrap();
    }
}

fn format_header_dd(dst: &mut [u8], offset: usize, len: usize) -> usize {
    // p is the current offset in the dst buffer
    let mut p = 0;
    p += format_dec_single(&mut dst[p..], offset);
    p += format_dec_single(&mut dst[p..], len);
    dst[p] = b'|';
    dst[p + 1] = b' ';

    p + 2
}

unsafe fn format_line_ddh(dst: &mut [u8], src: &[u8], offset: usize, width: usize) -> usize {
    let mut dst = dst;
    let p = format_header_dd(dst, offset, src.len());

    // body
    let (body, rem) = dst[p..].split_at_mut(3 * width);
    format_hex_body(body, src);
    dst = rem;

    let (delim, rem) = dst.split_at_mut(2);
    delim[0] = b'|';
    delim[1] = b' ';
    dst = rem;

    // mosaic
    let (mosaic, rem) = dst.split_at_mut(width);
    format_mosaic(mosaic, src);
    dst = rem;
    dst[0] = b'\n';

    if src.len() < width {
        // unlikely
        for i in src.len()..width {
            body[3 * i] = b' ';
            body[3 * i + 1] = b' ';
            body[3 * i + 2] = b' ';
            mosaic[i] = b' ';
        }
    }

    p + 3 + 4 * width
}

fn format_segments_ddh(offset: usize, min_width: usize, stream: &[u8], segments: &[Segment], buf: &mut Vec<u8>) {
    for s in segments {
        let src = &stream[s.as_range()];

        let len = std::cmp::max(min_width, s.len);
        let reserve = 4 * ((len + 15) & !15) + 8 * 32;

        buf.fill_uninit(reserve, |dst: &mut [u8]| {
            let offset = offset + s.pos;
            let len = unsafe { format_line_ddh(dst, src, offset, s.len.max(min_width)) };
            Ok(len)
        })
        .unwrap();
    }
}

fn format_segments_struct(
    format_header: FormatHeader,
    unpacker: &Unpacker,
    offset: usize,
    stream: &[u8],
    segments: &[Segment],
    buf: &mut Vec<u8>,
) -> Result<()> {
    for s in segments {
        let src = &stream[s.as_range()];

        // the SIMD formatters may write past the end
        buf.fill_uninit(64, |dst: &mut [u8]| Ok(format_header(dst, offset + s.pos, s.len)))?;
        unpacker.unpack(src, buf)?;
        buf.extend_from_slice(b" | ");
        buf.fill_uninit(src.len() + 16, |dst: &mut [u8]| Ok(format_mosaic(dst, src)))?;
        buf.push(b'\n');
    }
    Ok(())
}

type FormatSegments = fn(usize, usize, &[u8], &[Segment], &mut Vec<u8>);
type FormatHeader = fn(&mut [u8], usize, usize) -> usize;

enum Formatter {
    Array(FormatSegments),
    Struct(FormatHeader, Unpacker),
}

pub struct TextFormatter {
    formatter: Formatter,
    offset: (usize, usize),
    min_width: usize,
}

impl TextFormatter {
    pub fn new(format: &InoutFormat, offset: (usize, usize)) -> Self {
        use ColumnFormat::*;

        let formatter = if format.is_binary() {
            Formatter::Array(format_segments_binary)
        } else {
            match (&format.offset, &format.span, &format.body) {
                (Hexadecimal, Hexadecimal, Hexadecimal) => Formatter::Array(format_segments_hhh),
                (None, None, Hexadecimal) => Formatter::Array(format_segments_hhh),
                (Decimal, Decimal, Hexadecimal) => Formatter::Array(format_segments_ddh),
                (Hexadecimal, Hexadecimal, Struct(sig)) => Formatter::Struct(format_header_hh, Unpacker::new(sig).unwrap()),
                (None, None, Struct(sig)) => Formatter::Struct(format_header_hh, Unpacker::new(sig).unwrap()),
                (Decimal, Decimal, Struct(sig)) => Formatter::Struct(format_header_dd, Unpacker::new(sig).unwrap()),
                _ => panic!("unsupported formatters: {:?}, {:?}, {:?}", format.offset, format.span, format.body),
            }
        };

        TextFormatter {
            formatter,
            offset,
            min_width: format.cols,
        }
    }

    pub fn format_segments(&self, offset: usize, stream: &[u8], segments: &[Segment], buf: &mut Vec<u8>) -> Result<()> {
        let offset = self.offset.0 + offset;
        match &self.formatter {
            Formatter::Array(format_segments) => {
                format_segments(offset, self.min_width, stream, segments, buf);
                Ok(())
            }
            Formatter::Struct(format_header, unpacker) => format_segments_struct(*format_header, unpacker, offset, stream, segments, buf),
        }
    }
}

// end of mod.rs
