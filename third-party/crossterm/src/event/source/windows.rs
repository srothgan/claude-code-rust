use std::collections::VecDeque;
use std::time::Duration;

use crossterm_winapi::{Console, Handle, InputRecord};

use crate::event::{
    sys::windows::{parse::MouseButtonsPressed, poll::WinApiPoll},
    Event,
};

#[cfg(feature = "event-stream")]
use crate::event::sys::Waker;
use crate::event::{
    source::EventSource,
    sys::windows::parse::{handle_key_event, handle_mouse_event},
    timeout::PollTimeout,
    InternalEvent,
};

pub(crate) struct WindowsEventSource {
    console: Console,
    poll: WinApiPoll,
    surrogate_buffer: Option<u16>,
    mouse_buttons_pressed: MouseButtonsPressed,
    /// Records already taken from the console by one `ReadConsoleInputW` call.
    /// Each console call is a round trip to the console host, so reading one
    /// record per wait made large pastes cost several round trips per key.
    pending_records: VecDeque<InputRecord>,
}

impl WindowsEventSource {
    pub(crate) fn new() -> std::io::Result<WindowsEventSource> {
        let console = Console::from(Handle::current_in_handle()?);
        Ok(WindowsEventSource {
            console,

            #[cfg(not(feature = "event-stream"))]
            poll: WinApiPoll::new(),
            #[cfg(feature = "event-stream")]
            poll: WinApiPoll::new()?,

            surrogate_buffer: None,
            mouse_buttons_pressed: MouseButtonsPressed::default(),
            pending_records: VecDeque::new(),
        })
    }
}

impl EventSource for WindowsEventSource {
    fn try_read(&mut self, timeout: Option<Duration>) -> std::io::Result<Option<InternalEvent>> {
        let poll_timeout = PollTimeout::new(timeout);

        loop {
            while let Some(record) = self.pending_records.pop_front() {
                if let Some(event) = self.convert_record(record) {
                    return Ok(Some(InternalEvent::Event(event)));
                }
            }

            if let Some(event_ready) = self.poll.poll(poll_timeout.leftover())? {
                if event_ready {
                    // Reads every record that is ready now; returns empty when none are.
                    self.pending_records
                        .extend(self.console.read_console_input()?);
                    if !self.pending_records.is_empty() {
                        continue;
                    }
                }
            }

            if poll_timeout.elapsed() {
                return Ok(None);
            }
        }
    }

    #[cfg(feature = "event-stream")]
    fn waker(&self) -> Waker {
        self.poll.waker()
    }
}

impl WindowsEventSource {
    fn convert_record(&mut self, record: InputRecord) -> Option<Event> {
        match record {
            InputRecord::KeyEvent(record) => handle_key_event(record, &mut self.surrogate_buffer),
            InputRecord::MouseEvent(record) => {
                let mouse_event = handle_mouse_event(record, &self.mouse_buttons_pressed);
                self.mouse_buttons_pressed = MouseButtonsPressed {
                    left: record.button_state.left_button(),
                    right: record.button_state.right_button(),
                    middle: record.button_state.middle_button(),
                };

                mouse_event
            }
            InputRecord::WindowBufferSizeEvent(record) => {
                // windows starts counting at 0, unix at 1, add one to replicate unix behaviour.
                Some(Event::Resize(
                    (record.size.x as i32 + 1) as u16,
                    (record.size.y as i32 + 1) as u16,
                ))
            }
            InputRecord::FocusEvent(record) => {
                let event = if record.set_focus {
                    Event::FocusGained
                } else {
                    Event::FocusLost
                };
                Some(event)
            }
            _ => None,
        }
    }
}
