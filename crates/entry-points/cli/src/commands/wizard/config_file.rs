//! Sets values in one section of `config.yaml`, keeping the rest of the file
//! as the user wrote it: comments, order and layout.

use std::fs;
use std::path::Path;

use super::replace_file::{self, Access};
use crate::config::yaml_value::{
    parse_yaml_value, to_yaml_string, ConfigYamlError, YamlMap, YamlValue,
};
use crate::error::{Error, Result};

/// Sets every `(key, value)` of `values` in `section` of the YAML file at
/// `path`, in one write: the file holds all of them or none.
pub(crate) fn set_values(path: &Path, section: &str, values: &[(&str, &str)]) -> Result<()> {
    let contents = fs::read_to_string(path).map_err(|source| Error::ReadConfig {
        path: path.to_path_buf(),
        source,
    })?;
    let edited = values
        .iter()
        .try_fold(contents.clone(), |text, (key, value)| {
            edit_in_place(&text, section, key, &scalar(value))
        })
        .filter(|edited| {
            values
                .iter()
                .all(|(key, value)| holds(edited, section, key, value))
        });
    let edited = match edited {
        Some(edited) => edited,
        // A layout the line edit does not handle (a flow mapping, an inline
        // value on the section line) is written out again, without comments.
        None => rewrite(path, &contents, section, values)?,
    };
    // Through a new file renamed into place: writing into config.yaml itself
    // truncates it first, so a failed write would leave it empty or partial.
    replace_file::replace(path, &edited, Access::AsBefore).map_err(|source| Error::WriteConfig {
        path: path.to_path_buf(),
        source,
    })
}

/// `value` as a YAML scalar: as it is when it reads back as the same string,
/// quoted when it would not (a path with `: ` or ` #`, `true`, `123`).
fn scalar(value: &str) -> String {
    to_yaml_string(&YamlValue::String(value.to_owned()))
        .map(|text| text.trim_end().to_owned())
        .unwrap_or_else(|_| format!("'{}'", value.replace('\'', "''")))
}

/// The text of a line without its trailing comment.
fn without_comment(line: &str) -> &str {
    match line.find(" #") {
        Some(at) => &line[..at],
        None if line.trim_start().starts_with('#') => "",
        None => line,
    }
}

fn indent_of(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

/// `contents` with `section.key` set by editing or adding one line, or `None`
/// when the section is not a block mapping this can edit.
pub(crate) fn edit_in_place(
    contents: &str,
    section: &str,
    key: &str,
    value: &str,
) -> Option<String> {
    let mut lines: Vec<String> = contents.lines().map(str::to_owned).collect();
    let header = lines.iter().position(|line| {
        indent_of(line).is_empty()
            && without_comment(line)
                .trim_end()
                .strip_suffix(':')
                .is_some_and(|name| name.eq_ignore_ascii_case(section))
    });
    let Some(header) = header else {
        if lines.iter().any(|line| {
            indent_of(line).is_empty()
                && without_comment(line)
                    .split_once(':')
                    .is_some_and(|(name, _)| name.trim().eq_ignore_ascii_case(section))
        }) {
            return None;
        }
        lines.push(format!("{section}:"));
        lines.push(format!("  {key}: {value}"));
        return Some(lines.join("\n") + "\n");
    };

    let mut child_indent: Option<String> = None;
    let mut index = header + 1;
    while index < lines.len() {
        let line = &lines[index];
        let text = without_comment(line);
        if text.trim().is_empty() {
            index += 1;
            continue;
        }
        let indent = indent_of(line);
        if indent.is_empty() {
            break;
        }
        let child = child_indent.get_or_insert_with(|| indent.to_owned());
        if indent == child.as_str() {
            if let Some((name, _)) = text.trim_start().split_once(':') {
                if name.trim().eq_ignore_ascii_case(key) {
                    let comment = &line[text.trim_end().len()..];
                    let replaced = format!("{indent}{key}: {value}{comment}");
                    lines[index] = replaced;
                    return Some(lines.join("\n") + "\n");
                }
            }
        }
        index += 1;
    }
    let indent = child_indent.unwrap_or_else(|| "  ".to_owned());
    lines.insert(header + 1, format!("{indent}{key}: {value}"));
    Some(lines.join("\n") + "\n")
}

/// Whether `contents` parses with `section.key` (section matched as the
/// loader matches it, case-insensitively) set to `value`.
fn holds(contents: &str, section: &str, key: &str, value: &str) -> bool {
    let Ok(YamlValue::Map(root)) = parse_yaml_value(contents) else {
        return false;
    };
    let actual = root
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(section))
        .and_then(|(_, section)| section.get(key))
        .and_then(YamlValue::as_str);
    actual == Some(value)
}

fn rewrite(path: &Path, contents: &str, section: &str, values: &[(&str, &str)]) -> Result<String> {
    let mut root = parse_yaml_value(contents).map_err(|source| Error::ParseConfig {
        path: path.to_path_buf(),
        source: ConfigYamlError::from(source),
    })?;
    // The loader matches names case-insensitively, so the section and key
    // the file already has are updated: adding `keyring` beside `Keyring`
    // would make the loader read one of them and lose the other's settings.
    let root_map = mapping(&mut root);
    let name = existing_name(root_map, section);
    let section = mapping(root_map.get_or_insert(name, YamlValue::Null));
    for (key, value) in values {
        let name = existing_name(section, key);
        section.insert(name, (*value).into());
    }
    Ok(to_yaml_string(&root)?)
}

/// The key of `map` that is `name` in any case, or `name` if it has none.
fn existing_name(map: &YamlMap, name: &str) -> String {
    map.keys()
        .find(|key| key.eq_ignore_ascii_case(name))
        .map(str::to_owned)
        .unwrap_or_else(|| name.to_owned())
}

/// `value` as a mapping, replacing whatever else it held with an empty one.
fn mapping(value: &mut YamlValue) -> &mut YamlMap {
    if !value.is_mapping() {
        *value = YamlValue::Map(YamlMap::new());
    }
    match value {
        YamlValue::Map(map) => map,
        _ => unreachable!("replaced by a mapping above"),
    }
}

#[cfg(test)]
#[path = "../../../tests/wizard/config_file.rs"]
mod tests;
