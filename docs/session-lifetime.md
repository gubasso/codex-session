# How long a conversation stays

codex-session keeps the conversations of each account and group in one folder,
the group folder: `<state>/accounts/<account>/groups/<group>/`. It is the
`CODEX_HOME` of the Codex process, and `<state>` is
`$XDG_STATE_HOME/codex-session`. A clean-up deletes the group folders that nobody
uses.

## The rule

A group folder stays for 30 days after its last activity, or for the number of days
that [`retention_days`](#the-key-retention_days) sets. The clean-up then deletes the
folder with all its conversations, and nothing can restore them.

- All conversations of a group stay as long as the youngest one.
- While codex-session runs a session and holds its lock, the group folder stays,
  even if the session is idle for weeks.
- While a background server of Codex listens for the group, the folder stays.
- If codex-session cannot tell whether a folder is in use, it keeps the folder and
  logs a warning.

In three cases a session runs without the lock. Then only activity or a listening
server keeps the folder, and the clean-up can delete it when the retention time
passes with no write:

- Only codex-session was killed, and the Codex process lives on.
- A version of codex-session from before the lock started the session.
- codex-session logged a warning at the start that it cannot take the lock.

If you resume a conversation after the retention time, the start of that command
deletes it first. To keep every conversation for longer, set `retention_days`. To
keep one conversation, copy its rollout file out of the group folder.

## The key `retention_days`

`retention_days` sets how many days a group folder stays after its last activity.
Set it in the user configuration file, `$XDG_CONFIG_HOME/codex-session/config.toml`:

```toml
[session]
retention_days = 90
```

If `XDG_CONFIG_HOME` is not set or is a relative path, the user file is
`~/.config/codex-session/config.toml`.

- The default is 30. It applies if the user file does not exist or does not set the
  key.
- The value is a whole number of 1 or more. The largest value is 4294967295. Any
  other value is an error, and 0 is an error too.
- The key belongs in `[session]`. In `[account]` or any other table, it is an error.
- A shorter time deletes at the next start: that start removes each unused group
  folder that is older than the new time.
- A project file, `.codex-session/config.toml`, cannot set the key. The key in a
  project file is an error.
- `--config <file>` replaces the user file, so that file can set the key. A start
  with `--config` and no key in that file cleans up no group folder. If you always
  start that way, every group folder stays.
- No environment variable and no flag sets the key.
- A user file that exists but cannot be read is an error. Examples are a file with no
  read permission, a symbolic link that points to nothing, and a folder in the place
  of the file.

Each of these errors ends the start with exit code 78, before the clean-up, so the
start deletes nothing. `codex-session config status` shows the number of days.

## What counts as activity

Each change that Codex or codex-session makes to one of these counts:

- the group folder and the files directly in it, such as the databases and the
  index of names
- everything below `sessions/` and `archived_sessions/`, which hold the
  conversations

So a new message, a resume, a rename, and a queued message each start the retention
time again. If you only read a file, the retention time continues.

Only the time of change of a file or folder counts. If you restore a group folder
from a backup with its old times, for example with `cp -a`, the next start can
delete it. Run `touch` on the restored group folder before you start codex-session.

## When the clean-up runs

Each start of codex-session runs the clean-up for every account, before the
command itself. This includes `codex-session version`, `codex-session --version`,
and a start with `--dry-run`. It also includes each command that goes to Codex, such
as `codex-session exec --help` or a command that codex-session does not know.

`codex-session completion` and the help of codex-session itself, such as
`codex-session --help`, do not start the clean-up. A start with `--config` and no
`retention_days` in that file does not clean up group folders.

## The lock files

While codex-session runs a session, it holds a lock on `<state>/accounts/<account>/locks/<group>.lock`.
The operating system releases the lock when codex-session ends, also after a crash.
The files are empty and stay after the clean-up. Do not delete them while a session
runs: the clean-up then no longer sees that session.
