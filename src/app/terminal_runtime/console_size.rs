// SPDX-License-Identifier: Apache-2.0

//! Terminal size reads. The main loop and every drawing step read the size. On Windows,
//! crossterm opens `CONOUT$` for each read, which costs as much as the read itself, so the
//! console handle is kept for the thread.

/// The terminal size in columns and rows.
#[cfg(windows)]
pub(crate) fn terminal_size() -> std::io::Result<(u16, u16)> {
    use crossterm_winapi::ScreenBuffer;
    use std::cell::RefCell;

    thread_local! {
        static SCREEN: RefCell<Option<ScreenBuffer>> = const { RefCell::new(None) };
    }

    // Without ANSI support crossterm switches screen buffers for the alternate screen, and a
    // kept handle would still point at the old buffer.
    if !crossterm::ansi_support::supports_ansi() {
        return crossterm::terminal::size();
    }
    SCREEN.with_borrow_mut(|screen| {
        let info = match screen {
            Some(buffer) => buffer.info(),
            None => ScreenBuffer::current().and_then(|buffer| {
                let info = buffer.info();
                *screen = Some(buffer);
                info
            }),
        };
        let Ok(info) = info else {
            *screen = None;
            return crossterm::terminal::size();
        };
        // Windows counts from 0; add one like crossterm does.
        let size = info.terminal_size();
        Ok((cell_count(size.width), cell_count(size.height)))
    })
}

#[cfg(windows)]
fn cell_count(last_index: i16) -> u16 {
    u16::try_from(i32::from(last_index) + 1).unwrap_or(0)
}

/// The terminal size in columns and rows.
#[cfg(not(windows))]
pub(crate) fn terminal_size() -> std::io::Result<(u16, u16)> {
    crossterm::terminal::size()
}

#[cfg(test)]
mod tests {
    #[test]
    fn matches_crossterm_when_a_console_is_attached() {
        let Ok(expected) = crossterm::terminal::size() else {
            return;
        };
        assert_eq!(super::terminal_size().unwrap(), expected);
        assert_eq!(super::terminal_size().unwrap(), expected, "a kept handle reads the same size");
    }
}
