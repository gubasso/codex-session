# Conversation routing

Codex looks for a conversation only in its own `CODEX_HOME`, and each account and
group of codex-session has its own. So each command that names a conversation runs
in the account and the group of that conversation. In the tables, "owner" is that
account and that group. "Selected" is the account and the group that codex-session
picks for a command with no conversation.

The tables describe the commands of codex-cli 0.167.0. codex-session also knows the
options of codex-cli 0.180.0 that take a value.

## Commands with an id

| Command                                                                | Runs in                                              |
| ---------------------------------------------------------------------- | ---------------------------------------------------- |
| `resume <id>`                                                          | owner                                                |
| `exec resume <id>`, `exec --json resume <id>`, `exec -m x resume <id>` | owner                                                |
| `e resume <id>`                                                        | owner                                                |
| `resume -m x <id>`, `exec resume --json <id>`                          | owner                                                |
| `-- -m x resume <id>`, a root option before the command                | owner                                                |
| `fork <id>`                                                            | owner                                                |
| `exec fork <id>`                                                       | owner                                                |
| `queue --thread=<id>`, `queue --thread <id>`, in any place             | owner                                                |
| `archive <id>`                                                         | owner                                                |
| `unarchive <id>`                                                       | owner, also for an archived conversation             |
| `delete <id>`, `delete --force <id>`                                   | owner                                                |
| `migrate-rollouts --thread <id>`, `--thread=<id>`, repeatable          | owner, if all ids have the same owner. Else an error |
| `resume <id>` of an archived conversation                              | owner, and Codex answers                             |

An unknown id gives exit code 75 in every row, and Codex does not start. The same
applies to a conversation that a clean-up or a deletion removed, also if the thread
index of codex-session still names it.

If codex-session finds no owner and cannot read one of the folders that it
searched, the command fails with exit code 74 and prints the path. The
conversation possibly still exists there. So exit code 75 means "unknown or gone",
and 74 means "cannot be read". Codex starts in neither case.

## Commands with a name

| Command                                                               | Runs in                                     |
| --------------------------------------------------------------------- | ------------------------------------------- |
| `resume <name>`, `exec resume <name>`                                 | owner, with the id in the place of the name |
| `fork <name>`, `exec fork <name>`                                     | owner, with the id in the place of the name |
| `queue --thread=<name>`, `archive`, `unarchive`, `delete` with a name | owner, with the id in the place of the name |
| `delete --force <name>`                                               | owner, with the name, and Codex refuses it  |

Codex searches a name by other rules than codex-session, and a first message
counts as a name there. So it can take another conversation, and codex-session
hands it the id. `delete <name>` still asks before it deletes, and the question
shows the id.

Codex records a name when the user renames a conversation. The last name counts.
Codex also shows the first message of a conversation as its label. codex-session
does not know that label, so the command fails and asks for the id.

If several conversations have the same name, the command fails with exit code 75
and lists the id, the account, and the group of each one. Pass one of the ids.
This also covers `unarchive <name>` if an active conversation has the same name.
Plain Codex accepts that command, because it looks only at archived conversations.

`exec resume <name>` differs from plain Codex. Plain Codex accepts only a
conversation of the current working directory, unless `--all` is set.
codex-session finds a conversation of any working directory, also without `--all`.
If conversations of two directories have the same name, the command fails and
lists the ids.

`delete --force` accepts only an id. codex-session keeps the name there, because an
id turns a refused command into a deletion with no question.

## Commands that name none

| Command                                                           | Runs in                                                                      |
| ----------------------------------------------------------------- | ---------------------------------------------------------------------------- |
| `resume --last`, `exec resume --last`, also with `--all`          | owner of the last indexed conversation of the group. With none, exit code 75 |
| `resume --json --last`, `resume -m x --last`                      | the same as `resume --last`                                                  |
| `resume --last --all-groups`, `resume --all`, `exec resume --all` | owner of the last indexed conversation of all groups                         |
| `fork --last`                                                     | the same as `resume --last`                                                  |
| `resume`, `fork`, `fork --all`                                    | selected, with the picker of Codex                                           |
| `agents`, `migrate-rollouts` without `--thread`                   | selected                                                                     |

No other command takes a conversation. `apply` and `cloud` take the id of a cloud
task. Codex 0.180.0 no longer has these two commands.

With `--last`, the first argument is the prompt and not a conversation. The
wrapper puts the id of the last conversation directly after `resume` or `fork`.
The index holds only the conversations of `exec --json` and the ones that a resume
added. If the last indexed conversation is no longer on disk, `--last` fails with
exit code 75 until a new one is indexed.

`--all-groups` is an option of codex-session and works only with `--last` or
`--all`. With an id or a name, Codex gets the option and refuses it.

With `--remote`, the conversation lives on another server. The command then runs
in the selected account.

The same applies to `--cloud` of Codex 0.180.0. Its help text says "Open the session
on Codex Cloud", so the conversation is not on this host. This follows from the help
text only. Nobody opened a session with `--cloud`.

## Account, quota, and unknown options

- If `--account` names another account than the owner, codex-session prints a
  warning and uses the owner.
- `resume`, `exec resume`, `fork`, and `exec fork` start a turn. If the owner is in
  a cooldown or has no quota left, they fail before Codex starts. The other
  commands do not depend on the quota.
- codex-session knows which options take a value. It reads an unknown option as
  one with no value. If that is wrong, it takes the value as the conversation,
  finds no owner, and fails. Write `--name=value` to avoid this.
- Before the first message, Codex possibly has no file for a conversation. The
  command then fails as unknown.
