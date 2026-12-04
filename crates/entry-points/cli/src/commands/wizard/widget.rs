//! The state of the screen on display, and what each key does to it.

use super::flow::Outcome;
use super::step::Step;

/// A key the wizard reacts to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Key {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    Enter,
    Backspace,
    Delete,
    Char(char),
    Paste(String),
    Interrupt,
}

/// What a key did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Response {
    Pending,
    Done(Outcome),
    Quit,
}

/// The interactive state of one screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Widget {
    Text,
    Choice { cursor: usize, len: usize },
    Toggle { cursor: usize, selected: Vec<bool> },
    Input { value: Vec<char>, cursor: usize },
}

impl Widget {
    /// The fresh state of `step`'s screen, or `None` for a step with no screen.
    pub(crate) fn for_step(step: &Step) -> Option<Self> {
        match step {
            Step::Text { .. } => Some(Self::Text),
            Step::Choice { choices, .. } => Some(Self::Choice {
                cursor: 0,
                len: choices.len(),
            }),
            Step::Toggle { choices, .. } => Some(Self::Toggle {
                cursor: 0,
                selected: vec![false; choices.len()],
            }),
            Step::Input { .. } => Some(Self::Input {
                value: Vec::new(),
                cursor: 0,
            }),
            Step::Task { .. } | Step::Branch { .. } => None,
        }
    }

    pub(crate) fn handle(&mut self, key: Key) -> Response {
        if key == Key::Interrupt {
            return Response::Quit;
        }
        match self {
            Self::Text => match key {
                Key::Enter | Key::Char(' ') => Response::Done(Outcome::Continue),
                _ => Response::Pending,
            },
            Self::Choice { cursor, len } => match key {
                Key::Up | Key::Char('k') => {
                    *cursor = cursor.saturating_sub(1);
                    Response::Pending
                }
                Key::Down | Key::Char('j') => {
                    *cursor = (*cursor + 1).min(len.saturating_sub(1));
                    Response::Pending
                }
                Key::Enter | Key::Char(' ') => Response::Done(Outcome::Choice(*cursor)),
                _ => Response::Pending,
            },
            Self::Toggle { cursor, selected } => match key {
                Key::Up | Key::Char('k') => {
                    *cursor = cursor.saturating_sub(1);
                    Response::Pending
                }
                Key::Down | Key::Char('j') => {
                    *cursor = (*cursor + 1).min(selected.len().saturating_sub(1));
                    Response::Pending
                }
                Key::Char(' ') => {
                    if let Some(on) = selected.get_mut(*cursor) {
                        *on = !*on;
                    }
                    Response::Pending
                }
                Key::Enter => Response::Done(Outcome::Toggles(selected.clone())),
                _ => Response::Pending,
            },
            Self::Input { value, cursor } => {
                match key {
                    Key::Enter => {
                        return Response::Done(Outcome::Text(value.iter().collect()));
                    }
                    Key::Char(character) => {
                        value.insert(*cursor, character);
                        *cursor += 1;
                    }
                    Key::Paste(text) => {
                        for character in text.chars().filter(|c| !c.is_control()) {
                            value.insert(*cursor, character);
                            *cursor += 1;
                        }
                    }
                    Key::Backspace if *cursor > 0 => {
                        *cursor -= 1;
                        value.remove(*cursor);
                    }
                    Key::Delete if *cursor < value.len() => {
                        value.remove(*cursor);
                    }
                    Key::Left => *cursor = cursor.saturating_sub(1),
                    Key::Right => *cursor = (*cursor + 1).min(value.len()),
                    Key::Home => *cursor = 0,
                    Key::End => *cursor = value.len(),
                    _ => {}
                }
                Response::Pending
            }
        }
    }
}
