# codex-session

## Overview

`codex-session` is a Unix-only Rust CLI wrapper around the `codex` binary.
Instead of mutating `~/.codex`, it composes wrapper-owned config-recipe layers into a
per-terminal session directory and exports `CODEX_HOME=<session-dir>` to the
wrapped child process.

## Install

`nix/package.nix` builds codex-session, with its bash completion, from
`Cargo.lock`. On the operator's hosts, nix-secrets installs the binary
through Home Manager. It pins this repository as a source and builds the
package with its own nixpkgs:

```nix
pkgs.callPackage "${src}/nix/package.nix" { }
```

To build the package from a checkout, run `nix build .#default`. To run a
debug build from the working tree, run `just run -- <args>`. The `just`
recipes put no binary on `PATH`.

The host tools of the dev environment, such as `nix` and the hook runner
`prek`, are listed in [host-requirements.toml](./host-requirements.toml).

## Usage

Run `codex-session help` for the full verb, flag, and environment variable
reference. A few common patterns:

```bash
codex-session                                        # bare → launches codex TUI
codex-session exec "hello"                           # passthrough verb
codex-session --dry-run exec "hello"                 # show what would run
codex-session account add work                       # register an account
codex-session account list --format json             # inspect accounts
codex-session exec hi                                # auto-selects an account, fails over on rate-limit/auth errors
codex-session --account work exec hi                 # pin a specific account (no rotation)
codex-session login                                  # verify / re-authenticate
codex-session doctor                                 # full setup validation
```

Any verb not owned by the wrapper is forwarded to `codex` with its arguments
unchanged. The one exception is a command that continues or changes a
conversation, where the wrapper can put an id in the place of a name, `--last`, or
`--all`.

### Conversations

A command that names a conversation runs in the account and the group that own it,
whichever account is selected. It takes the id, or the name that you gave the
conversation with a rename:

```bash
codex-session resume <SESSION_ID>             # resume by id
codex-session exec resume my-talk             # resume by the name you gave it
codex-session queue --thread=<SESSION_ID> --message="next step"
codex-session exec resume --last              # last indexed one of the current group
codex-session exec resume --last --all-groups # last indexed one of all groups
```

`--last` knows only the conversations of `exec --json` and the ones that you
resumed through codex-session. It does not know a new conversation of the TUI.

If the conversation is unknown or no longer on disk, or if several conversations
have the name, the command fails with exit code 75. If codex-session finds no owner
and cannot read one of the folders that it searched, the command fails with exit
code 74 and prints the path. Codex starts in neither case.
[`docs/conversation-routing.md`](./docs/conversation-routing.md) lists each
command and where it runs.

## Filesystem layout

Run `codex-session config status` or `codex-session doctor` to see resolved
paths for the current environment. The general structure:

```text
$XDG_CONFIG_HOME/codex-session/
  config.toml                           wrapper config
  config-recipes/*.yaml                 config-recipe manifests
  configs/                              composable config layers
    *.toml                              base config layers
  profiles/                             sibling profile overrides directory
    <name>.config.toml                  profile overrides (one file per profile)

$XDG_CACHE_HOME/codex-session/
  configs.toml                          trust / cache-layer writes
  quota/<account>.json                  cached quota responses

$XDG_STATE_HOME/codex-session/
  state/last-account                    LRU pointer (plain text)
  thread-index.jsonl                    cross-account session resume index (JSONL)
  hook-state.toml                       your decisions on hooks, for every account
  .hook-state.lock                      lock over the decisions on hooks
  accounts/<account>/
    auth.json                           account seed (auth source of truth)
    cooldown.json                       failover cooldown state
    locks/<group-id>.lock               held while a session of the group runs
    groups/<group-id>/
      auth.json                         session copy (synced back on exit)
      config.toml                       composed codex base config (no profile keys)
      <name>.config.toml                emitted per-profile sibling files
      .codex-session-compose.json       composition metadata
      .codex-session-hook-state.toml    hook decisions at the last start
      .codex-session-hook-pending.toml  hook decisions that are not stored yet
      .codex-session-hook-pending.toml.broken  such a file that could not be read
      session-meta.json                 session metadata
```

