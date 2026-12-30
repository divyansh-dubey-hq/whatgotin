//! What Microsoft Defender has written down about itself. Everyone may read that, also without admin
//! rights. If another virus scanner is at work, there is nothing in it.
use super::{has_whole_path, plain_xml, split_command};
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
        /// The time in UTC, the way Windows writes it.
        when: String,
    },
    /// It was told not to look at this folder, program or kind of file any more.
    LeavesOut(String),
    /// It looks there again.
    LooksAt(String),
    /// And when.
    TurnedOff(String),
    TurnedOn,
}

/// Without what has been taken back since.
pub fn still_so(events: Vec<Protection>) -> Vec<Protection> {
    let is_off = |event: &Protection| matches!(event, Protection::TurnedOff(_));
    let mut all = Vec::new();
    for event in events {
        match event {
            Protection::TurnedOn => all.retain(|event| !is_off(event)),
            // It has been off since the first time.
            Protection::TurnedOff(_) if all.iter().any(is_off) => {}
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
        let when = || {
            let start = "<TimeCreated SystemTime='";
            between(event, start, "'").unwrap_or_default().to_string()
        };
        match number {
            "1116" => {
                finds.push((data("Detection ID"), all.len()));
                all.push(Protection::Found {
                    name: data("Threat Name"),
                    place: place_of(&data("Path")),
                    stopped: false,
                    when: when(),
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
            "5001" => all.push(Protection::TurnedOff(when())),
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

/// `file:_C:\x.exe; process:_pid:1` is about `C:\x.exe`. Of a command, only its program is named. The
/// rest can be long, and a receipt with a harmful command in it would look harmful itself.
fn place_of(path: &str) -> String {
    let first = path.split("; ").next().unwrap_or_default();
    match first.split_once(":_") {
        Some((kind, command)) if kind.eq_ignore_ascii_case("CmdLine") => program_of(command)
            .map_or("in a command".into(), |name| {
                format!("in a command for {name}")
            }),
        Some((_, place)) => place.into(),
        None => first.into(),
    }
}

/// The name of the program, if there is no doubt about it.
fn program_of(command: &str) -> Option<String> {
    let (program, _) = split_command(command);
    // Without quotes, the first `.exe` can be a part of what the program was told.
    let is_one = program.rfind(':').is_none_or(|at| at == 1)
        && [" -", " /"].iter().all(|option| !program.contains(option));
    let name = program.rsplit(['/', '\\']).next()?.trim();
    let is_plain = |letter: char| letter.is_alphanumeric() || " ._-+()".contains(letter);
    let is_name = !name.is_empty() && name.chars().count() <= 40 && name.chars().all(is_plain);
    let has_no_words = has_whole_path(&program) || !program.contains(char::is_whitespace);
    (is_one && is_name && has_no_words).then(|| name.into())
}

/// `2026-12-30T07:35:03.1510298Z` is `30 December 2026 at 13:05` in India.
pub fn time_in_words(utc: &str) -> Option<String> {
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let number = |from: usize, to: usize| utc.get(from..to)?.parse::<u16>().ok();
    let utc = [(0, 4), (5, 7), (8, 10), (11, 13), (14, 16)].map(|(from, to)| number(from, to));
    let [Some(year), Some(month), Some(day), Some(hour), Some(minute)] = utc else {
        return None;
    };
    let [year, month, day, hour, minute] = here([year, month, day, hour, minute])?;
    let month = MONTHS.get(usize::from(month).checked_sub(1)?)?;
    let zone = if cfg!(windows) { "" } else { " UTC" };
    Some(format!(
        "{day} {month} {year} at {hour:02}:{minute:02}{zone}"
    ))
}

/// The same time on the clock of this computer: year, month, day, hour and minute.
#[cfg(windows)]
fn here(utc: [u16; 5]) -> Option<[u16; 5]> {
    in_zone(utc, None)
}

#[cfg(not(windows))]
fn here(utc: [u16; 5]) -> Option<[u16; 5]> {
    Some(utc)
}

#[cfg(windows)]
fn in_zone(
    utc: [u16; 5],
    zone: Option<&windows_sys::Win32::System::Time::TIME_ZONE_INFORMATION>,
) -> Option<[u16; 5]> {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::Time::SystemTimeToTzSpecificLocalTime;
    let [year, month, day, hour, minute] = utc;
    let utc = SYSTEMTIME {
        wYear: year,
        wMonth: month,
        wDayOfWeek: 0,
        wDay: day,
        wHour: hour,
        wMinute: minute,
        wSecond: 0,
        wMilliseconds: 0,
    };
    let mut local = utc;
    let zone = zone.map_or(std::ptr::null(), |zone| zone);
    // SAFETY: both times are ours, and without a zone it takes the one of this computer.
    let is_done = unsafe { SystemTimeToTzSpecificLocalTime(zone, &utc, &mut local) } != 0;
    is_done.then_some([
        local.wYear,
        local.wMonth,
        local.wDay,
        local.wHour,
        local.wMinute,
    ])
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

    const TIME: &str = "2026-12-30T07:35:03.1510298Z";

    fn event(number: u32, data: &[(&str, &str)]) -> String {
        let data = data.iter();
        let data: String = data
            .map(|(name, value)| format!("<Data Name='{name}'>{value}</Data>"))
            .collect();
        format!(
            "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System>\
             <Provider Name='Microsoft-Windows-Windows Defender'/><EventID>{number}</EventID>\
             <TimeCreated SystemTime='{TIME}'/></System><EventData>{data}</EventData></Event>"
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
            when: TIME.into(),
        };
        let left_out = |place: &str| Protection::LeavesOut(place.into());
        assert_eq!(
            still_so(in_log(&log.concat())),
            [
                left_out(r"C:\ProgramData\A & B"),
                left_out("files that end with .exe"),
                found,
                Protection::TurnedOff(TIME.into()),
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
            ("{a}", "in a command for some", true),
            ("{b}", "b", false),
            ("{c}", "c", false),
            ("{d}", "d", false),
        ];
        let expected = expected.map(|(name, place, stopped)| Protection::Found {
            name: name.into(),
            place: place.into(),
            stopped,
            when: TIME.into(),
        });
        assert_eq!(still_so(in_log(&log.concat())), expected);
        // That it was off for a while matters if it was during an install.
        let on_again = in_log(&[event(5001, &[]), event(5000, &[])].concat());
        let off = |when: &str| Protection::TurnedOff(when.into());
        assert_eq!(on_again, [off(TIME), Protection::TurnedOn]);
        assert_eq!(still_so(on_again), []);
        let twice = [off("1"), Protection::TurnedOn, off("2"), off("3")];
        assert_eq!(still_so(twice.into()), [off("2")]);
        for nothing in ["", "Access is denied.", "<Event ", "<Event <EventID>5007"] {
            assert_eq!(in_log(nothing), [], "{nothing}");
        }
    }

    #[test]
    fn only_names_the_program_of_a_command() {
        for (command, name) in [
            (r"C:\Program Files\Git\bin\bash.exe -c { x; }", "bash.exe"),
            (r#""C:\My Tools\a b.exe" --x"#, "a b.exe"),
            ("node x.js", "node"),
            (r"C:\tools\run.EXE", "run.EXE"),
        ] {
            let place = place_of(&format!("CmdLine:_{command}"));
            assert_eq!(place, format!("in a command for {name}"), "{command}");
        }
        let long = format!("{}.exe x", "a".repeat(50));
        for unclear in [
            "",
            "run it with C:/a.exe",
            r"C:\tools\run C:\a.exe",
            r"C:\tools\run -x \a.exe",
            r"C:\tools\run /x start a.exe",
            "$(x) y",
            &long,
        ] {
            let place = place_of(&format!("CmdLine:_{unclear}"));
            assert_eq!(place, "in a command", "{unclear}");
        }
    }

    #[test]
    fn says_a_time_in_words() {
        let words = time_in_words(TIME).unwrap();
        assert!(words.contains(" December 2026 at "), "{words}");
        for nothing in [
            "",
            "yesterday",
            "2026-13-41T07:35",
            "2026-12-3\u{e9}T07:35:00Z",
        ] {
            assert_eq!(time_in_words(nothing), None, "{nothing}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn knows_the_time_in_another_place() {
        use windows_sys::Win32::System::Time::TIME_ZONE_INFORMATION;
        // SAFETY: only numbers, and zero is fine for all of them.
        let mut india: TIME_ZONE_INFORMATION = unsafe { std::mem::zeroed() };
        india.Bias = -330;
        let there = |utc| in_zone(utc, Some(&india));
        assert_eq!(there([2026, 12, 30, 7, 35]), Some([2026, 12, 30, 13, 5]));
        assert_eq!(there([2026, 12, 31, 20, 0]), Some([2027, 1, 1, 1, 30]));
    }
}
