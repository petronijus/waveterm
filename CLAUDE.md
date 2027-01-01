@AGENTS.md

## Claude Code in this repo

Project configuration lives in `.claude/` (committed). What it does for you:

- **Hooks** (`.claude/settings.json`):
  - every file you write — with the edit tools or from the shell — is
    formatted with `tools/dev/format.sh`; a complaint it cannot fix comes
    back to you;
  - writing key material, `target/` and `Cargo.lock` is refused, from the
    shell too, and so is a shell command that prints key material;
  - when you finish a turn with code changes, `just check` runs in the
    background; if it fails, you are woken with the output.

## Seeing the app

`just test-ui` drives the app without taking the foreground. For something it
does not cover, start the debug build with `GPUI_KIT_DRIVER=stdin` and write
commands to it (`key cmd-d`, `type ls`, `click 300,200`,
`screenshot /path.png`); `tools/dev/ui-check.py` shows how. Web pages are
native views and are missing from those screenshots.

## Subagents — delegate to them

| Agent | Model / effort | When |
|---|---|---|
| `test-runner` | haiku / low | after code changes and before calling work done; read-only verdict |
| `test-writer` | sonnet / high | when test-runner reports red, and to write tests; pass `model: "opus"` for a racy or flaky failure |
| `responsiveness-reviewer` | session / high | before committing a change under `crates/` |
| `docs-writer` | sonnet / medium | never by hand for a finished change: `just docs-review` runs it and records the review |

## Docs

When a change is finished and about to be committed for a push, run
`just docs-review` in the background (minutes; it edits Markdown files only).
Read what it changed, settle its `TO DO` lines yourself (it cannot write under
`.claude/`), and commit all of it with `.claude/docs-reviewed`. The pre-push
hook refuses the push otherwise, from any session or directory; it lets through
only an autosync and a machine without `claude`.

## Committing

When Petr asks to run the checks and commit a stretch of work, follow the
global `commit-in-background` skill. Small diffs are committed inline. Never
push without its own word.
