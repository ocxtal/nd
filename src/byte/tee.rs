// @file tee.rs
// @author Hajime Suzuki

use crate::byte::ByteStream;
use crate::filluninit::FillUninit;
use crate::params::BLOCK_SIZE;
use crate::streambuf::StreamBuf;
use anyhow::{anyhow, Result};
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use tempfile::SpooledTempFile;

struct CacheState {
    file: SpooledTempFile,
    written: usize,
    closed: bool,                      // set when the writer (TeeStream) is dropped
    rest: Option<Box<dyn ByteStream>>, // the source handed over from the writer on drop
}

struct Cache {
    state: Mutex<CacheState>,
    cond: Condvar,
}

impl Cache {
    fn lock(&self) -> MutexGuard<'_, CacheState> {
        // the state is kept consistent even if the other side panicked
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub struct TeeStream {
    src: Option<Box<dyn ByteStream>>,
    cache: Arc<Cache>,
}

pub struct TeeStreamReader {
    cache: Arc<Cache>,
    buf: StreamBuf,
    offset: usize,
}

impl TeeStream {
    pub fn new(src: Box<dyn ByteStream>) -> Self {
        let state = CacheState {
            file: SpooledTempFile::new(128 * BLOCK_SIZE),
            written: 0,
            closed: false,
            rest: None,
        };

        TeeStream {
            src: Some(src),
            cache: Arc::new(Cache {
                state: Mutex::new(state),
                cond: Condvar::new(),
            }),
        }
    }

    pub fn spawn_reader(&self) -> TeeStreamReader {
        TeeStreamReader {
            cache: Arc::clone(&self.cache),
            buf: StreamBuf::new(),
            offset: 0,
        }
    }
}

impl ByteStream for TeeStream {
    fn fill_buf(&mut self, request: usize) -> Result<(bool, usize)> {
        self.src.as_mut().unwrap().fill_buf(request)
    }

    fn as_slice(&self) -> &[u8] {
        self.src.as_ref().unwrap().as_slice()
    }

    fn consume(&mut self, bytes: usize) {
        let src = self.src.as_mut().unwrap();
        let stream = src.as_slice();
        debug_assert!(stream.len() >= bytes);

        {
            let mut cache = self.cache.lock();

            // the reader moves the shared cursor; always append at the tail
            cache.file.seek(SeekFrom::End(0)).unwrap();
            cache.file.write_all(&stream[..bytes]).unwrap();
            cache.written += bytes;
        }
        self.cache.cond.notify_all();

        src.consume(bytes);
    }
}

impl Drop for TeeStream {
    fn drop(&mut self) {
        // the downstream may stop before the end of the source (e.g. `--slice 0..4`);
        // hand the unconsumed part of the source over to the reader
        {
            let mut cache = self.cache.lock();
            cache.rest = self.src.take();
            cache.closed = true;
        }
        self.cache.cond.notify_all();
    }
}

impl ByteStream for TeeStreamReader {
    fn fill_buf(&mut self, request: usize) -> Result<(bool, usize)> {
        // catching up with the writer is not EOF. we block until the writer appends more or is
        // dropped, but only when we have nothing to return; otherwise we return what we have
        // (blocking there may deadlock the patch-back drain).
        let mut has_data = self.buf.len() > 0;
        let mut caught_up = false;

        let (is_eof, len) = self.buf.fill_buf(request, |_, buf| {
            let mut cache = self.cache.lock();

            while self.offset >= cache.written && !cache.closed {
                if has_data {
                    // pretend EOF to break the fill loop; cleared below
                    caught_up = true;
                    return Ok(true);
                }
                cache = self.cache.cond.wait(cache).unwrap_or_else(|e| e.into_inner());
            }

            if self.offset < cache.written {
                let len = std::cmp::min(cache.written - self.offset, BLOCK_SIZE);
                cache.file.seek(SeekFrom::Start(self.offset as u64))?;

                let len = buf.fill_uninit(len, |buf| Ok(cache.file.read(buf)?))?;
                if len == 0 {
                    return Err(anyhow!("failed to read the cached stream."));
                }
                self.offset += len;
                has_data = true;
                return Ok(false);
            }

            // the writer is gone and the cache is exhausted; forward the rest of the source
            let rest = match cache.rest.as_mut() {
                Some(rest) => rest,
                None => return Ok(true),
            };
            let (is_eof, len) = rest.fill_buf(BLOCK_SIZE)?;
            buf.extend_from_slice(&rest.as_slice()[..len]);
            rest.consume(len);
            self.offset += len;
            has_data = has_data || len > 0;

            Ok(is_eof)
        })?;

        if caught_up {
            self.buf.clear_eof();
            return Ok((false, len));
        }
        Ok((is_eof, len))
    }

    fn as_slice(&self) -> &[u8] {
        self.buf.as_slice()
    }

    fn consume(&mut self, amount: usize) {
        self.buf.consume(amount);
    }
}

#[cfg(test)]
mod tests {
    use super::TeeStream;
    use crate::byte::tester::*;

