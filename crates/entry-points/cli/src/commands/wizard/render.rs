//! Draws a screen as styled text, in the colours and layout of Go's wizard.

use crossterm::style::{Attribute, Color, Stylize};

use super::step::Step;
use super::widget::Widget;

const SOURCE_GREEN: Color = Color::Rgb {
    r: 0x39,
    g: 0xE2,
    b: 0x65,
};
const DEFRA_BLUE: Color = Color::Rgb {
    r: 0x10,
    g: 0xCB,
    b: 0xFF,
};
const DEFRA_RED: Color = Color::Rgb {
    r: 0xE2,
    g: 0x56,
    b: 0x47,
};
const HINT_GREY: Color = Color::AnsiValue(249);
const PLACEHOLDER_GREY: Color = Color::AnsiValue(240);

/// The width of Go's wizard, and of the screen in any terminal that wide.
pub(crate) const WIDTH: usize = 80;
/// The narrowest screen laid out: the input box's borders, padding and
/// prompt, and a character of room.
const MIN_WIDTH: usize = 8;
const INPUT_PROMPT: &str = "> ";
const MASK: char = '•';
/// What starts a choice's row: the cursor, or the room it takes.
const CHOICE_LEAD: usize = 3;
/// What starts a toggle's row: the cursor and the box, `" > [●] "`.
const TOGGLE_LEAD: usize = 7;

/// The width a screen is laid out at in a terminal `columns` wide: the whole
/// terminal, up to Go's width; Go's width when it reports none (a bare
/// pseudo-terminal).
pub(crate) fn width_for(columns: u16) -> usize {
    match columns {
        0 => WIDTH,
        columns => usize::from(columns).clamp(MIN_WIDTH, WIDTH),
    }
}

/// The text of `step`'s screen, `width` columns wide, in the state `widget`
/// holds, with `rejected` saying why the value last entered was not accepted.
pub(crate) fn screen(step: &Step, widget: &Widget, rejected: Option<&str>, width: usize) -> String {
    let mut out = String::from("\n");
    match (step, widget) {
        (Step::Text { text, .. }, _) => {
            out.push_str(&body(text, SOURCE_GREEN, width));
            out.push('\n');
            out.push_str(&hint("Enter/Space to continue • Ctrl+C to quit", width));
        }
        (
            Step::Choice {
                prompt,
                warning,
                choices,
                ..
            },
            Widget::Choice { cursor, .. },
        ) => {
            out.push_str(&prompt_block(prompt, width));
            if let Some(warning) = warning {
                out.push_str(&body(warning, DEFRA_RED, width));
                out.push_str("\n\n");
            }
            for (_, line) in choice_rows(choices, *cursor, width) {
                out.push_str(&line);
                out.push('\n');
            }
            out.push_str(&hint(
                "↑/↓ to move cursor • Enter/Space to select • Ctrl+C to quit",
                width,
            ));
        }
        (
            Step::Toggle {
                prompt, choices, ..
            },
            Widget::Toggle { cursor, selected },
        ) => {
            out.push_str(&prompt_block(prompt, width));
            for (index, choice) in choices.iter().enumerate() {
                let marker = if selected.get(index).copied().unwrap_or(false) {
                    "●".with(SOURCE_GREEN).to_string()
                } else {
                    " ".to_owned()
                };
                let rows = label_rows(choice, TOGGLE_LEAD, width);
                for (row, text) in rows.iter().enumerate() {
                    let line = match (row, index == *cursor) {
                        (0, true) => format!(
                            "{} {}{marker}{}{}",
                            " >".with(DEFRA_BLUE).attribute(Attribute::Bold),
                            "[".with(DEFRA_BLUE),
                            "]".with(DEFRA_BLUE),
                            format!(" {text}")
                                .with(DEFRA_BLUE)
                                .attribute(Attribute::Bold),
                        ),
                        (0, false) => format!("   [{marker}] {text}"),
                        (_, true) => format!("{}{text}", " ".repeat(TOGGLE_LEAD))
                            .with(DEFRA_BLUE)
                            .attribute(Attribute::Bold)
                            .to_string(),
                        (_, false) => format!("{}{text}", " ".repeat(TOGGLE_LEAD)),
                    };
                    out.push_str(&line);
                    out.push('\n');
                }
            }
            out.push_str(&hint(
                "↑/↓ to move cursor • Space to toggle selection • Enter to continue • Ctrl+C to quit",
                width,
            ));
        }
        (
            Step::Input {
                prompt,
                placeholder,
                masked,
                ..
            },
            Widget::Input { value, cursor },
        ) => {
            out.push_str(&prompt_block(prompt, width));
            out.push_str(&input_box(value, *cursor, placeholder, *masked, width));
            out.push('\n');
            if let Some(rejected) = rejected {
                out.push_str(&body(rejected, DEFRA_RED, width));
                out.push('\n');
            }
            out.push_str(&hint("Enter to continue • Ctrl+C to quit", width));
        }
        _ => {}
    }
    out
}

