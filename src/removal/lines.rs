//! Takes the lines an install added back out of a settings file, and puts back the ones they
//! replaced.
use crate::changes::{Edit, split_lines};

/// Undoes each edit where its lines still stand exactly as the install wrote them.
/// Returns the new text, and the edits that couldn't be undone.
pub fn cut(text: &[u8], edits: &[Edit]) -> (Vec<u8>, Vec<Edit>) {
    let mut lines = split_lines(text);
    let mut missing = Vec::new();
    // From the end, so that the last of several copies goes first.
    for edit in edits.iter().rev() {
        let (added, lost) = (split_lines(&edit.added), split_lines(&edit.lost));
        let brings_back = has_words(&edit.lost, 0);
        if !has_words(&edit.added, 0) {
            // A blank line harms nobody. But without words, there is no telling where the old
            // lines were.
            if brings_back {
                missing.push(edit.clone());
            }
            continue;
        }
        let ends = (0..lines.len()).filter(|at| at + added.len() <= lines.len());
        let found: Vec<usize> = ends.filter(|at| stands_at(&lines, *at, &added)).collect();
        let at = match found[..] {
            // One of the two uses two bytes per letter. Together they would be unreadable.
            _ if brings_back && edit.added.contains(&0) != edit.lost.contains(&0) => None,
            [at] => Some(at),
            // With several copies of a short word like `fi`, a wrong guess breaks the script.
            [.., at] if !brings_back && has_words(&edit.added, 3) => Some(at),
            _ => None,
        };
        match at {
            Some(at) => drop(lines.splice(at..at + added.len(), lost)),
            None => missing.push(edit.clone()),
        }
    }
    missing.reverse();
    (lines.concat(), missing)
}

/// Whether these lines come right after something like `then`. A shell script with nothing in between
/// is broken.
pub fn is_needed(text: &[u8], added: &[u8]) -> bool {
    const OPEN: [&[u8]; 7] = [b"then", b"do", b"else", b"{", b"(", b"&&", b"||"];
    let (lines, added) = (split_lines(text), split_lines(added));
    let ends = (0..lines.len()).filter(|at| at + added.len() <= lines.len());
    let mut found = ends.filter(|at| stands_at(&lines, *at, &added));
    found.any(|at| {
        let mut above = lines[..at].iter().rev().map(|line| line.trim_ascii());
        let last = above.find(|line| !line.is_empty()).unwrap_or_default();
        last.ends_with(b"|")
            || last.ends_with(b"\\")
            || OPEN.iter().any(|word| last.ends_with(word))
    })
}

fn stands_at(lines: &[&[u8]], at: usize, wanted: &[&[u8]]) -> bool {
    wanted
        .iter()
        .zip(&lines[at..])
        .enumerate()
        .all(|(i, (want, line))| {
            // Some editors drop the line break at the very end of a file, or add the missing one.
            let is_last = at + i + 1 == lines.len() && !line.ends_with(b"\n");
            let was_last = !want.ends_with(b"\n");
            want == line
                || ((is_last || was_last) && want.trim_ascii_end() == line.trim_ascii_end())
        })
}

