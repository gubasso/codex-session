//! Conversation of a forwarded command.
//!
//! What this is: a pure reader of the forwarded argv. It says which
//! conversation a `codex` command names, and it puts an id into the argv.
//! What this is not: the search for the owner of that conversation.
//!
//! The tables hold the commands and the options of codex 0.167.0 and 0.180.0,
//! see `docs/upstream-codex.md` F20.

use std::ffi::OsString;

/// The conversation that a command asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    /// The command names none.
    None,
    /// The last recorded conversation, of the current group or of all groups.
    Last { all_groups: bool },
    /// Ids or names, in the order of the argv.
    Named(Vec<String>),
}

/// A command that takes a conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Command {
    Resume,
    Fork,
    ExecResume,
    ExecFork,
    Queue,
    Archive,
    Unarchive,
    Delete,
    MigrateRollouts,
}

impl Command {
    /// The command starts a turn in the account of the conversation.
    pub(crate) const fn starts_turn(self) -> bool {
        matches!(
            self,
            Self::Resume | Self::Fork | Self::ExecResume | Self::ExecFork
        )
    }

    /// The command goes on with the conversation itself, not with a copy.
    pub(crate) const fn resumes(self) -> bool {
        matches!(self, Self::Resume | Self::ExecResume)
    }

    const fn options(self) -> &'static Options {
        match self {
            Self::Resume | Self::Fork => &INTERACTIVE,
            Self::ExecResume | Self::ExecFork => &EXEC_CONVERSATION,
            Self::Queue => &QUEUE,
            Self::Archive | Self::Unarchive | Self::Delete => &ARCHIVE,
            Self::MigrateRollouts => &MIGRATE_ROLLOUTS,
        }
    }
}

/// The options of one command that take a value. Any other option takes none.
struct Options {
    /// Options that take exactly one value.
    one: &'static [&'static str],
    /// `-i`/`--image` takes every word up to the next option, not only one.
    many_images: bool,
}

/// The root, `resume`, and `fork`.
const INTERACTIVE: Options = Options {
    one: &[
        "-c",
        "--config",
        "--enable",
        "--disable",
        "--remote",
        "--remote-auth-token-env",
        "--env",
        "-m",
        "--model",
        "--local-provider",
        "-p",
        "--profile",
        "-s",
        "--sandbox",
        "-C",
        "--cd",
        "--add-dir",
        "-a",
        "--ask-for-approval",
    ],
    many_images: true,
};

const EXEC: Options = Options {
    one: &[
        "-c",
        "--config",
        "--enable",
        "--disable",
        "-m",
        "--model",
        "--local-provider",
        "-p",
        "--profile",
        "-s",
        "--sandbox",
        "-C",
        "--cd",
        "--add-dir",
        "--web-search",
        "--approvals-reviewer",
        "--service-tier",
        "--env",
        "--reasoning-summary",
        "--verbosity",
        "--effort",
        "--remote",
        "--remote-auth-token-env",
        "--thread-source",
        "--cyber-access-program",
        "--output-schema",
        "--color",
        "-o",
        "--output-last-message",
    ],
    many_images: true,
};

/// `exec resume` and `exec fork`.
///
/// `exec resume` of codex 0.180.0 refuses `--service-tier` as an unknown
/// option, and `exec fork` accepts it. In the shared table it does no harm.
const EXEC_CONVERSATION: Options = Options {
    one: &[
        "-c",
        "--config",
        "--enable",
        "--disable",
        "-m",
        "--model",
        "--web-search",
        "--approvals-reviewer",
        "--service-tier",
        "--env",
        "--reasoning-summary",
        "--verbosity",
        "--effort",
        "--remote",
        "--remote-auth-token-env",
        "--thread-source",
        "--cyber-access-program",
        "--output-schema",
        "-o",
        "--output-last-message",
    ],
    many_images: false,
};

const QUEUE: Options = Options {
    one: &[
        "--thread",
        "--message",
        "-c",
        "--config",
        "--enable",
        "--disable",
        "--remote",
        "--remote-auth-token-env",
        "-p",
        "--profile",
        "-C",
        "--cd",
    ],
    many_images: false,
};