/// `step`'s screen as `screen` draws it, fitted to a terminal `rows` high
/// (0 when the terminal reports no height). A frame taller than the terminal
/// scrolls its top away, so a choice with a warning that does not fit is
/// drawn with the warning directly above the choices, as many choices around
/// the cursor as there is room for, and what room is left for the end of the
/// prompt: a destructive choice is never on screen without its warning.
pub(crate) fn screen_within(
    step: &Step,
    widget: &Widget,
    rejected: Option<&str>,
    width: usize,
    rows: usize,
) -> String {
    let full = screen(step, widget, rejected, width);
    let (
        Step::Choice {
            prompt,
            warning: Some(warning),
            choices,
            ..
        },
        Widget::Choice { cursor, .. },
    ) = (step, widget)
    else {
        return full;
    };
    if rows == 0 || full.split('\n').count() <= rows {
        return full;
    }
    let warning_rows: Vec<String> = body(warning, DEFRA_RED, width)
        .split('\n')
        .map(str::to_owned)
        .collect();
    let choices = choice_rows(choices, *cursor, width);
    let room = rows.saturating_sub(warning_rows.len() + 1);
    let shown = window(&choices, *cursor, room);
    let mut lines: Vec<String> = Vec::new();
    let prompt_room = room.saturating_sub(shown.len());
    if prompt_room >= 2 {
        let prompt_rows = wrap(prompt, width);
        let skip = prompt_rows.len().saturating_sub(prompt_room - 1);
        lines.extend(prompt_rows.into_iter().skip(skip).map(|line| {
            line.with(SOURCE_GREEN)
                .attribute(Attribute::Bold)
                .to_string()
        }));
        lines.push(String::new());
    }
    lines.extend(warning_rows);
    lines.push(String::new());
    lines.extend(shown.iter().map(|(_, line)| line.clone()));
    lines.join("\n")
}

/// The rows of `choices`, each with the index of the choice it belongs to,
/// the one at `cursor` highlighted.
fn choice_rows(choices: &[String], cursor: usize, width: usize) -> Vec<(usize, String)> {
    let mut rows = Vec::new();
    for (index, choice) in choices.iter().enumerate() {
        for (row, text) in label_rows(choice, CHOICE_LEAD, width).iter().enumerate() {
            let lead = if row == 0 && index == cursor {
                " > "
            } else {
                "   "
            };
            let line = format!("{lead}{text}");
            let line = if index == cursor {
                line.with(DEFRA_BLUE).attribute(Attribute::Bold).to_string()
            } else {
                line
            };
            rows.push((index, line));
        }
    }
    rows
}

/// The run of `rows`, at most `room` long, that holds every row of the
/// choice at `cursor` (even past `room`), widened below and then above it.
fn window(rows: &[(usize, String)], cursor: usize, room: usize) -> &[(usize, String)] {
    let first = rows
        .iter()
        .position(|(index, _)| *index == cursor)
        .unwrap_or(0);
    let last = rows
        .iter()
        .rposition(|(index, _)| *index == cursor)
        .unwrap_or(first);
    let (mut start, mut end) = (first, last + 1);
    while end - start < room && (start > 0 || end < rows.len()) {
        if end < rows.len() {
            end += 1;
        } else {
            start -= 1;
        }
    }
    &rows[start..end]
}