A clean-up deletes a group folder, with its conversations, 30 days after its last
activity. It keeps the folder of a running session. To change the number of days, set
`retention_days` in the user configuration file. See
[`docs/session-lifetime.md`](./docs/session-lifetime.md#the-key-retention_days).

If the user file `config.toml` exists but cannot be read, each command that reads it
fails with exit code 78. This includes a file with no read permission, a symbolic
link that points to nothing, and a folder in the place of the file. The defaults
apply only when the user file does not exist.

ConfigRecipe manifests list an ordered `config-layers:` array. Each layer is
parsed from `configs/<name>.toml`, deep-merged in order, stripped of its
optional `[env]` table, then written into the session directory as `config.toml`.
Profile overrides are emitted as sibling `<name>.config.toml` files, copied
1:1 from sibling `profiles/<name>.config.toml`. Stock mode still creates a
session directory with an empty `config.toml`.

A manifest is read as YAML 1.2 by `serde-saphyr`, which parses in safe Rust.
Since the parser changed to it, these inputs read differently:

| Input                                                                                                  | Before                      | Now                                                                        |
| ------------------------------------------------------------------------------------------------------ | --------------------------- | -------------------------------------------------------------------------- |
| An unquoted `007`, `01`, `00`, `1_000`, or `1e999` as an entry                                         | The name as written         | Refused: entries must be strings. A quoted `"007"` still works.            |
| An application tag such as `!foo` on an entry, a field value, or an alias                              | A schema error              | A parse error, "unsupported tag". Both exit with code 78.                  |
| An application tag on the root mapping                                                                 | Ignored                     | A parse error, "unsupported tag"                                           |
| `!!seq base` as an entry, or `!!str [base]` as a field value                                           | The tag ignored             | A parse error                                                              |
| `!!null base` as an entry, or as the value of `config-layers`                                          | A parse error               | The schema error for a non-string entry, or for a value that is not a list |
| `profile-files: !!null base`                                                                           | A parse error               | No list, the same as an absent field                                       |
| One anchor repeated by 100 or more aliases                                                             | Accepted in `config-layers` | A parse error from the parse budget. 99 aliases pass.                      |
| Spaces then a tab in indentation, a tab after `-`, an unknown directive such as `%FOO`, or `%YAML 1.3` | A parse error               | Accepted. A tab as the first indentation character is still refused.       |

The wording and the line and column of a parse error can differ from before.

## Composability contract

codex-session's emitted `$CODEX_HOME/` tree is byte-for-byte structurally
compatible with upstream codex's native input contract. Composability is
layered on top, never instead of:

- The emitted `config.toml` matches upstream codex's expected base config —
  it MUST contain no legacy `profile = "..."` selector and no `[profiles.*]`
  tables (rejected by codex v0.134+). The composer enforces this guarantee.
- Profile overrides emit as sibling `<name>.config.toml` files, selected by
  `codex --profile <name>` at invocation time.
- The wrapper never injects `--profile` for user-facing pass-through calls.
  Users pass it on the CLI and it flows to codex unchanged. Wrapper-owned
  health probes (e.g. heartbeat in `account health`) may pass `--profile ping`
  internally; see `docs/upstream-codex.md` §F6b for details.
- The wrapper adds your stored decisions on hooks to the emitted `config.toml`, as
  the `[hooks.state]` tables that Codex itself writes. A value of a recipe layer or
  a profile file wins. See [`docs/hook-trust.md`](./docs/hook-trust.md).

If you want a layer to apply only when a specific profile is active, put it
under `profiles/<name>.config.toml`. If you want it to apply
unconditionally, put it under `configs/<layer>.toml`.

## Multi-account management

When multiple accounts are registered, running with no `--account` (or with
`--account auto`) picks the best one using quota-weighted scoring and
automatically fails over across accounts on rate-limit or auth failures (see
[`docs/account-auto-selector.md`](./docs/account-auto-selector.md)). Passing
`--account <name>` pins that account for the invocation with no rotation. A
command that names a conversation of another account prints a warning and runs in
the account of the conversation.
`--max-retries` caps failover attempts; it does not enable failover, because
failover is on by default for auto. See
[`docs/auth-gate-spec.md`](./docs/auth-gate-spec.md) for the full
authentication model.

### Observability

```bash
codex-session account quota               # all accounts, ranked by composite score
codex-session account quota --detail       # verbose: scoring breakdown per account
codex-session account health               # live auth probe + quota + cooldown status
codex-session account health --fast        # local-only: JWT expiry + cached quota (no network)
codex-session account health --format json # structured output for scripts
```

`account quota` shows rank position and composite score for each account, sorted
by score descending. `account health` combines token validity, plan tier,
cooldown state, and eligibility into a single table. Both support `--format json`
and `--detail` for verbose text output.

## Skills

codex-session does **not** manage personal Codex skills. Codex CLI discovers
skills at these locations (all are scanned; duplicate `name`s are not merged
— both can appear in skill selectors):

- **Repo scopes.** Codex walks up from the current working directory to the
  repo root, looking for `.agents/skills/` at every level (so a project can
  pin a skill at `./.agents/skills/` and a workspace can share one further
  up the tree).
- **User scope.** `~/.agents/skills/` — recommended for personal skills.
- **Admin scope.** `/etc/codex/skills/`.
- **System scope.** Bundled with Codex itself.

Place each personal skill at `~/.agents/skills/<name>/SKILL.md`
(case-sensitive filename). Dotfiles users can stow a `.agents/` tree from
their dotfiles repo to deploy skills as symlinks under
`~/.agents/skills/`.

Reference: <https://developers.openai.com/codex/skills>

## Exit codes

| Code  | Meaning                                                                                                                  |
| ----- | ------------------------------------------------------------------------------------------------------------------------ |
| `0`   | Success                                                                                                                  |
| `64`  | Usage / clap parse failure                                                                                               |
| `65`  | Data error                                                                                                               |
| `66`  | Missing required input                                                                                                   |
| `69`  | Service unavailable                                                                                                      |
| `70`  | Internal software error                                                                                                  |
| `74`  | Generic I/O failure, exec handoff failure, or a folder that cannot be read in the search for a conversation              |
| `75`  | Auth failure / all accounts exhausted, or a conversation that is unknown, gone, ambiguous, or spread over several owners |
| `77`  | Permission denied                                                                                                        |
| `78`  | Configuration error                                                                                                      |
| `126` | Child resolved but is not executable                                                                                     |
| `127` | Child not found                                                                                                          |

Exit codes are a stable user-facing contract (SoT: `src/error.rs`). Child
exit codes are passed through as-is.
