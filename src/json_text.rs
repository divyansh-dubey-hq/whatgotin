//! Edits a JSON file of someone else. Everything that isn't touched stays exactly as it was written,
//! with its spaces and its order.
use anyhow::Context;
use serde_json::Value;

/// The way to one value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step<'a> {
    Key(&'a str),
    At(usize),
}

/// Where a value is in the text.
struct Node {
    start: usize,
    end: usize,
    inside: Vec<Part>,
}

/// One value in a list or an object.
struct Part {
    /// Of its name, if it has one.
    start: usize,
    name: Option<String>,
    value: Node,
}

/// Adds a value at the end of a list or an object. In an object it gets this name.
pub fn add(text: &str, to: &[Step], name: Option<&str>, value: &Value) -> anyhow::Result<String> {
    let root = parse(text)?;
    let node = find(&root, to).context("something isn't where it should be")?;
    let (unit, line) = (
        indent(text),
        if text.contains("\r\n") { "\r\n" } else { "\n" },
    );
    let depth = to.len() + 1;
    let name = match name {
        Some(name) => format!("{}: ", serde_json::to_string(name)?),
        None => String::new(),
    };
    let new = format!("{name}{}", pretty(value, &unit, line, depth)?);
    let before = format!("{line}{}", unit.repeat(depth));
    Ok(match node.inside.last() {
        Some(last) => {
            let (old, rest) = text.split_at(last.value.end);
            format!("{old},{before}{new}{rest}")
        }
        None => {
            let (open, close) = (&text[..node.start + 1], &text[node.end - 1..]);
            format!("{open}{before}{new}{line}{}{close}", unit.repeat(depth - 1))
        }
    })
}

/// Takes a value out of a list or an object.
pub fn remove(text: &str, path: &[Step]) -> anyhow::Result<String> {
    let root = parse(text)?;
    let missing = "something isn't where it should be";
    let (last, folder) = path.split_last().context(missing)?;
    let folder = find(&root, folder).context(missing)?;
    let at = position(folder, last).context(missing)?;
    let all = &folder.inside;
    let (from, to) = match at {
        _ if all.len() == 1 => (folder.start + 1, folder.end - 1),
        0 => (all[0].start, all[1].start),
        _ => (all[at - 1].value.end, all[at].value.end),
    };
    Ok(format!("{}{}", &text[..from], &text[to..]))
}

fn find<'a>(root: &'a Node, path: &[Step]) -> Option<&'a Node> {
    path.iter().try_fold(root, |node, step| {
        position(node, step).map(|at| &node.inside[at].value)
    })
}

fn position(node: &Node, step: &Step) -> Option<usize> {
    match step {
        // If a name is there twice, the last one counts.
        Step::Key(key) => {
            let mut names = node.inside.iter();
            names.rposition(|part| part.name.as_deref() == Some(*key))
        }
        Step::At(at) => node.inside.get(*at).map(|_| *at),
    }
}

fn pretty(value: &Value, unit: &str, line: &str, depth: usize) -> anyhow::Result<String> {
    let mut bytes = Vec::new();
    let format = serde_json::ser::PrettyFormatter::with_indent(unit.as_bytes());
    let mut writer = serde_json::Serializer::with_formatter(&mut bytes, format);
    serde::Serialize::serialize(value, &mut writer)?;
    let next = format!("{line}{}", unit.repeat(depth));
    Ok(String::from_utf8(bytes)?.replace('\n', &next))
}

/// What the first line inside begins with.
fn indent(text: &str) -> String {
    let space = |line: &str| -> String {
        let is_space = |c: &char| [' ', '\t'].contains(c);
        line.chars().take_while(is_space).collect()
    };
    let mut lines = text.lines().skip(1).map(space);
    lines.find(|space| !space.is_empty()).unwrap_or("  ".into())
}

fn parse(text: &str) -> anyhow::Result<Node> {
    // This also makes sure that nothing is nested deeper than it is safe to go.
    serde_json::from_str::<Value>(text)?;
    let mut at = 0;
    node(text, &mut at).context("it can't be read")
}

fn skip_space(text: &str, at: &mut usize) {
    let rest = &text.as_bytes()[*at..];
    *at += rest
        .iter()
        .take_while(|byte| byte.is_ascii_whitespace())
        .count();
}