/// The screen shown when a task fails; the wizard ends after it.
pub(crate) fn error(message: &str, width: usize) -> String {
    let mut out = String::from("\n");
    out.push_str(&body(
        &format!("An error occurred: {message}"),
        DEFRA_RED,
        width,
    ));
    out.push('\n');
    out.push_str(&hint("Enter/Space to continue • Ctrl+C to quit", width));
    out
}

/// The screen shown while a task that takes a while runs.
pub(crate) fn working(message: &str, width: usize) -> String {
    format!("\n{}", body(message, SOURCE_GREEN, width))
}

/// The rows a choice's `label` takes after a lead of `lead` columns: a long
/// one (a keyring path) goes on below its first row, under itself.
fn label_rows(label: &str, lead: usize, width: usize) -> Vec<String> {
    wrap(label, width.saturating_sub(lead).max(1))
}

fn body(text: &str, color: Color, width: usize) -> String {
    wrap(text, width - 1)
        .into_iter()
        .map(|line| format!(" {line}").with(color).to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

fn prompt_block(prompt: &str, width: usize) -> String {
    let mut out: String = wrap(prompt, width)
        .into_iter()
        .map(|line| {
            let styled = line.with(SOURCE_GREEN).attribute(Attribute::Bold);
            format!("{styled}\n")
        })
        .collect();
    out.push('\n');
    out
}

fn hint(text: &str, width: usize) -> String {
    let lines: Vec<String> = wrap(text, width)
        .into_iter()
        .map(|line| line.with(HINT_GREY).to_string())
        .collect();
    format!("\n{}", lines.join("\n"))
}

fn input_box(
    value: &[char],
    cursor: usize,
    placeholder: &str,
    masked: bool,
    width: usize,
) -> String {
    // The box is `width` wide: a border and a space of padding on each side.
    let room = width - 4 - INPUT_PROMPT.chars().count();
    let (field, shown) = if value.is_empty() {
        let mut chars = placeholder.chars();
        let first = chars.next().unwrap_or(' ');
        let rest: String = chars.take(room.saturating_sub(1)).collect();
        let shown = 1 + rest.chars().count();
        let field = format!(
            "{}{}",
            first.to_string().attribute(Attribute::Reverse),
            rest.with(PLACEHOLDER_GREY)
        );
        (field, shown)
    } else {
        let start = (cursor + 1).saturating_sub(room);
        let visible: Vec<char> = value
            .iter()
            .skip(start)
            .take(room)
            .map(|c| if masked { MASK } else { *c })
            .collect();
        let at = cursor - start;
        let before: String = visible.iter().take(at).collect();
        let under = visible.get(at).copied().unwrap_or(' ');
        let after: String = visible.iter().skip(at + 1).collect();
        let shown = before.chars().count() + 1 + after.chars().count();
        let field = format!(
            "{before}{}{after}",
            under.to_string().attribute(Attribute::Reverse)
        );
        (field, shown)
    };
    let field = field + &" ".repeat(room.saturating_sub(shown));
    let edge = "─".repeat(width - 2);
    format!(
        "{}\n{}{INPUT_PROMPT}{field}{}\n{}",
        format!("╭{edge}╮").with(SOURCE_GREEN),
        "│ ".with(SOURCE_GREEN),
        " │".with(SOURCE_GREEN),
        format!("╰{edge}╯").with(SOURCE_GREEN),
    )
}

/// `text` broken into lines no wider than `width`, at spaces where it can be.
pub(crate) fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let mut line = String::new();
        for word in paragraph.split(' ') {
            let needed = if line.is_empty() {
                word.chars().count()
            } else {
                line.chars().count() + 1 + word.chars().count()
            };
            if needed > width && !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
            while line.chars().count() > width {
                let rest: String = line.chars().skip(width).collect();
                line = line.chars().take(width).collect();
                lines.push(std::mem::replace(&mut line, rest));
            }
        }
        lines.push(line);
    }
    lines
}

#[cfg(test)]
#[path = "../../../tests/wizard/render.rs"]
mod tests;
