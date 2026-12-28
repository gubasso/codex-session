# Hook trust

Codex runs a hook only after you trust it. `codex-session` gives each session a
folder of its own as `CODEX_HOME`, and Codex keeps your decision in that folder.
`codex-session` carries the decision to each later start, in every account and
every group.

## What is carried

A decision has two parts, and `codex-session` carries each one apart:

- The trust: the hash that Codex wrote when you approved the hook. For a hook of
  a plugin, this includes the hash of the plugin contents.
- The switch: `enabled = false` when you disable a hook, and `enabled = true`
  when you enable it again.

This covers the hooks of a recipe layer, a profile file, a `hooks.json` in the
session folder, a project, a plugin, and the command line.

`codex-session` never trusts a hook for you. It computes no hash, and it never
passes `--dangerously-bypass-hook-trust`.

## When Codex asks again

Codex compares the carried hash with the hook that it finds. It asks again in
these cases:

- The hook changed: its event, its matcher, or its command.
- The hook moved. Codex identifies a hook by its file, its event, and its
  position in that file. A new hook in front of an old one moves the old one.
- The contents of a plugin changed.
- The trust of a plugin hook has no hash of the plugin contents. This is an old
  form, and `codex-session` does not carry it.
- A stored decision changed after this session started: another session changed
  it, or you edited the store. Then `codex-session` does not carry what you
  approved or enabled in this session, because it cannot tell which decision is
  newer. A disable or a removed trust always counts. The same rule holds for a
  session that was killed.
- You start `codex-session` for the first time after the update that added this
  page. Approve your hooks one more time.

Two recipes can have different hooks at the same position of `config.toml`. They
share one decision. If you change the recipe, Codex asks again, and a disable
applies to the hook of the other recipe too.

## Disable a hook

Disable the hook in the `/hooks` screen of Codex. The hook stays disabled at each
later start. To use it again, enable it in the same screen.

A session that is already open keeps its own state until it ends.

## Take a trust back

The `/hooks` screen of Codex 0.167.0 has no key that takes a trust back. Delete
the entry from the store:

1. Open `~/.local/state/codex-session/hook-state.toml`. If you set
   `XDG_STATE_HOME`, the file is in `$XDG_STATE_HOME/codex-session/`.
2. Delete the table `[hooks.state."<key>"]` of the hook. In a key,
   `$CODEX_HOME` stands for the session folder.
3. Save the file with its mode `600`. `codex-session` does not read a store that
   another user can read.

If you delete the file, you clear every stored decision, each disable included.

You can delete the entry from the `config.toml` of a session folder instead. The
next start in that group removes it from the store.

An entry of a hook that no longer exists has no effect. You can leave it.

## A configuration file wins

A recipe layer or a profile file can set `enabled` or the hashes of a hook under
`[hooks.state]`. That value wins over your decision in the `/hooks` screen. To
change it, edit that file. `codex-session` never edits it.

A value of a profile file has an effect only when you select the profile.

## If the store has an error

`codex-session` starts Codex without the stored decisions and writes a warning to
its log. Codex then asks again for each hook whose trust was in the store.

A hook can still run in that case, although you disabled it: a recipe layer or a
profile file sets its trust, and only the disable is in the store. A disable from
the same group that is not in the store yet still holds.

`codex-session` does not replace a store that it cannot read. It keeps each
disable and each removed trust from that time, and stores them when the store is
correct again. Correct the file, or delete it to start with an empty store.

If another process holds the lock of the store for more than two seconds, the
start goes on. It uses the stored decisions and saves the new ones later.

## The limit of a trust

The hash of a command hook covers the command, and not the script that the command
starts. If the script changes, Codex does not ask again. Codex without
`codex-session` has the same limit.

A command with a relative path or with `$CODEX_HOME` can start another script in
another folder or group. Use an absolute path in the command of a hook.
