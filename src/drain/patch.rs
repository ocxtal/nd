// @file patch.rs
// @author Hajime Suzuki

use crate::byte::{ByteStream, PatchStream, RawStream};
use crate::params::BLOCK_SIZE;
use crate::segment::SegmentStream;
use crate::text::{InoutFormat, TextFormatter};
use anyhow::{anyhow, Context, Result};
use std::io::Write;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::thread::JoinHandle;

struct BashPipe {
    child: Child,
}

struct BashPipeWriter {
    input: ChildStdin,
}

impl BashPipe {
    fn new(command: &str) -> Result<Self> {
        let child = Command::new("bash")
            .args(["-c", command])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .with_context(|| format!("failed to spawn the patch-back command \"{command}\""))?;
        Ok(BashPipe { child })
    }

    fn spawn_reader(&mut self) -> Result<RawStream> {
        let output = self
            .child
            .stdout
            .take()
            .context("failed to take stdout of the patch-back command")?;
        Ok(RawStream::new(Box::new(output), 1, 0))
    }

    fn spawn_writer(&mut self) -> Result<BashPipeWriter> {
        let input = self.child.stdin.take().context("failed to take stdin of the patch-back command")?;
        Ok(BashPipeWriter { input })
    }
}

impl BashPipeWriter {
    // returns false if the command closed its stdin
    fn write_all(&mut self, buf: &[u8]) -> Result<bool> {
        match self.input.write_all(buf) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
}

fn feed_patch(mut patch: Box<dyn SegmentStream>, formatter: TextFormatter, mut writer: BashPipeWriter) -> Result<()> {
    let mut buf = Vec::new();
    let mut offset = 0;
    let mut skip = 0; // #segments already formatted but not consumed

    loop {
        let (is_eof, bytes, count, max_consume) = patch.fill_segment_buf()?;
        if is_eof && bytes == 0 {
            break;
        }

        let (stream, segments) = patch.as_slices();
        formatter.format_segments(offset, stream, &segments[skip..count], &mut buf)?;
        skip = count;

        let (bytes, count) = patch.consume(max_consume)?;
        skip -= count;
        offset += bytes;

        if buf.len() >= BLOCK_SIZE {
            if !writer.write_all(&buf)? {
                return Ok(());
            }
            buf.clear();
        }
    }

    writer.write_all(&buf)?;
    Ok(())
    // writer is dropped here, closing the stdin of the command
}

pub struct PatchDrain {
    patch: PatchStream,
    pipe: BashPipe,
    thread: Option<JoinHandle<Result<()>>>,
}

impl PatchDrain {
    pub fn new(
        patch: Box<dyn SegmentStream>,
        original: Box<dyn ByteStream>,
        command: &str,
        out_format: &InoutFormat,
        patch_format: &InoutFormat,
    ) -> Result<Self> {
        let mut pipe = BashPipe::new(command)?;
        let writer = pipe.spawn_writer()?;
        let formatter = TextFormatter::new(out_format, (0, 0));

        let thread = std::thread::spawn(move || feed_patch(patch, formatter, writer));

        let reader = pipe.spawn_reader()?;
        let patch = PatchStream::new(original, Box::new(reader), patch_format)?;

        Ok(PatchDrain {
            patch,
            pipe,
            thread: Some(thread),
        })
    }

    fn finish(&mut self) -> Result<()> {
        let thread = match self.thread.take() {
            Some(thread) => thread,
            None => return Ok(()),
        };

        // read out the rest of the output of the command so that it won't be blocked on writing to its stdout
        self.patch.skip_remaining_patches()?;

        thread
            .join()
            .map_err(|_| anyhow!("the thread feeding the patch-back command panicked"))??;
        self.pipe.child.wait()?;
        Ok(())
    }
}

impl ByteStream for PatchDrain {
    fn fill_buf(&mut self, request: usize) -> Result<(bool, usize)> {
        let (is_eof, bytes) = self.patch.fill_buf(request)?;
        if is_eof {
            self.finish()?;
        }
        Ok((is_eof, bytes))
    }

    fn as_slice(&self) -> &[u8] {
        self.patch.as_slice()
    }

    fn consume(&mut self, amount: usize) {
        self.patch.consume(amount)
    }
}

// end of patch.rs
