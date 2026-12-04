use super::{screen, screen_within, width_for, wrap, MASK, WIDTH};
use crate::commands::wizard::step::Step;
use crate::commands::wizard::widget::Widget;

/// `text` without its terminal colour and style sequences.
fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn widest(frame: &str) -> usize {
    plain(frame)
        .lines()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0)
}

fn input_step() -> Step {
    Step::Input {
        prompt: "Please enter the identity key you want to add:".into(),
        placeholder: "my-secret-password".into(),
        masked: true,
        next: None,
    }
}

#[test]
fn the_input_box_is_exactly_the_screen_width() {
    let frame = plain(&screen(
        &input_step(),
        &Widget::Input {
            value: Vec::new(),
            cursor: 0,
        },
        None,
        WIDTH,
    ));
    let top = frame
        .lines()
        .find(|line| line.starts_with('╭'))
        .expect("box top");
    let middle = frame
        .lines()
        .find(|line| line.starts_with('│'))
        .expect("box middle");

    assert_eq!(top.chars().count(), WIDTH);
    assert_eq!(middle.chars().count(), WIDTH);
}

#[test]
fn no_input_screen_line_is_wider_than_the_screen() {
    for value in ["", "abc", &"f".repeat(300)] {
        let chars: Vec<char> = value.chars().collect();
        for cursor in [0, chars.len() / 2, chars.len()] {
            let widget = Widget::Input {
                value: chars.clone(),
                cursor,
            };
            let frame = screen(&input_step(), &widget, Some(&"rejected ".repeat(20)), WIDTH);
            assert!(
                widest(&frame) <= WIDTH,
                "value of {} chars, cursor {cursor}",
                chars.len()
            );
        }
    }
}

#[test]
fn a_choice_warning_is_shown_and_wrapped() {
    let step = Step::Choice {
        prompt: "What do you want to do?".into(),
        warning: Some("WARNING: ".to_owned() + &"lost data ".repeat(20)),
        choices: vec!["Keep".into(), "Replace".into()],
        next: vec![None, None],
    };
    let frame = screen(&step, &Widget::Choice { cursor: 0, len: 2 }, None, WIDTH);

    assert!(plain(&frame).contains(" WARNING: lost data"));
    assert!(widest(&frame) <= WIDTH);
}

#[test]
fn long_words_are_broken_at_the_width() {
    let lines = wrap(&"x".repeat(170), 80);
    assert_eq!(
        lines.iter().map(String::len).collect::<Vec<_>>(),
        vec![80, 80, 10]
    );
}

#[test]
fn a_masked_input_never_draws_what_was_entered() {
    let secret: Vec<char> = "hunter2-0xdeadbeef".chars().collect();
    for cursor in [0, 5, secret.len()] {
        let frame = plain(&screen(
            &input_step(),
            &Widget::Input {
                value: secret.clone(),
                cursor,
            },
            None,
            WIDTH,
        ));
        for c in [
            'h', 'u', 'n', 't', 'e', 'r', '2', '0', 'x', 'd', 'a', 'b', 'f',
        ] {
            let row = frame
                .lines()
                .find(|line| line.starts_with('│'))
                .expect("box middle");
            assert!(!row.contains(c), "{c:?} drawn with the cursor at {cursor}");
        }
        assert!(frame.contains(&MASK.to_string().repeat(5)));
    }
}

#[test]
fn an_unmasked_input_draws_what_was_entered() {
    let Step::Input {
        prompt,
        placeholder,
        next,
        ..
    } = input_step()
    else {
        unreachable!()
    };
    let step = Step::Input {
        prompt,
        placeholder,
        masked: false,
        next,
    };
    let frame = plain(&screen(
        &step,
        &Widget::Input {
            value: "visible".chars().collect(),
            cursor: 7,
        },
        None,
        WIDTH,
    ));
    assert!(frame.contains("> visible"));
}

