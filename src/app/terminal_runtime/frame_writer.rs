// SPDX-License-Identifier: Apache-2.0

//! Stdout for the chat terminal. Std's stdout is line buffered with a 1 KiB buffer, so one drawn
//! frame reaches the terminal in many writes, and each write on the Windows console is a
//! `WriteConsoleW` call with a UTF-16 conversion. While a frame is open this writer collects
//! everything written to it and, when the outermost frame ends, writes it at once as one
//! synchronized update. Nested frames join the outermost one, so a pass that clears and then
//! draws reaches the terminal as a single update.

use std::cell::RefCell;
use std::io::{self, Write};

/// Frames larger than this release their buffer afterwards, so one transcript replay does not
/// keep megabytes allocated for the rest of the session.
const RETAINED_FRAME_CAPACITY: usize = 1 << 20;

/// Begin and end synchronized update (mode 2026), as crossterm's `SynchronizedUpdate` writes them.
const BEGIN_SYNCHRONIZED_UPDATE: &[u8] = b"\x1b[?2026h";
const END_SYNCHRONIZED_UPDATE: &[u8] = b"\x1b[?2026l";

/// Collects writes while at least one frame is open and passes them through otherwise.
pub(super) struct FrameBuffer<W: Write> {
    sink: W,
    depth: usize,
    bytes: Vec<u8>,
}

impl<W: Write> FrameBuffer<W> {
    /// A buffer whose outermost frames each reach the sink as one synchronized update.
    pub(super) fn synchronized(sink: W) -> Self {
        Self { sink, depth: 0, bytes: Vec::new() }
    }

    pub(super) fn begin(&mut self) {
        if self.depth == 0 {
            self.bytes.extend_from_slice(BEGIN_SYNCHRONIZED_UPDATE);
        }
        self.depth += 1;
    }

    /// Closes a frame. Closing the outermost frame writes everything it collected as one
    /// synchronized update. A frame that collected nothing writes nothing.
    pub(super) fn end(&mut self) -> io::Result<()> {
        if self.depth == 0 {
            return Ok(());
        }
        self.depth -= 1;
        if self.depth > 0 {
            return Ok(());
        }
        if self.bytes.len() == BEGIN_SYNCHRONIZED_UPDATE.len() {
            self.bytes.clear();
            return Ok(());
        }
        self.bytes.extend_from_slice(END_SYNCHRONIZED_UPDATE);
        let result = self.sink.write_all(&self.bytes).and_then(|()| self.sink.flush());
        if self.bytes.capacity() > RETAINED_FRAME_CAPACITY {
            self.bytes = Vec::new();
        } else {
            self.bytes.clear();
        }
        result
    }

    #[cfg(test)]
    pub(super) fn sink(&self) -> &W {
        &self.sink
    }
}

impl<W: Write> Write for FrameBuffer<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.depth == 0 {
            return self.sink.write(buf);
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.depth == 0 { self.sink.flush() } else { Ok(()) }
    }
}

/// Process stdout that reports each write to the opt-in perf trace.
struct CountingStdout(io::Stdout);

impl Write for CountingStdout {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let written = self.0.write(buf)?;
        crate::perf_trace::count_stdout_write(written);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

thread_local! {
    static STDOUT_FRAME: RefCell<FrameBuffer<CountingStdout>> =
        RefCell::new(FrameBuffer::synchronized(CountingStdout(io::stdout())));
}

/// Stdout through the thread's frame buffer. Writes outside an open frame go straight to stdout.
#[derive(Clone, Copy, Default)]
pub(crate) struct FrameWriter;

impl Write for FrameWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        STDOUT_FRAME.with_borrow_mut(|frame| frame.write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        STDOUT_FRAME.with_borrow_mut(FrameBuffer::flush)
    }
}

/// An open stdout frame: one synchronized update when it is the outermost frame. Dropping it
/// without `finish`, for example during a panic, still writes the collected bytes so later
/// output is not held back.
pub(super) struct StdoutFrame {
    open: bool,
}

impl StdoutFrame {
    /// Opens a frame when the terminal takes ANSI sequences. A legacy Windows console runs some
    /// commands as `WinAPI` calls between writes, so buffering there would reorder the output.
    pub(super) fn begin() -> Self {
        let open = ansi_supported();
        if open {
            STDOUT_FRAME.with_borrow_mut(FrameBuffer::begin);
        }
        Self { open }
    }

    pub(super) fn finish(mut self) -> io::Result<()> {
        self.close()
    }

    fn close(&mut self) -> io::Result<()> {
        if !std::mem::take(&mut self.open) {
            return Ok(());
        }
        STDOUT_FRAME.with_borrow_mut(FrameBuffer::end)
    }
}

