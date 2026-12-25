//! Text expansion on the way from the keyboard to the program: `term:aliases`.
//! A shell's own alias is invisible to a program that reads the keys itself
//! (Claude Code, an editor), so a word is replaced here, where it works the
//! same in the shell, in such a program and on another computer.

use std::collections::BTreeMap;

const ERASE: u8 = 0x7f;

/// What to send instead of `typed`, in parts, or none when the word before the
/// cursor is no alias.
///
/// The parts must reach the program one by one: one that reads the keys itself
/// drops a paste that comes together with anything else.
pub fn expand(
    typed: &[u8],
    before_cursor: &str,
    aliases: &BTreeMap<String, String>,
    is_paste_marked: bool,
) -> Option<Vec<Vec<u8>>> {
    let keeps_space = match typed {
        b" " => true,
        // The shell would complete on it.
        b"\t" => false,
        _ => return None,
    };
    let word = before_cursor.rsplit(char::is_whitespace).next()?;
    // It never presses Enter for the user.
    let text = aliases.get(word)?.trim_end_matches(['\r', '\n']);
    if word.is_empty() || text.is_empty() {
        return None;
    }
    let text = if is_paste_marked { format!("\x1b[200~{text}\x1b[201~") } else { text.into() };
    let mut parts = vec![vec![ERASE; word.chars().count()], text.into_bytes()];
    if keeps_space {
        parts.push(b" ".to_vec());
    }
    Some(parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expanded(typed: &str, before_cursor: &str, is_paste_marked: bool) -> Option<Vec<String>> {
        let aliases = [
            ("AtoRun", "docker compose up -d"),
            ("gco", "git checkout "),
            ("run", "make run\n"),
            ("nothing", "\n"),
            ("žluť", "yellow"),
        ];
        let aliases = aliases.iter().map(|(word, text)| ((*word).to_string(), (*text).to_string())).collect();
        let parts = expand(typed.as_bytes(), before_cursor, &aliases, is_paste_marked)?;
        Some(parts.into_iter().map(|part| String::from_utf8(part).unwrap()).collect())
    }

    #[test]
    fn a_space_or_a_tab_expands_the_word_before_the_cursor() {
        let erased = "\x7f".repeat(6);
        let pasted = "\x1b[200~docker compose up -d\x1b[201~";
        for line in ["AtoRun", "petr@pc:~$ AtoRun"] {
            assert_eq!(expanded(" ", line, true).unwrap(), [&erased, pasted, " "]);
            assert_eq!(expanded("\t", line, true).unwrap(), [&erased, pasted]);
        }
        assert_eq!(expanded(" ", "AtoRun", false).unwrap(), [&erased, "docker compose up -d", " "]);
        assert_eq!(expanded(" ", "žluť", false).unwrap(), ["\x7f\x7f\x7f\x7f", "yellow", " "]);
        for typed in ["\r", "a", "  "] {
            assert_eq!(expanded(typed, "AtoRun", true), None, "{typed:?}");
        }
    }

    #[test]
    fn only_the_whole_word_as_it_is_written_counts() {
        for line in ["notAtoRun", "atorun", "git status ", "AtoRun ", ""] {
            assert_eq!(expanded(" ", line, true), None, "{line:?}");
        }
    }

    #[test]
    fn it_never_presses_enter() {
        assert_eq!(expanded(" ", "run", false).unwrap(), ["\x7f\x7f\x7f", "make run", " "]);
        assert_eq!(expanded(" ", "nothing", false), None);
        assert_eq!(expanded(" ", "gco", false).unwrap()[1], "git checkout ");
    }
}
