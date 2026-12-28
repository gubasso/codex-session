# How long a conversation stays

codex-session keeps the conversations of each account and group in one folder,
the group folder: `<state>/accounts/<account>/groups/<group>/`. It is the
`CODEX_HOME` of the Codex process, and `<state>` is
`$XDG_STATE_HOME/codex-session`. A clean-up deletes the group folders that nobody
uses.

## The rule

A group folder stays for seven days after its last activity. The clean-up then
deletes the folder with all its conversations, and nothing can restore them.

- All conversations of a group stay as long as the youngest one.
- While a session runs, its group folder stays, even if the session is idle for
  weeks.
- While a background server of Codex listens for the group, the folder stays.
- If codex-session cannot tell whether a folder is in use, it keeps the folder and
  logs a warning.

If you resume a conversation after the seven days, the start of that command
deletes it first. To keep a conversation for longer, copy its rollout file out of
the group folder.

## What counts as activity

Each change that Codex or codex-session makes to one of these counts:

- the group folder and the files directly in it, such as the databases and the
  index of names
- everything below `sessions/` and `archived_sessions/`, which hold the
  conversations

So a new message, a resume, a rename, and a queued message each start the seven
days again. If you only read a file, the seven days continue.

## When the clean-up runs

Each start of codex-session runs the clean-up for every account, before the
command itself. This includes `codex-session version`, `codex-session --version`,
and a start with `--dry-run`. Only `codex-session completion`, the help, and a
command line that codex-session refuses do not start it.

## The lock files

A running session holds a lock on `<state>/accounts/<account>/locks/<group>.lock`.
The operating system releases the lock when codex-session ends, also after a crash.
The files are empty and stay after the clean-up. Do not delete them while a session
runs: the clean-up then no longer sees that session.