/// The text is known to be correct JSON.
fn node(text: &str, at: &mut usize) -> Option<Node> {
    skip_space(text, at);
    let start = *at;
    let bytes = text.as_bytes();
    let mut inside = Vec::new();
    match bytes.get(start)? {
        open @ (b'{' | b'[') => {
            *at += 1;
            loop {
                skip_space(text, at);
                match bytes.get(*at)? {
                    b'}' | b']' => break,
                    b',' => *at += 1,
                    _ if *open == b'[' => {
                        let value = node(text, at)?;
                        inside.push(Part {
                            start: value.start,
                            name: None,
                            value,
                        });
                    }
                    _ => {
                        let name = node(text, at)?;
                        skip_space(text, at);
                        // The colon.
                        *at += 1;
                        let key = serde_json::from_str(&text[name.start..name.end]).ok()?;
                        let value = node(text, at)?;
                        inside.push(Part {
                            start: name.start,
                            name: Some(key),
                            value,
                        });
                    }
                }
            }
            *at += 1;
        }
        b'"' => {
            *at += 1;
            while *bytes.get(*at)? != b'"' {
                *at += if bytes[*at] == b'\\' { 2 } else { 1 };
            }
            *at += 1;
        }
        _ => {
            let is_end = |byte: &u8| b",]}".contains(byte) || byte.is_ascii_whitespace();
            let rest = &bytes[start..];
            *at += rest.iter().position(is_end).unwrap_or(rest.len());
        }
    }
    Some(Node {
        start,
        end: *at,
        inside,
    })
}

#[cfg(test)]
mod tests {
    use super::Step::{At, Key};
    use super::*;
    use serde_json::json;

    #[test]
    fn what_was_added_can_go_without_a_trace() {
        let texts = [
            r#"{"a": [1, {"b": "}]\\"}], "c": {"d": 1.50, "é ß": null}}"#,
            "{\n\t\"a\": [\n\t\t1\n\t],\n\t\"c\": {\"d\": true}\n}\n",
            "\r\n{\r\n    \"c\" : { \"d\" : -1e5 } ,\r\n  \"a\":[ [] ]}",
        ];
        for text in texts {
            for (to, name) in [
                (&[][..], Some("new")),
                (&[Key("a")], None),
                (&[Key("c")], Some("n\"w")),
            ] {
                let value = json!({ "x": ["y", {}], "z": "1\n2" });
                let more = add(text, to, name, &value).unwrap();
                let mut expected: Value = serde_json::from_str(text).unwrap();
                let mut folder = &mut expected;
                for step in to {
                    let Key(key) = step else { unreachable!() };
                    folder = &mut folder[*key];
                }
                let last = match name {
                    Some(name) => {
                        folder[name] = value;
                        Key(name)
                    }
                    None => {
                        let list = folder.as_array_mut().unwrap();
                        list.push(value);
                        At(list.len() - 1)
                    }
                };
                assert_eq!(
                    serde_json::from_str::<Value>(&more).unwrap(),
                    expected,
                    "{more}"
                );
                let path = [to, &[last]].concat();
                assert_eq!(remove(&more, &path).unwrap(), text);
            }
        }
    }

    #[test]
    fn it_looks_like_the_rest_of_the_file() {
        let text = "{\r\n\t\"a\": 1\r\n}";
        let more = add(text, &[], Some("b"), &json!([{ "c": 2 }])).unwrap();
        let expected =
            "{\r\n\t\"a\": 1,\r\n\t\"b\": [\r\n\t\t{\r\n\t\t\t\"c\": 2\r\n\t\t}\r\n\t]\r\n}";
        assert_eq!(more, expected);
        assert_eq!(
            add("{}", &[], Some("b"), &json!(1)).unwrap(),
            "{\n  \"b\": 1\n}"
        );
    }

    #[test]
    fn any_one_can_go() {
        let text = r#"{"a": [1, 2, 3], "b": {"c": 1}}"#;
        for (path, left) in [
            (&[Key("a"), At(0)][..], r#"{"a": [2, 3], "b": {"c": 1}}"#),
            (&[Key("a"), At(1)], r#"{"a": [1, 3], "b": {"c": 1}}"#),
            (&[Key("a"), At(2)], r#"{"a": [1, 2], "b": {"c": 1}}"#),
            (&[Key("a")], r#"{"b": {"c": 1}}"#),
            (&[Key("b")], r#"{"a": [1, 2, 3]}"#),
            (&[Key("b"), Key("c")], r#"{"a": [1, 2, 3], "b": {}}"#),
        ] {
            assert_eq!(remove(text, path).unwrap(), left);
        }
        assert!(remove(text, &[]).is_err());
        assert!(remove(text, &[Key("x")]).is_err());
        assert!(remove(text, &[Key("a"), At(3)]).is_err());
        assert!(remove("{\"a\": }", &[Key("a")]).is_err());
    }
}