impl Drop for StdoutFrame {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

#[cfg(windows)]
fn ansi_supported() -> bool {
    crossterm::ansi_support::supports_ansi()
}

#[cfg(not(windows))]
fn ansi_supported() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::FrameBuffer;
    use crossterm::SynchronizedUpdate;
    use ratatui::backend::CrosstermBackend;
    use ratatui::layout::Rect;
    use ratatui::widgets::Paragraph;
    use ratatui::{Terminal, TerminalOptions, Viewport};
    use std::io::{self, LineWriter, Write};

    /// Records every write call the terminal would receive.
    #[derive(Debug, Default)]
    struct WriteLog {
        writes: Vec<Vec<u8>>,
        flushes: usize,
    }

    impl WriteLog {
        fn bytes(&self) -> Vec<u8> {
            self.writes.concat()
        }
    }

    impl Write for WriteLog {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.writes.push(buf.to_vec());
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            self.flushes += 1;
            Ok(())
        }
    }

    fn draw_frame(writer: impl Write, area: Rect, text: &str) {
        let mut terminal = Terminal::with_options(
            CrosstermBackend::new(writer),
            TerminalOptions { viewport: Viewport::Fixed(area) },
        )
        .unwrap();
        terminal.draw(|frame| frame.render_widget(Paragraph::new(text), area)).unwrap();
    }

    fn screen_text(area: Rect, row: usize) -> String {
        (0..area.height)
            .map(|y| {
                let line = format!("row {row}.{y} ");
                line.repeat(usize::from(area.width) / line.len() + 1)[..usize::from(area.width)]
                    .to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn writes_pass_through_outside_a_frame() {
        let mut buffer = FrameBuffer::synchronized(WriteLog::default());
        buffer.write_all(b"before").unwrap();
        buffer.flush().unwrap();
        assert_eq!(buffer.sink().writes, [b"before".to_vec()]);
        assert_eq!(buffer.sink().flushes, 1);
    }

    #[test]
    fn nested_frames_write_once_in_order_when_the_outermost_ends() {
        let mut buffer = FrameBuffer::synchronized(WriteLog::default());
        buffer.begin();
        buffer.write_all(b"one ").unwrap();
        buffer.begin();
        buffer.write_all(b"two ").unwrap();
        buffer.flush().unwrap();
        buffer.end().unwrap();
        assert!(buffer.sink().writes.is_empty(), "an inner frame must not write");
        buffer.write_all(b"three").unwrap();
        buffer.end().unwrap();
        assert_eq!(buffer.sink().writes, [b"[?2026hone two three[?2026l".to_vec()]);
        assert_eq!(buffer.sink().flushes, 1);

        buffer.end().unwrap();
        buffer.write_all(b" after").unwrap();
        assert_eq!(buffer.sink().bytes(), b"[?2026hone two three[?2026l after");
    }

    #[test]
    fn a_frame_that_wrote_nothing_reaches_the_terminal_as_nothing() {
        let mut buffer = FrameBuffer::synchronized(WriteLog::default());
        buffer.begin();
        buffer.begin();
        buffer.end().unwrap();
        buffer.end().unwrap();
        assert!(buffer.sink().writes.is_empty());
        assert_eq!(buffer.sink().flushes, 0);

        buffer.begin();
        buffer.write_all(b"next").unwrap();
        buffer.end().unwrap();
        assert_eq!(buffer.sink().bytes(), b"[?2026hnext[?2026l");
    }

    #[test]
    fn a_synchronized_frame_reaches_the_terminal_as_one_write_with_the_same_bytes() {
        let area = Rect::new(0, 0, 120, 40);
        let text = screen_text(area, 1);

        // Std's stdout: a 1 KiB line writer.
        let mut line_buffered = LineWriter::new(WriteLog::default());
        line_buffered.sync_update(|out| draw_frame(out, area, &text)).unwrap();
        let line_buffered = line_buffered.into_inner().unwrap();

        // The frame owner writes crossterm's synchronized update markers itself.
        let mut framed = FrameBuffer::synchronized(WriteLog::default());
        framed.begin();
        draw_frame(&mut framed, area, &text);
        framed.end().unwrap();
        let framed = framed.sink();

        println!(
            "120x40 frame: {} bytes, {} writes line buffered, {} framed",
            framed.bytes().len(),
            line_buffered.writes.len(),
            framed.writes.len()
        );
        assert_eq!(framed.bytes(), line_buffered.bytes());
        assert_eq!(framed.writes.len(), 1);
        assert!(line_buffered.writes.len() > 4);
    }

    #[test]
    fn a_large_frame_releases_its_buffer() {
        let mut buffer = FrameBuffer::synchronized(io::sink());
        buffer.begin();
        buffer.write_all(&vec![b'x'; super::RETAINED_FRAME_CAPACITY + 1]).unwrap();
        buffer.end().unwrap();
        assert_eq!(buffer.bytes.capacity(), 0);

        buffer.begin();
        buffer.write_all(b"small").unwrap();
        buffer.end().unwrap();
        assert!(buffer.bytes.capacity() > 0, "small frames keep their buffer");
    }
}