    macro_rules! test_through {
        ( $name: ident, $inner: ident ) => {
            #[test]
            fn $name() {
                let mut rng = rand::rng();
                let pattern = (0..32 * 1024).map(|_| rng.random::<u8>()).collect::<Vec<u8>>();

                $inner(TeeStream::new(Box::new(MockSource::new(&pattern))), &pattern);
            }
        };
    }

    test_through!(test_tee_through_random_len, test_stream_random_len);
    test_through!(test_tee_through_random_consume, test_stream_random_consume);
    test_through!(test_tee_through_all_at_once, test_stream_all_at_once);

    fn forward(stream: &mut TeeStream, len: usize) -> usize {
        let mut rng = rand::rng();
        let mut offset = 0;
        while offset < len {
            let (is_eof, bytes) = stream.fill_buf(1).unwrap();
            if is_eof && bytes == 0 {
                break;
            }
            let bytes = rng.random_range(1..=bytes);
            stream.consume(bytes);
            offset += bytes;
        }
        offset
    }

    macro_rules! test_cache_all {
        ( $name: ident, $inner: ident ) => {
            #[test]
            fn $name() {
                let mut rng = rand::rng();
                let pattern = (0..32 * 1024).map(|_| rng.random::<u8>()).collect::<Vec<u8>>();

                let mut stream = TeeStream::new(Box::new(MockSource::new(&pattern)));
                forward(&mut stream, usize::MAX);

                let reader = stream.spawn_reader();
                drop(stream);
                $inner(reader, &pattern);
            }
        };
    }

    test_cache_all!(test_tee_reader_random_len, test_stream_random_len);
    test_cache_all!(test_tee_reader_random_consume, test_stream_random_consume);
    test_cache_all!(test_tee_reader_all_at_once, test_stream_all_at_once);

    macro_rules! test_cache_partial {
        ( $name: ident, $inner: ident ) => {
            #[test]
            fn $name() {
                let mut rng = rand::rng();
                let pattern = (0..32 * 1024).map(|_| rng.random::<u8>()).collect::<Vec<u8>>();

                macro_rules! test_cache_partial_impl {
                    ( $len: expr ) => {{
                        let mut stream = TeeStream::new(Box::new(MockSource::new(&pattern)));
                        forward(&mut stream, $len);

                        let reader = stream.spawn_reader();
                        drop(stream);
                        $inner(reader, &pattern);
                    }};
                }

                test_cache_partial_impl!(0);
                test_cache_partial_impl!(1);
                test_cache_partial_impl!(100);
                test_cache_partial_impl!(3 * BLOCK_SIZE);
                test_cache_partial_impl!(10000);
            }
        };
    }

    test_cache_partial!(test_tee_reader_partial_random_len, test_stream_random_len);
    test_cache_partial!(test_tee_reader_partial_random_consume, test_stream_random_consume);
    test_cache_partial!(test_tee_reader_partial_all_at_once, test_stream_all_at_once);

    #[test]
    fn test_tee_reader_interleaved() {
        let mut rng = rand::rng();
        let pattern = (0..32 * 1024).map(|_| rng.random::<u8>()).collect::<Vec<u8>>();

        let mut stream = TeeStream::new(Box::new(MockSource::new(&pattern)));
        let mut reader = stream.spawn_reader();

        let mut v = Vec::new();
        for _ in 0..20 {
            forward(&mut stream, 4 * BLOCK_SIZE);

            let (is_eof, len) = reader.fill_buf(1).unwrap();
            assert!(!is_eof);

            let len = std::cmp::min(len, BLOCK_SIZE / 2);
            v.extend_from_slice(&reader.as_slice()[..len]);
            reader.consume(len);
        }
        drop(stream);

        let offset = v.len();
        assert_eq!(&v, &pattern[..offset]);
        test_stream_random_len(reader, &pattern[offset..]);
    }

    macro_rules! test_cache_threaded {
        ( $name: ident, $inner: ident ) => {
            #[test]
            fn $name() {
                let mut rng = rand::rng();
                let pattern = (0..256 * 1024).map(|_| rng.random::<u8>()).collect::<Vec<u8>>();

                let mut stream = TeeStream::new(Box::new(MockSource::new(&pattern)));
                let reader = stream.spawn_reader();

                let thread = std::thread::spawn(move || {
                    let mut rng = rand::rng();
                    loop {
                        let (is_eof, len) = stream.fill_buf(1).unwrap();
                        if is_eof && len == 0 {
                            break;
                        }
                        stream.consume(rng.random_range(1..=len));
                        if rng.random_range(0..64) == 0 {
                            std::thread::yield_now();
                        }
                    }
                });

                $inner(reader, &pattern);
                thread.join().unwrap();
            }
        };
    }

    test_cache_threaded!(test_tee_reader_threaded_random_len, test_stream_random_len);
    test_cache_threaded!(test_tee_reader_threaded_random_consume, test_stream_random_consume);
    test_cache_threaded!(test_tee_reader_threaded_all_at_once, test_stream_all_at_once);
}

// end of tee.rs