/// `archive`, `unarchive`, and `delete`.
const ARCHIVE: Options = Options {
    one: &[
        "-c",
        "--config",
        "--enable",
        "--disable",
        "--remote",
        "--remote-auth-token-env",
        "-m",
        "--model",
        "--local-provider",
        "-p",
        "--profile",
        "-s",
        "--sandbox",
        "-C",
        "--cd",
        "--add-dir",
    ],
    many_images: true,
};

const MIGRATE_ROLLOUTS: Options = Options {
    one: &[
        "--thread",
        "-c",
        "--config",
        "--enable",
        "--disable",
        "--max-mib-per-second",
    ],
    many_images: false,
};

/// Root commands that take no conversation. Any other word is a prompt, and
/// codex accepts a command after a prompt.
///
/// Codex 0.180.0 has no `apply`, `a`, and `cloud`. They stay in the list for
/// 0.167.0, which is still in use.
const OTHER_ROOT_COMMANDS: &[&str] = &[
    "agents",
    "review",
    "login",
    "logout",
    "mcp",
    "plugin",
    "app-server",
    "remote-control",
    "completion",
    "update",
    "doctor",
    "sandbox",
    "debug",
    "apply",
    "a",
    "migrate-nfs-db",
    "cloud",
    "exec-server",
    "features",
    "help",
];

/// The same for `exec`.
const OTHER_EXEC_COMMANDS: &[&str] = &["review", "help"];

/// One part of the argv.
enum Item {
    Word {
        at: usize,
        /// The word stands after `--`, so it is never a command.
        literal: bool,
    },
    Option {
        at: usize,
        name: String,
        value: Option<String>,
        /// The option ends the open list of files of `-i`.
        ends_images: bool,
    },
}

struct Reader<'a> {
    argv: &'a [OsString],
    at: usize,
    options: &'static Options,
    literal: bool,
    images_open: bool,
}

impl Reader<'_> {
    fn text(&self, at: usize) -> Option<String> {
        self.argv
            .get(at)
            .map(|arg| arg.to_string_lossy().into_owned())
    }
}

impl Iterator for Reader<'_> {
    type Item = Item;

    fn next(&mut self) -> Option<Item> {
        let mut at = self.at;
        let mut text = self.text(at)?;
        self.at += 1;
        if !self.literal && text == "--" {
            self.literal = true;
            at = self.at;
            text = self.text(at)?;
            self.at += 1;
        }
        if self.literal || is_word(&text) {
            return Some(Item::Word {
                at,
                literal: self.literal,
            });
        }

        let ends_images = std::mem::take(&mut self.images_open);
        let (name, mut value) = split_option(&text);
        if value.is_none() {
            if self.options.one.contains(&name.as_str()) {
                value = self.text(self.at);
                self.at += 1;
            } else if matches!(name.as_str(), "-i" | "--image") {
                if self.options.many_images {
                    while self.text(self.at).is_some_and(|next| is_word(&next)) {
                        self.at += 1;
                    }
                    self.images_open = true;
                } else {
                    self.at += 1;
                }
            }
        }
        Some(Item::Option {
            at,
            name,
            value,
            ends_images,
        })
    }
}

/// A single `-` is a word: codex reads the prompt from stdin for it.
fn is_word(text: &str) -> bool {
    !text.starts_with('-') || text == "-"
}

/// Split `--name=value` and `-nVALUE` into the name and the value.
fn split_option(text: &str) -> (String, Option<String>) {
    if text.starts_with("--") {
        return text.split_once('=').map_or_else(
            || (text.to_owned(), None),
            |(name, value)| (name.to_owned(), Some(value.to_owned())),
        );
    }
    match text.char_indices().nth(2) {
        Some((end, _)) => (text[..end].to_owned(), Some(text[end..].to_owned())),
        None => (text.to_owned(), None),
    }
}

/// An option of the wrapper or of codex that asks for the last conversation.
struct LastFlag {
    at: usize,
    ends_images: bool,
}

/// A `--thread` option.
struct Thread {
    at: usize,
    value: String,
}

#[allow(clippy::struct_excessive_bools)] // One flag for each option that counts.
struct Parsed {
    command: Command,
    command_at: usize,
    /// Positions of the arguments after the command.
    words: Vec<usize>,
    threads: Vec<Thread>,
    /// `--force` of `delete`.
    force: bool,
    last_flags: Vec<LastFlag>,
    last: bool,
    all: bool,
    all_groups: bool,
}

