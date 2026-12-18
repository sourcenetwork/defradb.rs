//! Lightweight SDL scanning used before `graphql-parser` to preserve Go's
//! semantic errors for missing field types and to make empty definitions
//! parseable.

pub(super) struct TypeBlock<'a> {
    pub name: &'a str,
    pub body: &'a str,
    open: usize,
    close: usize,
}

pub(super) fn type_blocks(sdl: &str) -> Vec<TypeBlock<'_>> {
    let mut blocks = Vec::new();
    let mut index = 0;
    while let Some((character, length)) = next_char(sdl, index) {
        if character == '#' {
            index = skip_line_comment(sdl, index);
        } else if character == '"' {
            index = skip_string(sdl, index);
        } else if is_word_char(character) {
            let start = index;
            index = skip_word(sdl, index);
            if matches!(&sdl[start..index], "type" | "interface") {
                if let Some(block) = declaration(sdl, index) {
                    index = block.close;
                    blocks.push(block);
                }
            }
        } else {
            index += length;
        }
    }
    blocks
}

pub(super) fn missing_field_types(sdl: &str) -> Vec<(&str, &str)> {
    let mut missing = Vec::new();
    for block in type_blocks(sdl) {
        for field in missing_fields(block.body) {
            missing.push((block.name, field));
        }
    }
    missing
}

pub(super) fn insert_empty_placeholders(sdl: &str, placeholder: &str) -> String {
    let mut output = String::with_capacity(sdl.len());
    let mut copied = 0;
    for block in type_blocks(sdl) {
        if !block.body.trim().is_empty() {
            continue;
        }
        output.push_str(&sdl[copied..block.open]);
        output.push_str("{ ");
        output.push_str(placeholder);
        output.push_str(": String }");
        copied = block.close;
    }
    output.push_str(&sdl[copied..]);
    output
}

fn declaration(sdl: &str, after_keyword: usize) -> Option<TypeBlock<'_>> {
    let mut index = skip_trivia(sdl, after_keyword);
    if index == after_keyword {
        return None;
    }
    let name_start = index;
    index = skip_word(sdl, index);
    if index == name_start {
        return None;
    }
    let name = &sdl[name_start..index];
    index = skip_trivia(sdl, index);
    while sdl[index..].starts_with('@') {
        index = skip_word(sdl, index + 1);
        index = skip_trivia(sdl, index);
        if sdl[index..].starts_with('(') {
            index = skip_matching(sdl, index, '(', ')')?;
            index = skip_trivia(sdl, index);
        }
    }
    if !sdl[index..].starts_with('{') {
        return None;
    }
    let open = index;
    let close = skip_matching(sdl, open, '{', '}')?;
    Some(TypeBlock {
        name,
        body: &sdl[open + 1..close - 1],
        open,
        close,
    })
}

fn missing_fields(body: &str) -> Vec<&str> {
    let mut fields = Vec::new();
    let mut index = 0;
    while let Some((character, length)) = next_char(body, index) {
        if character == '#' {
            index = skip_line_comment(body, index);
        } else if character == '"' {
            index = skip_string(body, index);
        } else if !is_word_char(character) {
            index += length;
        } else {
            let start = index;
            let end = skip_word(body, index);
            let mut colon = skip_whitespace(body, end);
            if body[colon..].starts_with(':') {
                colon += 1;
                if has_missing_type_after_colon(body, colon) {
                    fields.push(&body[start..end]);
                }
            }
            index = end;
        }
    }
    fields
}

fn has_missing_type_after_colon(body: &str, mut index: usize) -> bool {
    while let Some((character, length)) = next_char(body, index) {
        if character == '\n' {
            return true;
        }
        if !character.is_whitespace() {
            return character == '}';
        }
        index += length;
    }
    true
}

fn skip_matching(sdl: &str, start: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    let mut index = start;
    while let Some((character, length)) = next_char(sdl, index) {
        if character == '#' {
            index = skip_line_comment(sdl, index);
            continue;
        }
        if character == '"' {
            index = skip_string(sdl, index);
            continue;
        }
        if character == open {
            depth += 1;
        } else if character == close {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(index + length);
            }
        }
        index += length;
    }
    None
}

fn skip_trivia(sdl: &str, mut index: usize) -> usize {
    loop {
        let Some((character, _)) = next_char(sdl, index) else {
            return index;
        };
        if character == '#' {
            index = skip_line_comment(sdl, index);
        } else if character.is_whitespace() {
            index += character.len_utf8();
        } else {
            return index;
        }
    }
}

fn skip_whitespace(sdl: &str, mut index: usize) -> usize {
    while let Some((character, _)) = next_char(sdl, index) {
        if !character.is_whitespace() {
            break;
        }
        index += character.len_utf8();
    }
    index
}

fn skip_line_comment(sdl: &str, mut index: usize) -> usize {
    while let Some((character, length)) = next_char(sdl, index) {
        if matches!(character, '\n' | '\r') {
            return index;
        }
        index += length;
    }
    sdl.len()
}

fn skip_string(sdl: &str, start: usize) -> usize {
    let block = sdl[start..].starts_with("\"\"\"");
    let mut index = start + if block { 3 } else { 1 };
    while let Some((character, length)) = next_char(sdl, index) {
        if character == '\\' {
            index += length;
            if let Some((_, escaped_length)) = next_char(sdl, index) {
                index += escaped_length;
            }
        } else if block && sdl[index..].starts_with("\"\"\"") {
            return index + 3;
        } else if !block && character == '"' {
            return index + length;
        } else {
            index += length;
        }
    }
    sdl.len()
}

fn skip_word(sdl: &str, mut index: usize) -> usize {
    while let Some((character, length)) = next_char(sdl, index) {
        if !is_word_char(character) {
            break;
        }
        index += length;
    }
    index
}

fn is_word_char(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

fn next_char(sdl: &str, index: usize) -> Option<(char, usize)> {
    let character = sdl[index..].chars().next()?;
    Some((character, character.len_utf8()))
}