/// Whether some line has more than `length` letters in it, not counting spaces.
fn has_words(block: &[u8], length: usize) -> bool {
    split_lines(block).iter().any(|line| {
        let letters = line.iter().filter(|b| **b != 0 && !b.is_ascii_whitespace());
        letters.count() > length
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(added: &str, lost: &str) -> Edit {
        Edit {
            added: added.into(),
            lost: lost.into(),
        }
    }

    fn check(text: &str, added: &[&str], left: &str, missing: &[&str]) {
        let edits = |list: &[&str]| -> Vec<Edit> { list.iter().map(|b| edit(b, "")).collect() };
        let (now, not_found) = cut(text.as_bytes(), &edits(added));
        assert_eq!(String::from_utf8(now).unwrap(), left, "{text:?}");
        assert_eq!(not_found, edits(missing), "{text:?}");
    }

    #[test]
    fn replaced_lines_come_back() {
        let swap = edit("PATH=new:old\n", "PATH=old\n");
        let (now, missing) = cut(b"mine\nPATH=new:old\nlater\n", std::slice::from_ref(&swap));
        assert_eq!(
            (&now[..], missing.len()),
            (&b"mine\nPATH=old\nlater\n"[..], 0)
        );
        // Two copies: the old line belongs in one of these places, and nobody knows which.
        for text in ["PATH=new:old\nPATH=new:old\n", "PATH=new:old:mine\n"] {
            let (now, missing) = cut(text.as_bytes(), std::slice::from_ref(&swap));
            assert_eq!((now, missing), (text.into(), vec![swap.clone()]));
        }
    }

    #[test]
    fn lines_that_were_only_taken_away_have_no_place_to_go() {
        for added in ["", "\n"] {
            let gone = edit(added, "alias x=y\n");
            let (now, missing) = cut(b"a\n\nb\n", std::slice::from_ref(&gone));
            assert_eq!((now, missing), (b"a\n\nb\n".to_vec(), vec![gone]));
        }
        // Blank ones don't matter.
        assert_eq!(cut(b"a\n", &[edit("", "\n")]).1, []);
    }

    #[test]
    fn two_kinds_of_text_are_never_mixed() {
        let wide: Vec<u8> = "old\n".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let swap = Edit {
            added: b"new\n".to_vec(),
            lost: wide,
        };
        let (now, missing) = cut(b"new\nlater\n", std::slice::from_ref(&swap));
        assert_eq!((now, missing), (b"new\nlater\n".to_vec(), vec![swap]));
    }

    #[test]
    fn a_replaced_last_line_does_not_stick_to_the_next_one() {
        for (before, after, later) in [
            ("a\nX=1", "a\nX=2\nnew\n", "a\nX=2\nnew\nlater\n"),
            ("a\nX=1", "a\nX=2", "a\nX=2\nlater\n"),
        ] {
            let before = before.as_bytes().to_vec();
            let edit = crate::changes::settings_edit("x".as_ref(), Some(&before), after.as_bytes());
            let (now, missing) = cut(later.as_bytes(), &edit.edits);
            assert_eq!(String::from_utf8(now).unwrap(), "a\nX=1\nlater\n");
            assert!(missing.is_empty());
        }
    }

    #[test]
    fn cuts_whole_blocks_and_nothing_else() {
        check(
            "mine\nexport A\nexport B\nmore\n",
            &["export A\nexport B\n"],
            "mine\nmore\n",
            &[],
        );
        check(
            "export A\nmine\nexport B\n",
            &["export A\n", "export B\n"],
            "mine\n",
            &[],
        );
        check("mine\n", &[], "mine\n", &[]);
        // `export A` is part of a longer line here, so it is not ours.
        check(
            "export A=1\n",
            &["export A\n"],
            "export A=1\n",
            &["export A\n"],
        );
    }

    #[test]
    fn a_block_that_changed_is_left_alone() {
        check(
            "if x\nmy line\nfi\n",
            &["if x\nfi\n"],
            "if x\nmy line\nfi\n",
            &["if x\nfi\n"],
        );
        check(
            "export A=2\n",
            &["export A=1\n"],
            "export A=2\n",
            &["export A=1\n"],
        );
    }

    #[test]
    fn small_words_that_appear_twice_are_never_guessed() {
        let text = "if a\nfi\nif b\nfi\n";
        check(text, &["fi\n"], text, &["fi\n"]);
        // Leaving a blank line behind harms nobody, so it isn't worth mentioning.
        check("a\n\nb\n\n", &["\n"], "a\n\nb\n\n", &[]);
        // For a real line, the last copy is the one the install added.
        check(
            "export A\nmine\nexport A\n",
            &["export A\n"],
            "export A\nmine\n",
            &[],
        );
    }

    #[test]
    fn last_line_may_have_lost_its_line_break() {
        check("mine\nexport A", &["export A\n"], "mine\n", &[]);
        check("mine\r\nexport A", &["export A\r\n"], "mine\r\n", &[]);
    }

    #[test]
    fn utf16_keeps_every_other_byte() {
        let utf16 = |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(u16::to_le_bytes).collect() };
        let before = utf16("\u{feff}mine Ċ\r\n");
        let after = [before.clone(), utf16("export A\r\n")].concat();
        let edit = crate::changes::settings_edit("x".as_ref(), Some(&before), &after);
        let edited_later = [after, utf16("later\r\n")].concat();
        let (now, missing) = cut(&edited_later, &edit.edits);
        assert_eq!(now, [before, utf16("later\r\n")].concat());
        assert!(missing.is_empty());
    }
}
