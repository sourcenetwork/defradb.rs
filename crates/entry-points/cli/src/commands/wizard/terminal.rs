//! The terminal the wizard draws on and reads keys from.

use std::io::{self, Stdout, Write};

use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{
    DisableBracketedPaste, EnableBracketedPaste, Event, EventStream, KeyCode, KeyEvent,
    KeyEventKind, KeyModifiers,
};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, Clear, ClearType};
use crossterm::{execute, queue};
use futures::StreamExt;

use super::widget::Key;
use crate::error::Result;

/// Something the terminal reported.
pub(super) enum Input {
    Key(Key),
    /// The window changed size; the screen is drawn again.
    Redraw,
}

/// The terminal in raw mode, restored when dropped.
pub(super) struct Terminal {
    out: Stdout,
    events: EventStream,
}

impl Terminal {
    pub(super) fn open() -> Result<Self> {
        enable_raw_mode()?;
        let mut out = io::stdout();
        if let Err(error) = execute!(out, EnableBracketedPaste, Hide) {
            let _ = disable_raw_mode();
            return Err(error.into());
        }
        Ok(Self {
            out,
            events: EventStream::new(),
        })
    }

    /// The width a screen is laid out at in this terminal, as wide as it is
    /// up to Go's width; Go's width if the terminal does not say.
    pub(super) fn width(&self) -> usize {
        crossterm::terminal::size()
            .map(|(columns, _)| super::render::width_for(columns))
            .unwrap_or(super::render::WIDTH)
    }

    /// How many rows the terminal has, or 0 when it reports none.
    pub(super) fn rows(&self) -> usize {
        crossterm::terminal::size()
            .map(|(_, rows)| usize::from(rows))
            .unwrap_or(0)
    }

    /// Replaces what is on screen with `frame`.
    pub(super) fn draw(&mut self, frame: &str) -> Result<()> {
        queue!(self.out, MoveTo(0, 0), Clear(ClearType::All))?;
        // Raw mode does not return the carriage on a line feed.
        self.out.write_all(frame.replace('\n', "\r\n").as_bytes())?;
        self.out.flush()?;
        Ok(())
    }

    /// The next key or resize, or `None` once input has ended.
    pub(super) async fn next(&mut self) -> Result<Option<Input>> {
        while let Some(event) = self.events.next().await {
            let input = match event? {
                Event::Key(key) => key_of(key).map(Input::Key),
                Event::Paste(text) => Some(Input::Key(Key::Paste(text))),
                Event::Resize(..) => Some(Input::Redraw),
                _ => None,
            };
            if input.is_some() {
                return Ok(input);
            }
        }
        Ok(None)
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = execute!(
            self.out,
            MoveTo(0, 0),
            Clear(ClearType::All),
            DisableBracketedPaste,
            Show
        );
        let _ = disable_raw_mode();
    }
}

fn key_of(event: KeyEvent) -> Option<Key> {
    // Windows reports releases too; a key acts once, when pressed.
    if event.kind == KeyEventKind::Release {
        return None;
    }
    let control = event.modifiers.contains(KeyModifiers::CONTROL);
    Some(match event.code {
        KeyCode::Char('c') if control => Key::Interrupt,
        KeyCode::Char(_) if control || event.modifiers.contains(KeyModifiers::ALT) => return None,
        KeyCode::Char(character) => Key::Char(character),
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Left => Key::Left,
        KeyCode::Right => Key::Right,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        KeyCode::Enter => Key::Enter,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Delete => Key::Delete,
        _ => return None,
    })
}