fn parse(argv: &[OsString]) -> Option<Parsed> {
    let mut reader = Reader {
        argv,
        at: 0,
        options: &INTERACTIVE,
        literal: false,
        images_open: false,
    };
    let mut in_exec = false;
    let (command, command_at) = loop {
        match reader.next()? {
            Item::Option { name, .. } if leaves_no_target(&name) => return None,
            Item::Option { .. } => {}
            Item::Word { literal: true, .. } => return None,
            Item::Word { at, .. } => {
                let word = reader.text(at)?;
                let command = match (in_exec, word.as_str()) {
                    (false, "exec" | "e") => {
                        in_exec = true;
                        reader.options = &EXEC;
                        continue;
                    }
                    (false, "resume") => Command::Resume,
                    (false, "fork") => Command::Fork,
                    (false, "queue") => Command::Queue,
                    (false, "archive") => Command::Archive,
                    (false, "unarchive") => Command::Unarchive,
                    (false, "delete") => Command::Delete,
                    (false, "migrate-rollouts") => Command::MigrateRollouts,
                    (true, "resume") => Command::ExecResume,
                    (true, "fork") => Command::ExecFork,
                    (false, other) if OTHER_ROOT_COMMANDS.contains(&other) => return None,
                    (true, other) if OTHER_EXEC_COMMANDS.contains(&other) => return None,
                    _ => continue,
                };
                break (command, at);
            }
        }
    };

    reader.options = command.options();
    let mut parsed = Parsed {
        command,
        command_at,
        words: Vec::new(),
        threads: Vec::new(),
        force: false,
        last_flags: Vec::new(),
        last: false,
        all: false,
        all_groups: false,
    };
    for item in reader {
        match item {
            Item::Word { at, .. } => parsed.words.push(at),
            Item::Option { name, .. } if leaves_no_target(&name) => return None,
            Item::Option {
                at,
                name,
                value,
                ends_images,
            } => {
                match name.as_str() {
                    "--last" => parsed.last = true,
                    "--all" => parsed.all = true,
                    "--all-groups" => parsed.all_groups = true,
                    "--thread" => {
                        parsed
                            .threads
                            .extend(value.map(|value| Thread { at, value }));
                        continue;
                    }
                    "--force" => {
                        parsed.force = true;
                        continue;
                    }
                    _ => continue,
                }
                parsed.last_flags.push(LastFlag { at, ends_images });
            }
        }
    }
    Some(parsed)
}

/// Codex prints a text and ends, or the conversation lives on another server
/// or on Codex Cloud.
fn leaves_no_target(option: &str) -> bool {
    matches!(
        option,
        "-h" | "--help" | "-V" | "--version" | "--remote" | "--cloud"
    )
}

/// The command of the argv, if it takes a conversation.
pub(crate) fn command(argv: &[OsString]) -> Option<Command> {
    parse(argv).map(|parsed| parsed.command)
}

/// The conversation that the argv names.
pub(crate) fn target(argv: &[OsString]) -> Target {
    let Some(parsed) = parse(argv) else {
        return Target::None;
    };
    match parsed.command {
        Command::Queue | Command::MigrateRollouts if parsed.threads.is_empty() => {
            return Target::None;
        }
        Command::Queue | Command::MigrateRollouts => {
            return Target::Named(
                parsed
                    .threads
                    .into_iter()
                    .map(|thread| thread.value)
                    .collect(),
            );
        }
        // The first argument is then the prompt.
        Command::Resume | Command::ExecResume | Command::Fork if parsed.last => {
            return Target::Last {
                all_groups: parsed.all_groups,
            };
        }
        Command::Resume | Command::ExecResume if parsed.all && parsed.words.is_empty() => {
            return Target::Last { all_groups: true };
        }
        _ => {}
    }
    parsed.words.first().map_or(Target::None, |at| {
        Target::Named(vec![argv[*at].to_string_lossy().into_owned()])
    })
}

