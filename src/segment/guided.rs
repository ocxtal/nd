// @file file.rs
// @author Hajime Suzuki

use super::{Segment, SegmentStream};
use crate::byte::ByteStream;
use crate::params::BLOCK_SIZE;
use crate::text::parser::TextParser;
use crate::text::InoutFormat;
use anyhow::{anyhow, Result};

pub struct GuidedSlicer {
    src: Box<dyn ByteStream>,
    guide: TextParser,
    buf: Vec<u8>,
    segments: Vec<Segment>,
    pending: Option<(usize, usize)>, // a guide record (offset, span) not yet covered by the stream
    src_consumed: usize,
    max_consume: usize,
    last_offset: usize,
}

impl GuidedSlicer {
    pub fn new(src: Box<dyn ByteStream>, guide: Box<dyn ByteStream>) -> Self {
        GuidedSlicer {
            src,
            guide: TextParser::new(guide, &InoutFormat::from_str("xxx").unwrap()),
            buf: Vec::new(),
            segments: Vec::new(),
            pending: None,
            src_consumed: 0,
            max_consume: 0,
            last_offset: 0,
        }
    }

    fn next_record(&mut self) -> Result<Option<(usize, usize)>> {
        if let Some(record) = self.pending.take() {
            return Ok(Some(record));
        }

        self.buf.clear();
        let record = self.guide.read_line(&mut self.buf)?;
        if let Some((offset, _)) = record {
            if offset < self.last_offset {
                return Err(anyhow!(
                    "guide records must be sorted by their offsets (found {:x} after {:x})",
                    offset,
                    self.last_offset
                ));
            }
            self.last_offset = offset;
        }
        Ok(record)
    }

    fn extend_segment_buf(&mut self, is_eof: bool, bytes: usize) -> Result<()> {
        self.max_consume = bytes;

        let tail = self.src_consumed + bytes; // in absolute offset
        while let Some((offset, span)) = self.next_record()? {
            if !is_eof && offset + span > tail {
                self.max_consume = std::cmp::min(self.max_consume, offset - self.src_consumed);
                self.pending = Some((offset, span));
                break;
            }

            if offset < tail {
                self.segments.push(Segment {
                    pos: offset - self.src_consumed,
                    len: std::cmp::min(offset + span, tail) - offset,
                });
            }
        }
        Ok(())
    }
}

impl SegmentStream for GuidedSlicer {
    fn fill_segment_buf(&mut self) -> Result<(bool, usize, usize, usize)> {
        let pending_tail = self.pending.map_or(0, |(offset, span)| offset + span - self.src_consumed);
        let (is_eof, bytes) = self.src.fill_buf(std::cmp::max(BLOCK_SIZE, pending_tail))?;

        self.extend_segment_buf(is_eof, bytes)?;

        Ok((is_eof, bytes, self.segments.len(), self.max_consume))
    }

    fn as_slices(&self) -> (&[u8], &[Segment]) {
        let stream = self.src.as_slice();
        (stream, &self.segments)
    }

    fn consume(&mut self, bytes: usize) -> Result<(usize, usize)> {
        let bytes = std::cmp::min(bytes, self.max_consume);
        self.src.consume(bytes);

        let from = self.segments.partition_point(|x| x.pos < bytes);
        let to = self.segments.len();

        self.segments.copy_within(from..to, 0);
        self.segments.truncate(to - from);

        for s in &mut self.segments {
            s.pos -= bytes;
        }
        self.src_consumed += bytes;
        self.max_consume -= bytes;

        Ok((bytes, from))
    }
}

#[cfg(test)]
mod tests {
    use super::GuidedSlicer;
    use crate::byte::tester::*;
    use crate::segment::tester::*;
    use rand::Rng;

