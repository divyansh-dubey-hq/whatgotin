//! What Microsoft Defender has written down about itself. Everyone may read that, also without admin
//! rights. If another virus scanner is at work, there is nothing in it.
use super::plain_xml;
use serde::{Deserialize, Serialize};

/// Something that Microsoft Defender has noticed or been told, in the order that it happened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Protection {
    /// It has found something harmful: what it calls that, and where it was.
    Found {
        name: String,
        place: String,
        /// It says that it has removed or blocked it.
        stopped: bool,
    },
    /// It was told not to look at this folder, program or kind of file any more.
    LeavesOut(String),
    /// It looks there again.
    LooksAt(String),
    TurnedOff,
    TurnedOn,
}

/// Without what has been taken back since.
pub fn still_so(events: Vec<Protection>) -> Vec<Protection> {
    let mut all = Vec::new();
    for event in events {
        match event {
            Protection::TurnedOn => all.retain(|event| *event != Protection::TurnedOff),
            Protection::LooksAt(place) => {
                all.retain(|event| *event != Protection::LeavesOut(place.clone()));
            }
            _ => all.push(event),
        }
    }
    all
}

/// Reads events the way `wevtutil` prints them, the oldest one first.
#[allow(dead_code)]
pub fn in_log(text: &str) -> Vec<Protection> {
    let mut all = Vec::new();
    // Which ones it has dealt with. It says so in a second event about the same find.
    let mut finds: Vec<(String, usize)> = Vec::new();
    for event in text.split("<Event ").skip(1) {
        let number = between(event, "<EventID>", "</EventID>").unwrap_or_default();
        let data = |name: &str| {
            let start = format!("<Data Name='{name}'>");
            plain_xml(between(event, &start, "</Data>").unwrap_or_default())
        };
        match number {
            "1116" => {
                finds.push((data("Detection ID"), all.len()));
                all.push(Protection::Found {
                    name: data("Threat Name"),
                    place: place_of(&data("Path")),
                    stopped: false,
                });
            }
            "1117" if data("Error Code") == "0x00000000" => {
                // Cleaned, put into quarantine, removed or blocked. The others leave it as it is.
                let is_over = ["1", "2", "3", "10"].contains(&data("Action ID").as_str());
                let id = data("Detection ID");
                let about = finds.iter().filter(|(find, _)| *find == id);
                for (_, at) in about.filter(|_| is_over) {
                    if let Some(Protection::Found { stopped, .. }) = all.get_mut(*at) {
                        *stopped = true;
                    }
                }
            }
            "5001" => all.push(Protection::TurnedOff),
            "5000" => all.push(Protection::TurnedOn),
            "5007" => {
                if let Some(place) = exception(&data("New Value")) {
                    all.push(Protection::LeavesOut(place));
                } else if let Some(place) = exception(&data("Old Value")) {
                    all.push(Protection::LooksAt(place));
                }
            }
            _ => {}
        }
    }
    all
}

/// `file:_C:\x.exe; process:_pid:1` is about `C:\x.exe`. A command isn't repeated. It can be long, and
/// a receipt with a harmful command in it would look harmful itself.
fn place_of(path: &str) -> String {
    let first = path.split("; ").next().unwrap_or_default();
    match first.split_once(":_") {
        Some((kind, _)) if kind.eq_ignore_ascii_case("CmdLine") => "in a command".into(),
        Some((_, place)) => place.into(),
        None => first.into(),
    }
}

/// `…\Exclusions\Paths\C:\Demo = 0x0` is about `C:\Demo`.
fn exception(setting: &str) -> Option<String> {
    let (_, rest) = setting.split_once(r"\Exclusions\")?;
    let (kind, rest) = rest.split_once('\\')?;
    let (place, _) = rest.rsplit_once(" = ")?;
    Some(match kind {
        "Extensions" => format!("files that end with .{}", place.trim_start_matches('.')),
        _ => place.into(),
    })
}

fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let (_, rest) = text.split_once(start)?;
    Some(rest.split_once(end)?.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(number: u32, data: &[(&str, &str)]) -> String {
        let data = data.iter();
        let data: String = data
            .map(|(name, value)| format!("<Data Name='{name}'>{value}</Data>"))
            .collect();
        format!(
            "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System>\
             <Provider Name='Microsoft-Windows-Windows Defender'/><EventID>{number}</EventID>\
             </System><EventData>{data}</EventData></Event>"
        )
    }

    #[test]
    fn reads_what_defender_found_and_what_it_leaves_out() {
        const KEY: &str = r"HKLM\SOFTWARE\Microsoft\Windows Defender";
        let changed = |old: &str, new: &str| {
            let whole = |value: &str| match value {
                "" => String::new(),
                value => format!(r"{KEY}\{value}"),
            };
            let (old, new) = (whole(old), whole(new));
            event(5007, &[("Old Value", &old), ("New Value", &new)])
        };
        let log = [
            changed("Diagnostics\\X = 0x0", "Diagnostics\\X = 0x1"),
            changed("", r"Exclusions\Paths\C:\ProgramData\A &amp; B = 0x0"),
            changed("", r"Exclusions\Paths\C:\gone again = 0x0"),
            changed("", r"Exclusions\Extensions\.exe = 0x0"),
            changed(r"Exclusions\Paths\C:\gone again = 0x0", ""),
            event(
                1116,
                &[
                    ("Threat Name", "Trojan:Win32/Demo"),
                    ("Path", r"file:_C:\Users\me\x.exe; process:_pid:1"),
                ],
            ),
            event(5001, &[]),
        ];
        let found = Protection::Found {
            name: "Trojan:Win32/Demo".into(),
            place: r"C:\Users\me\x.exe".into(),
            stopped: false,
        };
        let left_out = |place: &str| Protection::LeavesOut(place.into());
        assert_eq!(
            still_so(in_log(&log.concat())),
            [
                left_out(r"C:\ProgramData\A & B"),
                left_out("files that end with .exe"),
                found,
                Protection::TurnedOff,
            ]
        );
        // Which one it was, how that ended, and whether it worked.
        let find = |id: &str, path: &str| {
            let data = [("Detection ID", id), ("Threat Name", id), ("Path", path)];
            event(1116, &data)
        };
        let end = |id: &str, action: &str, error: &str| {
            let data = [
                ("Detection ID", id),
                ("Action ID", action),
                ("Error Code", error),
            ];
            event(1117, &data)
        };
        let log = [
            event(5001, &[]),
            find("{a}", "CmdLine:_some command"),
            find("{b}", "file:_b"),
            find("{c}", "file:_c"),
            find("{d}", "file:_d"),
            event(5000, &[]),
            end("{a}", "3", "0x00000000"),
            end("{b}", "3", "0x80508023"),
            end("{c}", "6", "0x00000000"),
        ];
        let expected = [
            ("{a}", "in a command", true),
            ("{b}", "b", false),
            ("{c}", "c", false),
            ("{d}", "d", false),
        ];
        let expected = expected.map(|(name, place, stopped)| Protection::Found {
            name: name.into(),
            place: place.into(),
            stopped,
        });
        assert_eq!(still_so(in_log(&log.concat())), expected);
        // That it was off for a while matters if it was during an install.
        let on_again = in_log(&[event(5001, &[]), event(5000, &[])].concat());
        assert_eq!(on_again, [Protection::TurnedOff, Protection::TurnedOn]);
        assert_eq!(still_so(on_again), []);
        for nothing in ["", "Access is denied.", "<Event ", "<Event <EventID>5007"] {
            assert_eq!(in_log(nothing), [], "{nothing}");
        }
    }
}