/// Replace `--last` or `--all` with the id.
///
/// The id goes directly after the command. At the place of the option, an
/// `-i FILE` before it takes the id as one more file.
pub(crate) fn last_to_id(argv: &[OsString], id: &str) -> Vec<OsString> {
    let Some(parsed) = parse(argv) else {
        return argv.to_vec();
    };
    let removed = |at: usize| parsed.last_flags.iter().find(|flag| flag.at == at);
    let mut result = Vec::with_capacity(argv.len() + 1);
    for (at, arg) in argv.iter().enumerate() {
        if let Some(flag) = removed(at) {
            // The option also ended the files of an `-i`. With an id, codex
            // ignores `--all`, so it takes that place in front of a prompt.
            let next = (at + 1..argv.len()).find(|next| removed(*next).is_none());
            if flag.ends_images && next.is_some_and(|next| is_word(&argv[next].to_string_lossy())) {
                result.push(OsString::from("--all"));
            }
            continue;
        }
        result.push(arg.clone());
        if at == parsed.command_at {
            result.push(OsString::from(id));
        }
    }
    result
}

/// Put the id in the place of the name.
///
/// Codex searches a name again by its own rules and can take another
/// conversation, so it must not get the name. `delete --force` is the
/// exception: codex refuses a name there, and an id turns that refusal into a
/// deletion with no question. `migrate-rollouts` takes no name at all.
pub(crate) fn name_to_id(argv: &[OsString], id: &str) -> Vec<OsString> {
    let mut result = argv.to_vec();
    let Some(parsed) = parse(argv) else {
        return result;
    };
    match parsed.command {
        Command::MigrateRollouts => {}
        Command::Delete if parsed.force => {}
        Command::Queue => {
            for Thread { at, .. } in parsed.threads {
                if argv[at] == "--thread" {
                    result[at + 1] = OsString::from(id);
                } else {
                    result[at] = OsString::from(format!("--thread={id}"));
                }
            }
        }
        _ => {
            if let Some(at) = parsed.words.first() {
                result[*at] = OsString::from(id);
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAST: Target = Target::Last { all_groups: false };
    const LAST_ANY: Target = Target::Last { all_groups: true };

    /// Split at spaces. No argument of a test holds one.
    fn av(line: &str) -> Vec<OsString> {
        line.split_whitespace().map(OsString::from).collect()
    }

    fn named(ids: &[&str]) -> Target {
        Target::Named(ids.iter().map(|id| (*id).to_owned()).collect())
    }

    #[track_caller]
    fn check(line: &str, expected: &Target) {
        assert_eq!(&target(&av(line)), expected, "argv: {line}");
    }

    #[track_caller]
    fn check_id(lines: &[&str]) {
        for line in lines {
            check(line, &named(&["ID"]));
        }
    }

    #[test]
    fn resume_by_id() {
        check_id(&["resume ID", "resume ID prompt", "resume ID --all"]);
    }

    #[test]
    fn exec_resume_by_id() {
        check_id(&[
            "exec resume ID",
            "exec --json resume ID",
            "exec -m x resume ID",
            "exec --profile implementation resume ID --json",
            "exec --profile=implementation resume ID",
        ]);
    }

    #[test]
    fn exec_alias() {
        check_id(&["e resume ID", "e fork ID"]);
    }

    #[test]
    fn options_before_the_id() {
        check_id(&[
            "resume -m x ID",
            "resume -mx ID",
            "resume -c key=value ID",
            "resume --config=key=value ID",
            "resume -a never -C /tmp ID",
            "exec resume --json ID",
            "exec resume -o out.txt ID",
            "exec resume --all ID",
        ]);
    }

    #[test]
    fn root_options_before_the_command() {
        check_id(&["-m x resume ID", "--search -m x exec resume ID"]);
    }

    #[test]
    fn fork_by_id() {
        check_id(&["fork ID", "fork -m x ID prompt"]);
    }

    #[test]
    fn exec_fork_by_id() {
        check_id(&["exec fork ID", "exec --json fork --json ID prompt"]);
    }

    #[test]
    fn queue_thread_in_any_place() {
        check_id(&[
            "queue --thread=ID --message=x",
            "queue --thread ID --message x",
            "queue --message x --thread ID",
            "queue --message=x --thread=ID",
        ]);
        check("queue --message --thread=ID", &Target::None);
    }

    #[test]
    fn archive_by_id() {
        check_id(&["archive ID", "archive -m x ID"]);
    }

    #[test]
    fn unarchive_by_id() {
        check_id(&["unarchive ID"]);
    }

    #[test]
    fn delete_by_id() {
        check_id(&["delete ID", "delete --force ID", "delete ID --force"]);
    }

    #[test]
    fn migrate_rollouts_by_id() {
        check_id(&[
            "migrate-rollouts --thread ID",
            "migrate-rollouts --thread=ID",
            "migrate-rollouts --apply --max-mib-per-second 5 --thread ID",
        ]);
        check(
            "migrate-rollouts --thread A --json --thread=B",
            &named(&["A", "B"]),
        );
    }

    #[test]
    fn names_read_like_ids() {
        for line in [
            "resume my-talk",
            "exec resume my-talk",
            "exec fork my-talk",
            "queue --thread=my-talk",
            "archive my-talk",
            "unarchive my-talk",
            "delete my-talk",
            "fork my-talk",
            "delete --force my-talk",
        ] {
            check(line, &named(&["my-talk"]));
        }
        let argv = [OsString::from("resume"), OsString::from("two words")];
        assert_eq!(target(&argv), named(&["two words"]));
    }

    #[test]
    fn last_of_the_group() {
        for line in [
            "resume --last",
            "exec resume --last",
            "resume --last --all",
            "exec resume --last --all",
        ] {
            check(line, &LAST);
        }
    }

    #[test]
    fn options_before_last() {
        for line in ["resume --json --last", "resume -m x --last"] {
            check(line, &LAST);
        }
    }

    #[test]
    fn last_of_all_groups() {
        for line in [
            "resume --last --all-groups",
            "exec resume --all-groups --last",
            "resume --all",
            "exec resume --all",
        ] {
            check(line, &LAST_ANY);
        }
    }

    #[test]
    fn fork_last() {
        check("fork --last", &LAST);
        check("fork --last --all-groups", &LAST_ANY);
    }

    #[test]
    fn with_last_the_argument_is_the_prompt() {
        check("resume --last prompt", &LAST);
        check("exec resume prompt --last", &LAST);
    }

    #[test]
    fn pickers_name_none() {
        for line in ["resume", "fork", "fork --all"] {
            check(line, &Target::None);
        }
    }

    #[test]
    fn commands_with_no_conversation() {
        for line in [
            "",
            "agents",
            "migrate-rollouts",
            "exec hi",
            "apply ID",
            "cloud apply ID",
            "review resume",
            "exec review resume",
        ] {
            check(line, &Target::None);
        }
    }

    #[test]
    fn a_prompt_can_stand_before_the_command() {
        check_id(&["prompt resume ID", "exec prompt resume ID"]);
    }

    #[test]
    fn after_two_dashes_every_word_is_an_argument() {
        check("resume -- --last", &named(&["--last"]));
        check("delete -- ID", &named(&["ID"]));
        check("-- resume ID", &Target::None);
        check("exec -- resume ID", &Target::None);
    }

    #[test]
    fn unknown_option_takes_no_value() {
        check("resume --new value ID", &named(&["value"]));
        check_id(&["resume --new=value ID", "resume --new ID"]);
    }

    #[test]
    fn an_option_of_codex_0_180_takes_its_value() {
        const EXEC_OPTIONS: &[&str] = &[
            "--web-search",
            "--approvals-reviewer",
            "--service-tier",
            "--env",
            "--reasoning-summary",
            "--verbosity",
            "--effort",
            "--remote-auth-token-env",
        ];
        for (command, options) in [
            ("resume", &["--env"][..]),
            ("fork", &["--env"]),
            ("exec resume", EXEC_OPTIONS),
            ("exec fork", EXEC_OPTIONS),
        ] {
            for option in options {
                check_id(&[
                    &format!("{command} {option} value ID"),
                    &format!("{command} {option}=value ID"),
                    &format!("{command} ID {option} value"),
                ]);
            }
        }
        for option in EXEC_OPTIONS {
            // As a value, the name of a command starts no command.
            check_id(&[
                &format!("exec {option} value resume ID"),
                &format!("exec {option} fork resume ID"),
            ]);
        }
        check_id(&["--env fork resume ID", "--env fork exec resume ID"]);
        check("resume --env value --all", &LAST_ANY);
        check("exec resume --effort high --all", &LAST_ANY);
    }

    #[test]
    fn image_takes_files_up_to_the_next_option() {
        check("resume -i a.png b.png --last", &LAST);
        check("resume -i a.png b.png", &Target::None);
        check("-i a.png resume ID", &Target::None);
        check("exec -i a.png resume ID", &Target::None);
        check_id(&[
            "resume --image=a.png ID",
            "resume -i a.png -- ID",
            "exec resume -i a.png ID",
            "exec fork --image a.png ID",
        ]);
    }

    #[test]
    fn remote_and_cloud_name_none() {
        for line in [
            "--remote host resume ID",
            "resume --remote=host ID",
            "resume ID --remote host",
            "queue --thread=ID --remote host",
            "exec --remote host resume ID",
            "exec resume --remote host ID",
            "exec fork ID --remote host",
            "--cloud resume ID",
            "resume --cloud ID",
            "resume --cloud --last",
            "fork ID --cloud --env value",
            "exec --cloud resume ID",
            "exec resume --cloud ID",
            "exec fork ID --cloud",
        ] {
            check(line, &Target::None);
        }
    }

    #[test]
    fn help_and_version_name_none() {
        for line in [
            "--help resume ID",
            "resume ID -h",
            "resume ID --version",
            "-V resume ID",
            "exec resume ID --help",
        ] {
            check(line, &Target::None);
        }
        check("resume -- --help", &named(&["--help"]));
    }

    #[test]
    fn last_to_id_puts_the_id_after_the_command() {
        for (line, expected) in [
            ("exec resume --last", "exec resume ID"),
            ("resume --all", "resume ID"),
            ("resume --last --all", "resume ID"),
            ("exec resume --last --all-groups hi", "exec resume ID hi"),
            ("resume -m x --last hi", "resume ID -m x hi"),
            ("resume --last -- --last", "resume ID -- --last"),
            (
                "exec --env fork resume --effort high --last hi",
                "exec --env fork resume ID --effort high hi",
            ),
            ("fork -i a.png b.png --last", "fork ID -i a.png b.png"),
            // The prompt does not become a file.
            ("resume -i a.png --last hi", "resume ID -i a.png --all hi"),
            (
                "resume -i a.png --last --all-groups hi",
                "resume ID -i a.png --all hi",
            ),
        ] {
            assert_eq!(last_to_id(&av(line), "ID"), av(expected), "argv: {line}");
        }
    }

    #[test]
    fn name_to_id_keeps_the_other_arguments() {
        assert_eq!(
            name_to_id(&av("-m talk exec resume --json talk talk"), "ID"),
            av("-m talk exec resume --json ID talk")
        );
        for (line, expected) in [
            (
                "queue --thread talk --message talk",
                "queue --thread ID --message talk",
            ),
            (
                "queue --message talk --thread=talk",
                "queue --message talk --thread=ID",
            ),
            (
                "exec resume --effort talk talk",
                "exec resume --effort talk ID",
            ),
            ("archive -m talk talk", "archive -m talk ID"),
            ("unarchive talk", "unarchive ID"),
            ("delete talk", "delete ID"),
            ("delete -- talk", "delete -- ID"),
        ] {
            assert_eq!(name_to_id(&av(line), "ID"), av(expected), "argv: {line}");
        }
    }

    #[test]
    fn name_to_id_never_forces_a_deletion() {
        for line in ["delete --force talk", "delete talk --force"] {
            assert_eq!(name_to_id(&av(line), "ID"), av(line));
        }
    }

    #[test]
    fn only_turn_commands_start_a_turn() {
        for line in ["resume ID", "fork ID", "exec resume ID", "exec fork ID"] {
            assert!(command(&av(line)).is_some_and(Command::starts_turn));
        }
        for line in ["queue --thread=ID", "archive ID", "delete ID"] {
            assert!(!command(&av(line)).is_some_and(Command::starts_turn));
        }
        assert_eq!(command(&av("exec hi")), None);
    }
}