    fn gen_guide(max_len: usize, max_count: usize) -> (Vec<u8>, Vec<Segment>) {
        let mut rng = rand::thread_rng();

        let mut offset = 0;
        let mut v = Vec::new();

        while v.len() < max_count {
            let fwd = rng.gen_range(0..std::cmp::min(1024, (max_len + 1) / 2));
            let len = rng.gen_range(0..std::cmp::min(1024, (max_len + 1) / 2));

            offset += fwd;
            if offset >= max_len {
                break;
            }

            v.push(Segment {
                pos: offset,
                len: std::cmp::min(len, max_len - offset),
            });
        }

        v.sort_by_key(|x| (x.pos, x.len));

        let mut s = Vec::new();
        for x in &v {
            s.extend_from_slice(format!("{:x} {:x} | \n", x.pos, x.len).as_bytes());
        }

        (s, v)
    }

    macro_rules! test_impl {
        ( $inner: ident, $len: expr, $count: expr ) => {
            let mut rng = rand::thread_rng();
            let v = (0..$len).map(|_| rng.gen::<u8>()).collect::<Vec<u8>>();
            let (guide, segments) = gen_guide($len, $count);

            let bind = |x: &[u8]| -> Box<dyn SegmentStream> {
                let stream = Box::new(MockSource::new(x));
                let guide = Box::new(MockSource::new(&guide));
                Box::new(GuidedSlicer::new(stream, guide))
            };
            $inner(&v, &bind, &segments);
        };
    }

    macro_rules! test {
        ( $name: ident, $inner: ident ) => {
            #[test]
            fn $name() {
                test_impl!($inner, 0, 0);
                test_impl!($inner, 10, 0);
                test_impl!($inner, 10, 1);

                test_impl!($inner, 1000, 0);
                test_impl!($inner, 1000, 1000);

                // try longer, multiple times
                test_impl!($inner, 100000, 10);
                test_impl!($inner, 100000, 100);
                test_impl!($inner, 100000, 1000);
                test_impl!($inner, 100000, 10000);
            }
        };
    }

    test!(test_guided_all_at_once, test_segment_all_at_once);
    test!(test_guided_random_len, test_segment_random_len);
    test!(test_guided_occasional_consume, test_segment_occasional_consume);

    macro_rules! test_fixed_impl {
        ( $inner: ident, $len: expr, $guide: expr, $expected: expr ) => {
            let v = (0..$len).map(|x| x as u8).collect::<Vec<u8>>();
            let guide: &[u8] = $guide;
            let expected: Vec<Segment> = $expected.iter().map(|&(pos, len)| Segment { pos, len }).collect();

            let bind = |x: &[u8]| -> Box<dyn SegmentStream> {
                let stream = Box::new(MockSource::new(x));
                let guide = Box::new(MockSource::new(guide));
                Box::new(GuidedSlicer::new(stream, guide))
            };
            $inner(&v, &bind, &expected);
        };
    }

    macro_rules! test_fixed {
        ( $name: ident, $inner: ident ) => {
            #[test]
            fn $name() {
                let empty: [(usize, usize); 0] = [];

                // past the end
                test_fixed_impl!($inner, 10, b"e 2\n", empty);
                test_fixed_impl!($inner, 10, b"8 4\ne 2\n", [(8, 2)]);

                // crossing the end
                test_fixed_impl!($inner, 195, b"87 64\n", [(135, 60)]);
                test_fixed_impl!($inner, 1000, b"64 c8\n3e0 100\n", [(100, 200), (992, 8)]);
                test_fixed_impl!($inner, 1000, b"3e0 100\n3e8 2\n", [(992, 8)]);
            }
        };
    }

    test_fixed!(test_guided_fixed_all_at_once, test_segment_all_at_once);
    test_fixed!(test_guided_fixed_random_len, test_segment_random_len);
    test_fixed!(test_guided_fixed_occasional_consume, test_segment_occasional_consume);

    #[test]
    fn test_guided_unsorted() {
        let stream = Box::new(MockSource::new(&[0u8; 1000]));
        let guide = Box::new(MockSource::new(b"64 2\n10 2\n"));
        let mut src = GuidedSlicer::new(stream, guide);
        assert!(src.fill_segment_buf().is_err());
    }
}

// enf of file.rs