#[test]
fn a_narrow_terminal_gets_a_screen_as_narrow_as_it() {
    let width = width_for(60);
    assert_eq!(width, 60);
    let frame = plain(&screen(
        &input_step(),
        &Widget::Input {
            value: "f".repeat(100).chars().collect(),
            cursor: 100,
        },
        Some(&"rejected ".repeat(20)),
        width,
    ));
    let top = frame
        .lines()
        .find(|line| line.starts_with('╭'))
        .expect("box top");
    assert_eq!(top.chars().count(), 60);
    assert!(widest(&frame) <= 60);
}

#[test]
fn a_terminal_is_laid_out_no_wider_than_go_and_never_too_narrow_for_the_box() {
    assert_eq!(width_for(200), WIDTH);
    assert_eq!(width_for(0), WIDTH);
    for columns in 1..12 {
        let width = width_for(columns);
        let frame = screen(
            &input_step(),
            &Widget::Input {
                value: Vec::new(),
                cursor: 0,
            },
            None,
            width,
        );
        assert!(widest(&frame) <= width, "{columns} columns");
    }
}

#[test]
fn a_long_choice_goes_on_under_itself() {
    let path = format!("Files, in /srv/{}", "nested/".repeat(15));
    let step = Step::Choice {
        prompt: "Where should keys be kept?".into(),
        warning: None,
        choices: vec![path.clone(), "The OS keychain".into()],
        next: vec![None, None],
    };
    for cursor in [0, 1] {
        let frame = plain(&screen(
            &step,
            &Widget::Choice { cursor, len: 2 },
            None,
            WIDTH,
        ));
        assert!(widest(&frame) <= WIDTH, "cursor {cursor}");
        let rows: Vec<&str> = frame
            .lines()
            .skip_while(|line| !line.contains("Files, in"))
            .take_while(|line| !line.contains("OS keychain"))
            .collect();
        assert!(rows.len() > 1, "{frame}");
        assert!(rows[1..].iter().all(|row| row.starts_with("   ")));
        let joined: String = rows.iter().map(|row| &row[3..]).collect();
        assert_eq!(joined.replace(' ', ""), path.replace(' ', ""));
    }
}

#[test]
fn a_warning_stays_on_a_terminal_too_short_for_the_screen() {
    let step = Step::Choice {
        prompt: "This keyring already holds the identity key, the peer key, the encryption \
                 key and the searchable encryption key.\n\nWhat do you want to do?"
            .into(),
        warning: Some(
            "WARNING: Replacing the identity key gives this node a new identity. Replacing an \
             encryption key makes all data encrypted with it unreadable, for good."
                .into(),
        ),
        choices: vec![
            "Keep them, and set up only the keys that are missing".into(),
            "Replace them".into(),
            "Quit".into(),
        ],
        next: vec![None, None, None],
    };
    let width = width_for(40);
    for cursor in 0..3 {
        let frame = plain(&screen_within(
            &step,
            &Widget::Choice { cursor, len: 3 },
            None,
            width,
            10,
        ));

        assert!(frame.split('\n').count() <= 10, "{frame}");
        assert!(frame.contains("WARNING: Replacing"), "{frame}");
        assert!(frame.contains(" good."), "{frame}");
        assert!(frame.contains(" > "), "{frame}");
    }
    let on_replace = plain(&screen_within(
        &step,
        &Widget::Choice { cursor: 1, len: 3 },
        None,
        width,
        10,
    ));
    assert!(on_replace.contains(" > Replace them"), "{on_replace}");
}

#[test]
fn a_screen_that_fits_is_drawn_whole() {
    let step = Step::Choice {
        prompt: "What do you want to do?".into(),
        warning: Some("WARNING: lost data".into()),
        choices: vec!["Keep".into(), "Replace".into()],
        next: vec![None, None],
    };
    let widget = Widget::Choice { cursor: 0, len: 2 };
    assert_eq!(
        screen_within(&step, &widget, None, WIDTH, 24),
        screen(&step, &widget, None, WIDTH)
    );
    assert_eq!(
        screen_within(&step, &widget, None, WIDTH, 0),
        screen(&step, &widget, None, WIDTH)
    );
}
