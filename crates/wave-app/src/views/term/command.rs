//! What the command that a shell runs is: an agent, or something that takes the
//! terminal for itself.

/// What Wave starts commands with but does not mean.
const WRAPPERS: &[&str] = &[
    "sudo",
    "doas",
    "pkexec",
    "rlwrap",
    "env",
    "time",
    "nice",
    "nohup",
    "chrt",
    "stdbuf",
    "script",
    "scriptreplay",
    "sshpass",
];

/// Programs that always take the whole terminal.
const TAKE_ALL: &[&str] = &[
    "tmux",
    "screen",
    "byobu",
    "dtach",
    "abduco",
    "tmate",
    "vim",
    "nvim",
    "emacs",
    "nano",
    "less",
    "more",
    "man",
    "most",
    "view",
    "htop",
    "top",
    "btop",
    "fzf",
    "ranger",
    "mc",
    "nnn",
    "k9s",
    "nmtui",
    "alsamixer",
    "tig",
    "gdb",
    "lldb",
    "mutt",
    "neomutt",
    "alpine",
    "weechat",
    "irssi",
    "dialog",
    "whiptail",
    "psql",
    "mysql",
    "sqlite3",
    "mongo",
    "redis-cli",
];

/// Interactive only without a script.
const LANGUAGES: &[&str] =
    &["python", "python3", "python2", "node", "ruby", "perl", "php", "lua", "ipython", "bpython", "irb"];

const SHELLS: &[&str] = &[
    "bash",
    "sh",
    "zsh",
    "fish",
    "ksh",
    "mksh",
    "dash",
    "ash",
    "tcsh",
    "csh",
    "xonsh",
    "elvish",
    "nu",
    "nushell",
    "pwsh",
    "powershell",
    "cmd",
];

const AGENTS: &[&str] = &["claude", "gemini", "codex"];

/// The coding agent that a command starts.
pub fn agent(command: &str) -> Option<&'static str> {
    let command = without_assignments(command);
    AGENTS.iter().copied().find(|agent| {
        let rest = command.strip_prefix(agent);
        rest.is_some_and(|rest| !rest.starts_with(|sign: char| sign.is_ascii_alphanumeric() || sign == '_'))
    })
}

/// Without `env` and the variables it is started with.
fn without_assignments(command: &str) -> &str {
    let mut command = command.trim();
    if let Some(rest) = command.strip_prefix("env").filter(|rest| rest.starts_with(char::is_whitespace)) {
        command = rest.trim_start();
    }
    loop {
        let name = command.find(|sign: char| !sign.is_ascii_alphanumeric() && sign != '_').unwrap_or(command.len());
        let Some(value) = command[name..].strip_prefix('=').filter(|_| name > 0) else { return command };
        let end = match value.chars().next() {
            Some(quote @ ('"' | '\'')) => value[1..].find(quote).map(|end| end + 2),
            _ => value.find(char::is_whitespace),
        };
        let Some(rest) = end.map(|end| &value[end..]).filter(|rest| rest.starts_with(char::is_whitespace)) else {
            return command;
        };
        command = rest.trim_start();
    }
}

/// The program that holds the terminal, so that nothing else can be run in it.
pub fn blocking(command: &str, is_full_screen: bool) -> Option<&str> {
    let mut words = command.split_whitespace().skip_while(|word| WRAPPERS.contains(word));
    let program = base_name(words.next()?);
    let arguments: Vec<&str> = words.collect();
    let has = |wanted: &[&str]| arguments.iter().any(|argument| wanted.contains(argument));
    let blocks = is_full_screen
        || TAKE_ALL.contains(&program)
        || match program {
            "docker" | "podman" | "kubectl" | "k3s" | "oc" => match arguments.first() {
                Some(&"attach") => true,
                Some(&"exec") => has(&["-it", "-i", "-t"]),
                _ => false,
            },
            "lxc" if arguments.first() == Some(&"exec") => has(&["-t", "-T"]) || ends_in_shell(&arguments),
            "ssh" | "mosh" | "telnet" | "rlogin" => true,
            "su" | "machinectl" | "chroot" | "nsenter" | "lxc" => arguments.is_empty() || ends_in_shell(&arguments),
            _ if SHELLS.contains(&program) => arguments.is_empty() || has(&["-i", "--login", "-l", "-s"]),
            _ => LANGUAGES.contains(&program) && arguments.is_empty(),
        };
    blocks.then_some(program)
}

fn ends_in_shell(arguments: &[&str]) -> bool {
    arguments.last().is_some_and(|last| SHELLS.contains(&base_name(last)))
}

fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// For a shell of the POSIX kind.
pub fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Goes to a folder from the prompt, in place of what is typed there. The shell
/// must see a leading `~` without quotes.
pub fn change_folder(path: &str) -> String {
    let path = match path.strip_prefix("~/") {
        _ if path == "~" => "~".into(),
        Some(rest) => format!("~/{}", quote(rest)),
        None => quote(path),
    };
    format!("\x15cd {path}\r")
}

/// Goes on with a session of Claude Code, which it finds only from the folder
/// where the session was.
pub fn resume_claude(session: &str, folder: &str, current_folder: &str) -> String {
    let command = format!("claude --resume {session}\n");
    if folder.is_empty() || folder == current_folder {
        return command;
    }
    format!("cd {} && {command}", quote(folder))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_are_known_by_their_command() {
        for command in [
            "claude",
            "claude --dangerously-skip-permissions",
            r#"ANTHROPIC_API_KEY="test" claude"#,
            "env FOO=bar claude --print",
            "A='1 2' B=3  claude",
            "  claude ",
        ] {
            assert_eq!(agent(command), Some("claude"), "{command}");
        }
        assert_eq!(agent("codex exec"), Some("codex"));
        assert_eq!(agent("gemini"), Some("gemini"));
        for command in ["claudes", "echo claude", "ls ~/claude", "cat /logs/claude", "", "A=1", "claude_x"] {
            assert_eq!(agent(command), None, "{command}");
        }
    }

    #[test]
    fn programs_that_take_the_terminal_are_known() {
        for (command, program) in [
            ("vim notes", "vim"),
            ("sudo /usr/bin/htop", "htop"),
            ("docker exec -it web sh", "docker"),
            ("kubectl attach pod", "kubectl"),
            ("ssh host", "ssh"),
            ("bash", "bash"),
            ("zsh -l", "zsh"),
            ("python3", "python3"),
            ("su", "su"),
            ("chroot /mnt /bin/bash", "chroot"),
        ] {
            assert_eq!(blocking(command, false), Some(program), "{command}");
        }
        for command in
            ["ls -la", "docker ps", "docker exec web ls", "bash -c ls", "python3 run.py", "chroot /mnt ls", "", "sudo"]
        {
            assert_eq!(blocking(command, false), None, "{command}");
        }
        assert_eq!(blocking("./my-tool --x", true), Some("my-tool"));
    }

    #[test]
    fn paths_are_quoted_for_the_shell() {
        assert_eq!(quote("it's here"), r"'it'\''s here'");
        assert_eq!(change_folder("~"), "\x15cd ~\r");
        assert_eq!(change_folder("~/My Files"), "\x15cd ~/'My Files'\r");
        assert_eq!(change_folder("/a b"), "\x15cd '/a b'\r");
        assert_eq!(resume_claude("12", "/a", "/a"), "claude --resume 12\n");
        assert_eq!(resume_claude("12", "/a", "/b"), "cd '/a' && claude --resume 12\n");
    }
}
