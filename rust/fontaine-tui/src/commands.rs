//! The built-in slash commands: one table that both the parser and the `/` menu read, so a
//! command cannot be runnable without being listed, or listed without being runnable.

use fontaine_sdk::core::duration::{compact_interval, unit_seconds};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Exit,
    AddDir(String),
    Denied,
    Agents,
    /// `/afk report [all]` or `/afk review`; the bare form and `off` only explain that the mode
    /// carousel replaced them.
    Afk(String),
    /// `/todos`: shows or hides the expanded task list.
    Todos,
    /// `/transcript`: shows or hides the full transcript view.
    Transcript,
    /// `/btw <question>`: a side question answered without entering the conversation.
    Btw(String),
    /// `/cost` (`/usage`): the session's token usage and spend by source; takes no argument.
    Cost,
    /// `/recap`: a report of the session from the ledger; takes no argument.
    Recap,
    /// `/clear` (`/reset`, `/new`); a name for the old conversation is refused.
    Clear(String),
    /// `/compact [focus]`.
    Compact(String),
    /// `/config` (`/settings`): the settings panel.
    Config,
    /// `/context [all]`.
    Context(String),
    OutputStyle(String),
    Model(String),
    /// `/effort [level]`: shows or sets the reasoning effort for this session.
    Effort(String),
    GuardianModel(String),
    /// `/bug [<description> | <draft id> | discard <draft id>]`: file a Fontaine bug report after a preview.
    Bug(String),
    /// `/guardian-disable`: turn the guardian and the permission floor off for this session.
    GuardianDisable,
    /// `/guardian-enable`: turn the guardian and the permission floor back on.
    GuardianEnable,
    /// `/remote off | status | ticket [--ttl <dur>] | devices | revoke <selector>`,
    /// `/remote-control-session [--ttl <dur>]` and `/remote-control-project [--ttl <dur>] | off`:
    /// remote control of this session. The `Err` is the usage or parse error to show.
    Remote(Result<crate::remote::RemoteCommand, String>),
    /// `/auto-mode-setup`: collect this project's environment facts for the guardian.
    AutoModeSetup,
    /// `/accounts [account]`.
    Accounts(String),
    /// `/roles [role]`.
    Roles(String),
    /// `/login [account]`.
    Login(String),
    /// `/logout [account]`.
    Logout(String),
    Help,
    Status,
    /// `/theme [name]`.
    Theme(String),
    Permissions,
    /// `/mcp [argument]`; only the empty form does anything.
    Mcp(String),
    Hooks,
    /// `/skills`, or `/skills trust <skill>|<plugin>|<plugin>:*`.
    Skills(String),
    /// `/plugins`: the installed plugins and their components.
    Plugins,
    /// `/plugin`, or `/plugin install|uninstall|update|enable|disable|marketplace ...`; the bare
    /// form lists.
    Plugin(String),
    /// `/reload-plugins`: applies plugin and skill changes to the running session.
    ReloadPlugins,
    /// `/loop [interval] <prompt>`, `/loop list` or `/loop stop [id]`.
    Loop(String),
    /// `/goal <condition>`, `/goal` or `/goal clear`.
    Goal(String),
    /// `/copy [n]`.
    Copy(String),
    /// `/init`: has the agent write or improve the project instruction file; takes no argument.
    Init(String),
    /// `/memory [n]`: lists the instruction files, or opens the `n`th in the editor.
    Memory(String),
    /// `/resume [name-or-id]`: switches to another session, or opens the picker.
    Resume(String),
    /// `/branch [name]` (`/fork`): carries on in a copy of this session.
    Branch(String),
    /// `/rewind` (`/checkpoint`): the checkpoint picker; takes no argument.
    Rewind(String),
    /// `/rename [name]`.
    Rename(String),
    /// `/export [path]`.
    Export(String),
    /// `/vim`: toggles the input box between emacs and vim editing.
    Vim,
    /// `/keybindings`: the effective keystroke→action table and where to edit it.
    Keybindings,
    /// A name no built-in command has; it may be a skill.
    Other {
        name: String,
        argument: String,
    },
}

/// Whether a command runs while a turn works, or queues like a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MidTurn {
    Yes,
    No,
    /// Only the bare form; any argument queues.
    WhenBare,
}

/// Why a device may not run a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceRefusal {
    /// Never from a device: a security invariant or a host-presence decision.
    HostOnly(&'static str),
    /// About the device's own terminal; a client runs it locally.
    ClientLocal,
    /// Opens a host picker, panel or form a device cannot show yet, or awaits a trust decision;
    /// the issue tracks it.
    NotMirrored { what: &'static str, issue: u32 },
}

impl DeviceRefusal {
    /// The text a device is shown for the refused command `name` (without its slash).
    pub fn render(&self, name: &str) -> String {
        match self {
            DeviceRefusal::HostOnly(reason) => {
                format!("/{name} can only be run at the host terminal: {reason}")
            }
            DeviceRefusal::ClientLocal => {
                format!("/{name} is about the device's own terminal; it does nothing on the host")
            }
            DeviceRefusal::NotMirrored { what, issue } => {
                format!("/{name} {what} (#{issue})")
            }
        }
    }
}

/// Whether a device's command picker lists the built-in: its bare or its argument form is one a
/// device may run.
pub fn device_offered(builtin: &Builtin) -> bool {
    [
        (builtin.command)(String::new()),
        (builtin.command)("x".into()),
    ]
    .iter()
    .any(|command| command.device_refused().is_none())
}

pub struct Builtin {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub hint: Option<&'static str>,
    pub description: &'static str,
    /// Builds the command from the trimmed argument, which commands without one ignore.
    pub command: fn(String) -> Command,
    pub mid_turn: MidTurn,
}

impl Command {
    /// Whether the command acts on or changes the main conversation, which a subagent's view
    /// cannot show: there it is refused instead of run.
    pub fn main_only(&self) -> bool {
        match self {
            Command::Clear(_)
            | Command::Btw(_)
            | Command::Compact(_)
            | Command::Rewind(_)
            | Command::Branch(_)
            | Command::Resume(_)
            | Command::Model(_)
            | Command::Effort(_)
            | Command::Goal(_)
            | Command::Loop(_)
            | Command::Afk(_)
            | Command::Bug(_)
            | Command::Plugin(_)
            | Command::ReloadPlugins
            | Command::Remote(_)
            | Command::Init(_) => true,
            Command::OutputStyle(argument) => !argument.is_empty(),
            _ => false,
        }
    }

    /// The name of the `BUILTINS` row that builds this command, `None` for a name no built-in
    /// has. Exhaustive with no wildcard arm, so a new command fails to compile until it is
    /// given a row; `Remote` answers for its three rows, which share their facts.
    pub fn name(&self) -> Option<&'static str> {
        match self {
            Command::Exit => Some("exit"),
            Command::AddDir(_) => Some("add-dir"),
            Command::Denied => Some("denied"),
            Command::Agents => Some("agents"),
            Command::Afk(_) => Some("afk"),
            Command::Todos => Some("todos"),
            Command::Transcript => Some("transcript"),
            Command::Btw(_) => Some("btw"),
            Command::Cost => Some("cost"),
            Command::Recap => Some("recap"),
            Command::Clear(_) => Some("clear"),
            Command::Compact(_) => Some("compact"),
            Command::Config => Some("config"),
            Command::Context(_) => Some("context"),
            Command::OutputStyle(_) => Some("output-style"),
            Command::Model(_) => Some("model"),
            Command::Effort(_) => Some("effort"),
            Command::GuardianModel(_) => Some("guardian-model"),
            Command::Bug(_) => Some("bug"),
            Command::GuardianDisable => Some("guardian-disable"),
            Command::GuardianEnable => Some("guardian-enable"),
            Command::Remote(_) => Some("remote"),
            Command::AutoModeSetup => Some("auto-mode-setup"),
            Command::Accounts(_) => Some("accounts"),
            Command::Roles(_) => Some("roles"),
            Command::Login(_) => Some("login"),
            Command::Logout(_) => Some("logout"),
            Command::Help => Some("help"),
            Command::Status => Some("status"),
            Command::Theme(_) => Some("theme"),
            Command::Permissions => Some("permissions"),
            Command::Mcp(_) => Some("mcp"),
            Command::Hooks => Some("hooks"),
            Command::Skills(_) => Some("skills"),
            Command::Plugins => Some("plugins"),
            Command::Plugin(_) => Some("plugin"),
            Command::ReloadPlugins => Some("reload-plugins"),
            Command::Loop(_) => Some("loop"),
            Command::Goal(_) => Some("goal"),
            Command::Copy(_) => Some("copy"),
            Command::Init(_) => Some("init"),
            Command::Memory(_) => Some("memory"),
            Command::Resume(_) => Some("resume"),
            Command::Branch(_) => Some("branch"),
            Command::Rewind(_) => Some("rewind"),
            Command::Rename(_) => Some("rename"),
            Command::Export(_) => Some("export"),
            Command::Vim => Some("vim"),
            Command::Keybindings => Some("keybindings"),
            Command::Other { .. } => None,
        }
    }

    fn row(&self) -> Option<&'static Builtin> {
        let name = self.name()?;
        Some(
            BUILTINS
                .iter()
                .find(|b| b.name == name)
                .expect("every named command has a BUILTINS row"),
        )
    }

    /// Why a paired device may not run this command, `None` when it may. Exhaustive with no
    /// wildcard arm, so a new command fails to compile until it is classified. `Other` is a skill
    /// or an unknown name; the surface decides which.
    pub fn device_refused(&self) -> Option<DeviceRefusal> {
        use DeviceRefusal::{ClientLocal, HostOnly, NotMirrored};
        let picker = |what, issue| Some(NotMirrored { what, issue });
        match self {
            Command::GuardianDisable | Command::GuardianEnable => Some(HostOnly(
                "a device never switches the guardian or the permission floor",
            )),
            Command::Remote(_) => Some(HostOnly("a device must not authorize or revoke devices")),
            Command::Afk(_) => Some(HostOnly(
                "its report and review are decisions for whoever is at the host",
            )),
            Command::Exit
            | Command::Vim
            | Command::Keybindings
            | Command::Theme(_)
            | Command::Copy(_)
            | Command::Todos
            | Command::Transcript => Some(ClientLocal),
            Command::Model(_) => picker(
                "opens a picker a device cannot show yet, and its argument form can move the guardian",
                905,
            ),
            Command::GuardianModel(_) => picker(
                "reconfigures the guardian, which waits for an explicit decision about devices",
                905,
            ),
            Command::Resume(_) | Command::Branch(_) | Command::Rewind(_) => picker(
                "switches the session, and how a device follows it is not decided yet",
                905,
            ),
            Command::Agents | Command::Denied => {
                picker("opens a panel a device cannot show yet", 906)
            }
            Command::Mcp(argument) | Command::Memory(argument) if !argument.is_empty() => picker(
                "acts on a row of a host panel a device cannot show yet",
                906,
            ),
            Command::Skills(argument) | Command::Plugin(argument) if !argument.is_empty() => {
                picker("is a form a device cannot show yet", 907)
            }
            Command::Config
            | Command::Accounts(_)
            | Command::Roles(_)
            | Command::Login(_)
            | Command::Logout(_)
            | Command::AutoModeSetup
            | Command::Bug(_)
            | Command::ReloadPlugins => picker("is a form or flow a device cannot show yet", 907),
            Command::AddDir(_) | Command::Export(_) | Command::Loop(_) => {
                picker("waits for a trust decision about devices", 907)
            }
            Command::Btw(_)
            | Command::Cost
            | Command::Recap
            | Command::Clear(_)
            | Command::Compact(_)
            | Command::Context(_)
            | Command::Goal(_)
            | Command::Init(_)
            | Command::Rename(_)
            | Command::Help
            | Command::Status
            | Command::Effort(_)
            | Command::OutputStyle(_)
            | Command::Permissions
            | Command::Hooks
            | Command::Plugins
            | Command::Mcp(_)
            | Command::Skills(_)
            | Command::Plugin(_)
            | Command::Memory(_)
            | Command::Other { .. } => None,
        }
    }

    /// Whether the command runs immediately, even while a turn works: its handler is
    /// synchronous and touches only UI state — never the turn, the conversation or a blocking
    /// wait, and the ledger only through one brief read of its view. `/remote` is the one
    /// handler that also spawns a task, to start the network endpoint; its result returns as a
    /// wake-up input. Every other built-in queues
    /// like a message and executes once the turn ends; `/loop` and unknown names stay refused
    /// mid-turn.
    pub fn runs_mid_turn(&self) -> bool {
        let Some(row) = self.row() else {
            return false;
        };
        match row.mid_turn {
            MidTurn::Yes => true,
            MidTurn::No => false,
            MidTurn::WhenBare => matches!(
                self,
                Command::Skills(argument) | Command::Mcp(argument) | Command::Plugin(argument)
                    if argument.is_empty()
            ),
        }
    }
}

impl Builtin {
    fn answers_to(&self, name: &str) -> bool {
        self.name == name || self.aliases.contains(&name)
    }
}

/// Sorted by name, which is the order the menu shows.
pub const BUILTINS: &[Builtin] = &[
    Builtin {
        name: "accounts",
        aliases: &[],
        hint: Some("[account]"),
        description: "manage accounts: edit, rename, test, add, log in and out",
        command: Command::Accounts,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "add-dir",
        aliases: &[],
        hint: Some("<path>"),
        description: "add a workspace root",
        command: Command::AddDir,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "afk",
        aliases: &[],
        hint: Some("report [all] | review"),
        description: "the AFK report and the review after a stop",
        command: Command::Afk,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "agents",
        aliases: &["tasks"],
        hint: None,
        description: "the agents panel",
        command: |_| Command::Agents,
        mid_turn: MidTurn::Yes,
    },
    Builtin {
        name: "auto-mode-setup",
        aliases: &[],
        hint: None,
        description: "teach auto mode about this project's environment",
        command: |_| Command::AutoModeSetup,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "branch",
        aliases: &["fork"],
        hint: Some("[name]"),
        description: "carry on in a copy of this session",
        command: Command::Branch,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "btw",
        aliases: &[],
        hint: Some("<question>"),
        description: "ask a side question without adding to the context",
        command: Command::Btw,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "bug",
        aliases: &[],
        hint: Some("[<description> | <draft id> | discard <draft id>]"),
        description: "file a Fontaine bug report after previewing what is sent",
        command: Command::Bug,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "clear",
        aliases: &["reset", "new"],
        hint: None,
        description: "start over with an empty context",
        command: Command::Clear,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "compact",
        aliases: &[],
        hint: Some("[focus]"),
        description: "summarize the conversation to free context",
        command: Command::Compact,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "config",
        aliases: &["settings"],
        hint: None,
        description: "browse the settings and change a few preferences",
        command: |_| Command::Config,
        mid_turn: MidTurn::Yes,
    },
    Builtin {
        name: "context",
        aliases: &[],
        hint: Some("[all]"),
        description: "show what fills the context window",
        command: Command::Context,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "copy",
        aliases: &[],
        hint: Some("[n]"),
        description: "copy the latest assistant reply to the clipboard",
        command: Command::Copy,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "cost",
        aliases: &["usage"],
        hint: None,
        description: "show this session's token usage and cost, by source",
        command: |_| Command::Cost,
        mid_turn: MidTurn::Yes,
    },
    Builtin {
        name: "denied",
        aliases: &[],
        hint: None,
        description: "calls the guardian denied",
        command: |_| Command::Denied,
        mid_turn: MidTurn::Yes,
    },
    Builtin {
        name: "effort",
        aliases: &[],
        hint: Some("[off|low|medium|high|max|unset]"),
        description: "show or set the reasoning effort for this session",
        command: Command::Effort,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "exit",
        aliases: &["quit"],
        hint: None,
        description: "leave Fontaine",
        command: |_| Command::Exit,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "export",
        aliases: &[],
        hint: Some("[path]"),
        description: "write the conversation to a Markdown file, or a folder with subagent transcripts",
        command: Command::Export,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "goal",
        aliases: &[],
        hint: Some("[<condition> | clear]"),
        description: "keep working until a condition is met",
        command: Command::Goal,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "guardian-disable",
        aliases: &[],
        hint: None,
        description: "turn the guardian off for this session (escape hatch)",
        command: |_| Command::GuardianDisable,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "guardian-enable",
        aliases: &[],
        hint: None,
        description: "turn the guardian back on",
        command: |_| Command::GuardianEnable,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "guardian-model",
        aliases: &[],
        hint: Some("[account/model]"),
        description: "choose the guardian model",
        command: Command::GuardianModel,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "help",
        aliases: &[],
        hint: None,
        description: "list the commands and skills",
        command: |_| Command::Help,
        mid_turn: MidTurn::Yes,
    },
    Builtin {
        name: "hooks",
        aliases: &[],
        hint: None,
        description: "the configured hooks",
        command: |_| Command::Hooks,
        mid_turn: MidTurn::Yes,
    },
    Builtin {
        name: "init",
        aliases: &[],
        hint: None,
        description: "write or improve the project's instruction file",
        command: Command::Init,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "keybindings",
        aliases: &[],
        hint: None,
        description: "the effective keybindings and where to change them",
        command: |_| Command::Keybindings,
        mid_turn: MidTurn::Yes,
    },
    Builtin {
        name: "login",
        aliases: &[],
        hint: Some("[account]"),
        description: "log in to an account (opens /accounts)",
        command: Command::Login,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "logout",
        aliases: &[],
        hint: Some("[account]"),
        description: "log out of an account (opens /accounts)",
        command: Command::Logout,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "loop",
        aliases: &[],
        hint: Some("[interval] <prompt> | list | stop [id]"),
        description: "run a prompt again and again while the session is idle",
        command: Command::Loop,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "mcp",
        aliases: &[],
        hint: Some("[reconnect <name|all>]"),
        description: "the MCP servers and their state, or restart one",
        command: Command::Mcp,
        mid_turn: MidTurn::WhenBare,
    },
    Builtin {
        name: "memory",
        aliases: &[],
        hint: Some("[n]"),
        description: "list the instruction files, or open one in your editor",
        command: Command::Memory,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "model",
        aliases: &[],
        hint: Some("[account/model|name|role]"),
        description: "choose the model",
        command: Command::Model,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "output-style",
        aliases: &[],
        hint: Some("[name|none]"),
        description: "show or change the output style",
        command: Command::OutputStyle,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "permissions",
        aliases: &[],
        hint: None,
        description: "the permission mode and rules in force",
        command: |_| Command::Permissions,
        mid_turn: MidTurn::Yes,
    },
    Builtin {
        name: "plugin",
        aliases: &[],
        hint: Some("install|uninstall|update|enable|disable|marketplace ..."),
        description: "manage plugins and marketplaces, or list them with no argument",
        command: Command::Plugin,
        mid_turn: MidTurn::WhenBare,
    },
    Builtin {
        name: "plugins",
        aliases: &[],
        hint: None,
        description: "the installed plugins",
        command: |_| Command::Plugins,
        mid_turn: MidTurn::Yes,
    },
    Builtin {
        name: "recap",
        aliases: &[],
        hint: None,
        description: "what this session has done so far, from the ledger",
        command: |_| Command::Recap,
        mid_turn: MidTurn::Yes,
    },
    Builtin {
        name: "reload-plugins",
        aliases: &[],
        hint: None,
        description: "apply plugin and skill changes to this session",
        command: |_| Command::ReloadPlugins,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "remote",
        aliases: &[],
        hint: Some(
            "off | status | ticket [--ttl <dur>] | devices | revoke <label|id-prefix|node-prefix>",
        ),
        description: "manage remote control: its bindings, tickets and attached devices",
        command: |argument| Command::Remote(crate::remote::parse_remote_command(&argument)),
        mid_turn: MidTurn::Yes,
    },
    Builtin {
        name: "remote-control-project",
        aliases: &[],
        hint: Some("[--ttl <duration>] | off"),
        description: "bind the Android app to this project: every session here turns remote control on by itself",
        command: |argument| Command::Remote(crate::remote::parse_project_command(&argument)),
        mid_turn: MidTurn::Yes,
    },
    Builtin {
        name: "remote-control-session",
        aliases: &[],
        hint: Some("[--ttl <duration>]"),
        description: "turn remote control on for this session and show a QR code the Android app can scan",
        command: |argument| Command::Remote(crate::remote::parse_session_command(&argument)),
        mid_turn: MidTurn::Yes,
    },
    Builtin {
        name: "rename",
        aliases: &[],
        hint: Some("[name]"),
        description: "name this session, or derive a name from the first message",
        command: Command::Rename,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "resume",
        aliases: &[],
        hint: Some("[name-or-id]"),
        description: "switch to another session of this directory",
        command: Command::Resume,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "rewind",
        aliases: &["checkpoint"],
        hint: None,
        description: "restore the code, the conversation or both to an earlier prompt",
        command: Command::Rewind,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "roles",
        aliases: &[],
        hint: Some("[role]"),
        description: "edit the model roles: add, rename, delete, reorder entries",
        command: Command::Roles,
        mid_turn: MidTurn::No,
    },
    Builtin {
        name: "skills",
        aliases: &[],
        hint: Some("[trust <skill>|<plugin>|<plugin>:*]"),
        description: "the loaded skills, or trust their allowed-tools",
        command: Command::Skills,
        mid_turn: MidTurn::WhenBare,
    },
    Builtin {
        name: "status",
        aliases: &[],
        hint: None,
        description: "version, session, model, mode and guardian",
        command: |_| Command::Status,
        mid_turn: MidTurn::Yes,
    },
    Builtin {
        name: "theme",
        aliases: &[],
        hint: Some("[<name>]"),
        description: "choose the colour theme",
        command: Command::Theme,
        mid_turn: MidTurn::Yes,
    },
    Builtin {
        name: "todos",
        aliases: &[],
        hint: None,
        description: "expand or collapse the task list",
        command: |_| Command::Todos,
        mid_turn: MidTurn::Yes,
    },
    Builtin {
        name: "transcript",
        aliases: &[],
        hint: None,
        description: "show or hide the full transcript view",
        command: |_| Command::Transcript,
        mid_turn: MidTurn::Yes,
    },
    Builtin {
        name: "vim",
        aliases: &[],
        hint: None,
        description: "toggle vim input mode (also: [tui] editor_mode)",
        command: |_| Command::Vim,
        mid_turn: MidTurn::Yes,
    },
];

/// Whether a built-in command answers to `name`.
pub fn is_builtin(name: &str) -> bool {
    BUILTINS.iter().any(|b| b.answers_to(name))
}

/// Reads a slash command from a submitted message; `None` when it is an ordinary message.
pub fn parse_command(text: &str) -> Option<Command> {
    let text = text.trim();
    let rest = text.strip_prefix('/')?;
    let (name, argument) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let argument = argument.trim().to_string();
    Some(match BUILTINS.iter().find(|b| b.answers_to(name)) {
        Some(builtin) => (builtin.command)(argument),
        None => Command::Other {
            name: name.to_string(),
            argument,
        },
    })
}

/// One line of the `/` menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuEntry {
    pub name: String,
    pub hint: Option<String>,
    pub description: String,
    /// Other names the command answers to; always empty for skills.
    pub aliases: Vec<String>,
}

/// The built-in commands, as the `/` menu lists them. Aliases get no row of their own.
pub fn builtin_menu() -> Vec<MenuEntry> {
    BUILTINS
        .iter()
        .map(|b| MenuEntry {
            name: b.name.to_string(),
            hint: b.hint.map(str::to_string),
            description: b.description.to_string(),
            aliases: b.aliases.iter().map(|a| a.to_string()).collect(),
        })
        .collect()
}

impl MenuEntry {
    /// Whether the command cannot run bare: its hint opens with `<`, as skills' verbatim
    /// argument hints do too.
    pub fn requires_argument(&self) -> bool {
        self.hint.as_deref().is_some_and(|h| h.starts_with('<'))
    }

    /// The names the entry answers to, lowercased.
    fn names(&self) -> impl Iterator<Item = String> + '_ {
        std::iter::once(&self.name)
            .chain(&self.aliases)
            .map(|n| n.to_lowercase())
    }

    /// The alias that made the entry match `typed`, when its own name did not.
    pub fn matched_alias(&self, typed: &str) -> Option<&str> {
        let typed = typed.to_lowercase();
        let name = self.name.to_lowercase();
        if name.starts_with(&typed) {
            return None;
        }
        // A name that merely contains the text loses to an alias that starts with it, as in
        // match_menu's ranking.
        let alias_prefix = self
            .aliases
            .iter()
            .any(|a| a.to_lowercase().starts_with(&typed));
        if name.contains(&typed) && !alias_prefix {
            return None;
        }
        let by = |hit: fn(&str, &str) -> bool| {
            self.aliases
                .iter()
                .find(|a| hit(&a.to_lowercase(), &typed))
                .map(String::as_str)
        };
        by(|a, t| a.starts_with(t)).or_else(|| by(|a, t| a.contains(t)))
    }
}

/// The entries `typed` (the text after the `/`) could be: names or aliases starting with it,
/// an exact one first, then those merely containing it. Case-insensitive; the menu's order
/// otherwise.
pub fn match_menu<'a>(menu: &'a [MenuEntry], typed: &str) -> Vec<&'a MenuEntry> {
    let typed = typed.to_lowercase();
    let mut exact = Vec::new();
    let mut prefix = Vec::new();
    let mut contains = Vec::new();
    for entry in menu {
        let names: Vec<String> = entry.names().collect();
        if names.contains(&typed) {
            exact.push(entry);
        } else if names.iter().any(|n| n.starts_with(&typed)) {
            prefix.push(entry);
        } else if names.iter().any(|n| n.contains(&typed)) {
            contains.push(entry);
        }
    }
    exact.extend(prefix);
    exact.extend(contains);
    exact
}

/// The longest prefix every name shares, ignoring case and spelled as in the first name.
pub fn common_prefix(names: &[&str]) -> String {
    let Some((first, rest)) = names.split_first() else {
        return String::new();
    };
    let mut len = first.chars().count();
    for name in rest {
        let shared = first
            .chars()
            .zip(name.chars())
            .take_while(|(a, b)| a.to_lowercase().eq(b.to_lowercase()))
            .count();
        len = len.min(shared);
    }
    first.chars().take(len).collect()
}

/// What `/loop` was asked to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoopRequest {
    List,
    /// Cancel the task with this id, or every task and the loop when none is given.
    Stop(Option<String>),
    /// Run `prompt` on a wall-clock aligned cadence, starting with one iteration now.
    Every(Interval),
    /// Run `prompt` now and let the model pace the later iterations with `schedule_wakeup`.
    SelfPaced(String),
}

/// A cadence `/loop` can schedule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interval {
    pub prompt: String,
    /// The cron expression of the cadence chosen.
    pub cron: String,
    /// The interval as the user wrote it, when it had to be rounded to an even cadence.
    pub rounded_from: Option<String>,
}

/// Minutes between runs that divide an hour and read cleanly.
const MINUTE_STEPS: [u64; 7] = [1, 2, 5, 10, 15, 20, 30];
/// Hours between runs that divide a day.
const HOUR_STEPS: [u64; 7] = [1, 2, 3, 4, 6, 8, 12];
const MINUTES_PER_DAY: u64 = 24 * 60;
const MAX_DAYS: u64 = 31;

/// The cadences `/loop` accepts, in minutes: minute steps that divide an hour, whole hours that
/// divide a day, and 1-31 days.
fn cadences() -> Vec<u64> {
    let hours = HOUR_STEPS.iter().map(|h| h * 60);
    let days = (1..=MAX_DAYS).map(|d| d * MINUTES_PER_DAY);
    let mut all: Vec<u64> = MINUTE_STEPS.into_iter().chain(hours).chain(days).collect();
    all.sort_unstable();
    all
}

/// The accepted cadence nearest to `minutes`; the shorter one when two are equally near.
fn nearest_cadence(minutes: u64) -> u64 {
    cadences()
        .into_iter()
        .min_by_key(|c| (c.abs_diff(minutes), *c))
        .expect("the cadence table is not empty")
}

fn cadence_cron(minutes: u64) -> String {
    if minutes < 60 {
        match minutes {
            1 => "* * * * *".to_string(),
            n => format!("*/{n} * * * *"),
        }
    } else if minutes < MINUTES_PER_DAY {
        match minutes / 60 {
            1 => "0 * * * *".to_string(),
            n => format!("0 */{n} * * *"),
        }
    } else {
        match minutes / MINUTES_PER_DAY {
            1 => "0 0 * * *".to_string(),
            n => format!("0 0 */{n} * *"),
        }
    }
}

/// A trailing `every 2 hours` or `every hour`: the text before it and the interval.
fn trailing_interval(text: &str) -> Option<(&str, u64, u64, String)> {
    fn last(t: &str) -> Option<(&str, &str)> {
        let t = t.trim_end();
        match t.rsplit_once(char::is_whitespace) {
            Some((rest, word)) => Some((rest.trim_end(), word)),
            None => (!t.is_empty()).then_some(("", t)),
        }
    }
    let (rest, unit_word) = last(text)?;
    let seconds = unit_seconds(unit_word)?;
    let (before, word) = last(rest)?;
    if word.eq_ignore_ascii_case("every") {
        return Some((before, 1, seconds, format!("every {unit_word}")));
    }
    let count: u64 = word.parse().ok()?;
    let (before, every) = last(before)?;
    every
        .eq_ignore_ascii_case("every")
        .then(|| (before, count, seconds, format!("every {count} {unit_word}")))
}

fn interval(
    prompt: &str,
    count: u64,
    seconds: u64,
    written: String,
) -> Result<LoopRequest, String> {
    if prompt.trim().is_empty() {
        return Err("/loop needs a prompt to run, such as `/loop 5m check the build`".to_string());
    }
    if count == 0 {
        return Err(format!(
            "the interval `{written}` for /loop must be at least 1"
        ));
    }
    let minutes = count
        .saturating_mul(seconds)
        .div_ceil(60)
        .min(MAX_DAYS * MINUTES_PER_DAY);
    let chosen = nearest_cadence(minutes);
    let exact = count.saturating_mul(seconds) == chosen * 60;
    Ok(LoopRequest::Every(Interval {
        prompt: prompt.trim().to_string(),
        cron: cadence_cron(chosen),
        rounded_from: (!exact).then_some(written),
    }))
}

/// What `/afk` is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfkRequest {
    Report { all: bool },
    Review,
}

/// Reads the argument of `/afk`.
pub fn parse_afk(argument: &str) -> Result<AfkRequest, String> {
    let mut words = argument.split_whitespace();
    let request = match (words.next(), words.next(), words.next()) {
        (Some("review"), None, _) => AfkRequest::Review,
        (Some("report"), None, _) => AfkRequest::Report { all: false },
        (Some("report"), Some("all"), None) => AfkRequest::Report { all: true },
        _ => {
            return Err(
                "/afk no longer toggles AFK: Shift+Tab cycles into and out of it; usage: /afk report [all], /afk review"
                    .to_string(),
            );
        }
    };
    Ok(request)
}

/// Reads the argument of `/loop`.
pub fn parse_loop(argument: &str) -> Result<LoopRequest, String> {
    let argument = argument.trim();
    if argument.is_empty() {
        return Err(
            "usage: /loop [interval] <prompt>, /loop list, /loop stop [id]; for example `/loop 5m check the build`"
                .to_string(),
        );
    }
    if argument == "list" {
        return Ok(LoopRequest::List);
    }
    let mut words = argument.split_whitespace();
    if words.next() == Some("stop") {
        let id = words.next();
        if words.next().is_none() {
            return Ok(LoopRequest::Stop(id.map(str::to_string)));
        }
    }
    let (first, rest) = argument
        .split_once(char::is_whitespace)
        .unwrap_or((argument, ""));
    if let Some((count, seconds, written)) = compact_interval(first) {
        return interval(rest, count, seconds, written);
    }
    if let Some((before, count, seconds, written)) = trailing_interval(argument) {
        return interval(before, count, seconds, written);
    }
    Ok(LoopRequest::SelfPaced(argument.to_string()))
}

/// Which reply `/copy` is asked for: 1 is the latest.
pub fn reply_number(argument: &str) -> Result<usize, String> {
    if argument.is_empty() {
        return Ok(1);
    }
    match argument.parse::<usize>() {
        Ok(n) if n > 0 => Ok(n),
        _ => Err(format!(
            "/copy takes a positive number, such as `/copy 2`, not `{argument}`"
        )),
    }
}

/// `/copy`: puts the `n`th latest assistant reply on the clipboard. Both the host and an
/// attached device run it; the message is the notice on success and the error text otherwise.
pub fn copy_reply(
    argument: &str,
    transcript: &crate::transcript::Transcript,
    clipboard: impl FnOnce(&str) -> std::io::Result<()>,
) -> Result<String, String> {
    let n = reply_number(argument)?;
    let Some(reply) = transcript.assistant_reply(n) else {
        return Err(format!("there is no assistant reply number {n} to copy"));
    };
    match clipboard(reply) {
        Ok(()) => Ok(format!(
            "copied reply {n} ({} characters) to the clipboard",
            fontaine_sdk::tools::display::compact_count(reply.chars().count() as u64)
        )),
        Err(e) => Err(format!(
            "could not copy to the clipboard: {}",
            fontaine_sdk::tools::error_chain::chain(&e)
        )),
    }
}

/// What `/mcp` is asked to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpRequest {
    List,
    Reconnect(fontaine_sdk::core::agent::ReconnectTarget),
}

pub fn parse_mcp(argument: &str) -> Result<McpRequest, String> {
    let usage = || {
        format!(
            "/mcp takes nothing or `reconnect <name|all>`, not `{argument}`: it lists the servers, or restarts one that dropped or failed"
        )
    };
    let mut words = argument.split_whitespace();
    match (words.next(), words.next(), words.next()) {
        (None, ..) => Ok(McpRequest::List),
        (Some("reconnect"), Some("all"), None) => Ok(McpRequest::Reconnect(
            fontaine_sdk::core::agent::ReconnectTarget::AllFailed,
        )),
        (Some("reconnect"), Some(name), None) => Ok(McpRequest::Reconnect(
            fontaine_sdk::core::agent::ReconnectTarget::One(name.to_string()),
        )),
        _ => Err(usage()),
    }
}

/// Which instruction file `/memory` is asked to open: none for the bare list, otherwise the
/// 1-based number the list shows.
pub fn memory_number(argument: &str) -> Result<Option<usize>, String> {
    if argument.is_empty() {
        return Ok(None);
    }
    match argument.parse::<usize>() {
        Ok(n) if n > 0 => Ok(Some(n)),
        _ => Err(format!(
            "/memory takes a number from the list, such as `/memory 2`, not `{argument}`"
        )),
    }
}

/// Whether `/context` is asked for the per-item breakdown.
pub fn context_all(argument: &str) -> Result<bool, String> {
    match argument {
        "" => Ok(false),
        "all" => Ok(true),
        _ => Err(format!(
            "/context takes no argument or `all`, not `{argument}`"
        )),
    }
}

/// The menu rows for user-invocable skills (name, hint, description), and the names of those
/// left out because a built-in command answers to them.
pub fn skill_menu(skills: Vec<(String, Option<String>, String)>) -> (Vec<MenuEntry>, Vec<String>) {
    let mut rows = Vec::new();
    let mut hidden = Vec::new();
    for (name, hint, description) in skills {
        if is_builtin(&name) {
            hidden.push(name);
        } else {
            rows.push(MenuEntry {
                name,
                hint,
                description,
                aliases: Vec::new(),
            });
        }
    }
    (rows, hidden)
}

/// What a device is told about the menu-checked skill rows: name and hint, no description.
pub(crate) fn skill_summaries(rows: &[MenuEntry]) -> Vec<crate::remote::SkillSummary> {
    rows.iter()
        .map(|row| crate::remote::SkillSummary {
            name: row.name.clone(),
            hint: row.hint.clone().unwrap_or_default(),
        })
        .collect()
}

/// The menu rows for MCP prompts (name, hint, description), and the names of those left out
/// because a built-in command or a skill answers to them. `skills` is the menu-checked skill
/// list, so a prompt never shadows a skill row.
pub fn prompt_menu(
    prompts: Vec<(String, Option<String>, String)>,
    skills: &[(String, Option<String>, String)],
) -> (Vec<MenuEntry>, Vec<String>) {
    let mut rows = Vec::new();
    let mut hidden = Vec::new();
    for (name, hint, description) in prompts {
        if is_builtin(&name) || skills.iter().any(|(skill, _, _)| *skill == name) {
            hidden.push(name);
        } else {
            rows.push(MenuEntry {
                name,
                hint,
                description,
                aliases: Vec::new(),
            });
        }
    }
    (rows, hidden)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_parse() {
        assert_eq!(parse_command("hello"), None);
        assert_eq!(parse_command("/exit"), Some(Command::Exit));
        assert_eq!(parse_command("/quit"), Some(Command::Exit));
        assert_eq!(
            parse_command("/add-dir  /tmp/x "),
            Some(Command::AddDir("/tmp/x".into()))
        );
        assert_eq!(
            parse_command("/nope  with args "),
            Some(Command::Other {
                name: "nope".into(),
                argument: "with args".into()
            })
        );
        assert_eq!(parse_command("/agents"), Some(Command::Agents));
        assert_eq!(parse_command("/tasks"), Some(Command::Agents));
        assert_eq!(parse_command("/todos"), Some(Command::Todos));
        assert_eq!(parse_command("/transcript"), Some(Command::Transcript));
        assert_eq!(
            parse_command("/output-style terse"),
            Some(Command::OutputStyle("terse".into()))
        );
        assert_eq!(parse_command("/denied"), Some(Command::Denied));
        assert_eq!(parse_command("/denied foo"), Some(Command::Denied));
        assert_eq!(
            parse_command("/model  work/claude-sonnet-4-6 "),
            Some(Command::Model("work/claude-sonnet-4-6".into()))
        );
        assert_eq!(parse_command("/model"), Some(Command::Model(String::new())));
        assert_eq!(
            parse_command("/effort  high "),
            Some(Command::Effort("high".into()))
        );
        assert_eq!(
            parse_command("/effort"),
            Some(Command::Effort(String::new()))
        );
        assert_eq!(
            parse_command("/guardian-model a/b"),
            Some(Command::GuardianModel("a/b".into()))
        );
        assert_eq!(
            parse_command("/guardian-disable"),
            Some(Command::GuardianDisable)
        );
        assert_eq!(
            parse_command("/guardian-enable"),
            Some(Command::GuardianEnable)
        );
        assert_eq!(
            parse_command("/auto-mode-setup"),
            Some(Command::AutoModeSetup)
        );
        assert_eq!(
            parse_command("/login go"),
            Some(Command::Login("go".into()))
        );
        assert_eq!(parse_command("/login"), Some(Command::Login(String::new())));
        assert_eq!(
            parse_command("/accounts work"),
            Some(Command::Accounts("work".into()))
        );
        assert_eq!(
            parse_command("/accounts"),
            Some(Command::Accounts(String::new()))
        );
        assert_eq!(
            parse_command("/roles coding"),
            Some(Command::Roles("coding".into()))
        );
        assert_eq!(parse_command("/roles"), Some(Command::Roles(String::new())));
        assert_eq!(
            parse_command("/logout work"),
            Some(Command::Logout("work".into()))
        );
        assert_eq!(
            parse_command("/logout"),
            Some(Command::Logout(String::new()))
        );
        assert_eq!(parse_command("/help"), Some(Command::Help));
        assert_eq!(parse_command("/status"), Some(Command::Status));
        assert_eq!(parse_command("/permissions"), Some(Command::Permissions));
        assert_eq!(parse_command("/hooks"), Some(Command::Hooks));
        assert_eq!(
            parse_command("/skills"),
            Some(Command::Skills(String::new()))
        );
        assert_eq!(
            parse_command("/skills trust p:pr"),
            Some(Command::Skills("trust p:pr".into()))
        );
        assert_eq!(parse_command("/mcp x"), Some(Command::Mcp("x".into())));
        assert_eq!(parse_command("/mcp"), Some(Command::Mcp(String::new())));
        assert_eq!(parse_command("/copy 2"), Some(Command::Copy("2".into())));
        assert!(matches!(
            parse_command("/expand 3"),
            Some(Command::Other { name, .. }) if name == "expand"
        ));
        assert_eq!(
            parse_command("/loop 5m check the build"),
            Some(Command::Loop("5m check the build".into()))
        );
        assert_eq!(parse_command("/loop"), Some(Command::Loop(String::new())));
        assert_eq!(
            parse_command("/goal  all tests pass "),
            Some(Command::Goal("all tests pass".into()))
        );
        assert_eq!(parse_command("/goal"), Some(Command::Goal(String::new())));
        assert_eq!(parse_command("/theme"), Some(Command::Theme(String::new())));
        assert_eq!(
            parse_command("/theme  dark-ansi "),
            Some(Command::Theme("dark-ansi".into()))
        );
        for name in ["clear", "reset", "new"] {
            assert_eq!(
                parse_command(&format!("/{name}")),
                Some(Command::Clear(String::new()))
            );
        }
        for name in ["config", "settings"] {
            assert_eq!(parse_command(&format!("/{name}")), Some(Command::Config));
        }
        assert!(builtin_menu().iter().any(|e| e.name == "config"));
        assert_eq!(
            parse_command("/clear old work"),
            Some(Command::Clear("old work".into()))
        );
        assert_eq!(
            parse_command("/compact keep the API notes"),
            Some(Command::Compact("keep the API notes".into()))
        );
        assert_eq!(
            parse_command("/compact"),
            Some(Command::Compact(String::new()))
        );
        assert_eq!(
            parse_command("/context all"),
            Some(Command::Context("all".into()))
        );
        assert_eq!(parse_command("/vim"), Some(Command::Vim));
        assert_eq!(parse_command("/keybindings"), Some(Command::Keybindings));
    }

    #[test]
    fn bug_parses_is_main_only_and_queues_mid_turn() {
        assert_eq!(
            parse_command("/bug it broke"),
            Some(Command::Bug("it broke".into()))
        );
        assert_eq!(parse_command("/bug"), Some(Command::Bug(String::new())));
        let command = parse_command("/bug").unwrap();
        assert!(command.main_only());
        assert!(!command.runs_mid_turn());
    }

    #[test]
    fn btw_and_recap_parse_with_their_argument() {
        assert_eq!(
            parse_command("/btw  why is it slow? "),
            Some(Command::Btw("why is it slow?".into()))
        );
        assert_eq!(parse_command("/btw"), Some(Command::Btw(String::new())));
        assert_eq!(parse_command("/recap"), Some(Command::Recap));
        assert_eq!(parse_command("/recap foo"), Some(Command::Recap));
        assert!(Command::Btw("x".into()).main_only());
        assert!(!Command::Recap.main_only());
        assert_eq!(parse_command("/cost"), Some(Command::Cost));
        assert_eq!(parse_command("/usage"), Some(Command::Cost));
        assert_eq!(parse_command("/usage now"), Some(Command::Cost));
        assert!(!Command::Cost.main_only());
        let menu = builtin_menu();
        let btw = menu.iter().find(|e| e.name == "btw").expect("a btw row");
        assert!(btw.requires_argument());
    }

    #[test]
    fn afk_parses_its_two_forms_and_points_the_old_ones_at_shift_tab() {
        assert_eq!(parse_command("/afk"), Some(Command::Afk(String::new())));
        assert_eq!(parse_afk("review"), Ok(AfkRequest::Review));
        assert_eq!(parse_afk("report"), Ok(AfkRequest::Report { all: false }));
        assert_eq!(
            parse_afk("report all"),
            Ok(AfkRequest::Report { all: true })
        );
        for bad in ["", "off", "on", "report some", "off now", "review all"] {
            let usage = parse_afk(bad).expect_err(bad);
            assert!(usage.contains("Shift+Tab"), "{bad}");
        }
        for text in ["/afk", "/afk off", "/afk report", "/afk review"] {
            let command = parse_command(text).expect("a command");
            assert!(command.main_only(), "{text}");
            assert!(!command.runs_mid_turn(), "{text}");
        }
    }

    #[test]
    fn plugin_commands_parse_are_main_only_and_only_the_bare_list_runs_mid_turn() {
        assert_eq!(
            parse_command("/plugin"),
            Some(Command::Plugin(String::new()))
        );
        assert_eq!(
            parse_command("/plugin install demo@local"),
            Some(Command::Plugin("install demo@local".into()))
        );
        assert_eq!(
            parse_command("/reload-plugins"),
            Some(Command::ReloadPlugins)
        );
        for text in ["/plugin", "/plugin update all", "/reload-plugins"] {
            assert!(parse_command(text).expect(text).main_only(), "{text}");
        }
        assert!(parse_command("/plugin").unwrap().runs_mid_turn());
        for text in [
            "/plugin install demo@local",
            "/plugin uninstall demo",
            "/plugin enable demo",
            "/plugin marketplace add madesroches/dev-skills",
            "/plugin marketplace list",
            "/plugin marketplace update",
            "/plugin marketplace remove dev-skills",
            "/reload-plugins",
        ] {
            assert!(!parse_command(text).expect(text).runs_mid_turn(), "{text}");
        }
        let menu = builtin_menu();
        for name in ["plugin", "reload-plugins"] {
            assert!(menu.iter().any(|e| e.name == name), "{name}");
        }
    }

    #[test]
    fn runs_mid_turn_marks_the_immediate_ui_set_and_nothing_else() {
        for immediate in [
            "/help",
            "/status",
            "/theme dark",
            "/todos",
            "/transcript",
            "/agents",
            "/denied",
            "/permissions",
            "/hooks",
            "/skills",
            "/plugins",
            "/mcp",
            "/config",
            "/recap",
            "/cost",
            "/usage",
            "/vim",
            "/keybindings",
            "/remote status",
            "/remote ticket --ttl 5m",
            "/remote-control-session",
            "/remote-control-session --ttl 5m",
            "/remote-control-project",
            "/remote-control-project off",
        ] {
            let command = parse_command(immediate).expect("a command");
            assert!(command.runs_mid_turn(), "{immediate}");
        }
        for queued in [
            "/compact",
            "/btw why",
            "/model",
            "/model a/b",
            "/copy",
            "/loop 5m check",
            "/clear",
            "/resume",
            "/branch",
            "/rename x",
            "/goal win",
            "/init",
            "/mcp reconnect all",
            "/mcp reconnect github",
            "/mcp nonsense",
            "/add-dir /tmp",
            "/export notes.md",
            "/context",
            "/memory",
            "/login",
            "/rewind",
            "/guardian-disable",
            "/auto-mode-setup",
            "/output-style terse",
            "/nope with args",
        ] {
            let command = parse_command(queued).expect("a command");
            assert!(!command.runs_mid_turn(), "{queued}");
        }
        assert!(
            !Command::Other {
                name: "review".into(),
                argument: String::new(),
            }
            .runs_mid_turn()
        );
    }

    #[test]
    fn mcp_takes_nothing_or_reconnect_with_a_name_or_all() {
        use fontaine_sdk::core::agent::ReconnectTarget::{AllFailed, One};
        assert_eq!(parse_mcp(""), Ok(McpRequest::List));
        assert_eq!(
            parse_mcp("reconnect all"),
            Ok(McpRequest::Reconnect(AllFailed))
        );
        assert_eq!(
            parse_mcp("reconnect  github "),
            Ok(McpRequest::Reconnect(One("github".into())))
        );
        for bad in [
            "reconnect",
            "reconnect a b",
            "enable x",
            "disable x",
            "all",
            "RECONNECT all",
        ] {
            let usage = parse_mcp(bad).expect_err(bad);
            assert!(usage.contains("reconnect <name|all>"), "{bad}");
        }
    }

    #[test]
    fn context_takes_nothing_or_all() {
        assert_eq!(context_all(""), Ok(false));
        assert_eq!(context_all("all"), Ok(true));
        let err = context_all("bogus").unwrap_err();
        assert!(err.contains("all") && err.contains("bogus"), "{err}");
    }

    #[test]
    fn copy_takes_a_positive_number_or_none() {
        assert_eq!(reply_number(""), Ok(1));
        assert_eq!(reply_number("3"), Ok(3));
        for bad in ["0", "-1", "x", "1.5"] {
            assert!(reply_number(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn memory_takes_a_list_number_and_init_is_a_command() {
        assert_eq!(memory_number(""), Ok(None));
        assert_eq!(memory_number("2"), Ok(Some(2)));
        for bad in ["0", "-1", "x"] {
            assert!(memory_number(bad).is_err(), "{bad}");
        }
        assert_eq!(
            parse_command("/memory 3"),
            Some(Command::Memory("3".into()))
        );
        assert_eq!(parse_command("/init"), Some(Command::Init(String::new())));
        let names: Vec<String> = builtin_menu().into_iter().map(|e| e.name).collect();
        assert!(names.contains(&"memory".to_string()) && names.contains(&"init".to_string()));
    }

    #[test]
    fn no_name_or_alias_is_used_twice() {
        let mut seen = std::collections::HashSet::new();
        for builtin in BUILTINS {
            for name in std::iter::once(&builtin.name).chain(builtin.aliases) {
                assert!(seen.insert(*name), "`{name}` is used twice");
            }
        }
    }

    #[test]
    fn the_table_is_sorted_by_name() {
        let names: Vec<&str> = BUILTINS.iter().map(|b| b.name).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted);
    }

    #[test]
    fn every_row_builds_a_command_that_finds_its_row_back() {
        for builtin in BUILTINS {
            let command = (builtin.command)(String::new());
            let name = command
                .name()
                .unwrap_or_else(|| panic!("`{}` builds a command with no name", builtin.name));
            let found = BUILTINS
                .iter()
                .find(|b| b.name == name)
                .unwrap_or_else(|| panic!("`{name}` has no row"));
            assert_eq!(found.mid_turn, builtin.mid_turn, "{}", builtin.name);
        }
    }

    #[test]
    fn the_remote_rows_carry_the_same_facts() {
        let rows: Vec<&Builtin> = BUILTINS
            .iter()
            .filter(|b| b.name == "remote" || b.name.starts_with("remote-control-"))
            .collect();
        assert_eq!(rows.len(), 3);
        for row in &rows {
            assert_eq!(row.mid_turn, rows[0].mid_turn, "{}", row.name);
            assert_eq!(
                (row.command)(String::new()).device_refused(),
                (rows[0].command)(String::new()).device_refused(),
                "{}",
                row.name
            );
        }
    }

    #[test]
    fn a_name_that_is_no_builtin_may_run_from_a_device_and_queues() {
        let other = Command::Other {
            name: "deploy".into(),
            argument: String::new(),
        };
        assert_eq!(other.device_refused(), None);
        assert!(!other.runs_mid_turn());
    }

    #[test]
    fn the_menu_has_a_row_per_entry_and_none_for_aliases() {
        let menu = builtin_menu();
        assert_eq!(menu.len(), BUILTINS.len());
        assert!(menu.iter().all(|m| m.name != "quit" && m.name != "tasks"));
    }

    #[test]
    fn the_session_commands_parse_with_their_arguments_and_are_listed() {
        assert_eq!(
            parse_command("/resume  demo "),
            Some(Command::Resume("demo".into()))
        );
        assert_eq!(
            parse_command("/resume"),
            Some(Command::Resume(String::new()))
        );
        assert_eq!(
            parse_command("/branch try it"),
            Some(Command::Branch("try it".into()))
        );
        assert_eq!(parse_command("/fork"), Some(Command::Branch(String::new())));
        assert_eq!(
            parse_command("/rename new name"),
            Some(Command::Rename("new name".into()))
        );
        assert_eq!(
            parse_command("/export notes.md"),
            Some(Command::Export("notes.md".into()))
        );
        for name in ["rewind", "checkpoint"] {
            assert_eq!(
                parse_command(&format!("/{name}")),
                Some(Command::Rewind(String::new()))
            );
        }
        assert!(builtin_menu().iter().any(|e| e.name == "rewind"));
        let menu = builtin_menu();
        for name in ["resume", "branch", "rename", "export"] {
            let row = menu.iter().find(|m| m.name == name).expect(name);
            assert!(!row.requires_argument(), "{name} runs bare");
        }
        assert_eq!(names(&match_menu(&menu, "fork")), ["branch"]);
    }

    #[test]
    fn a_skill_named_like_a_builtin_or_its_alias_is_left_out_of_the_menu() {
        let skill = |name: &str| (name.to_string(), None, "d".to_string());
        let (rows, hidden) = skill_menu(vec![skill("status"), skill("quit"), skill("review")]);
        assert_eq!(hidden, vec!["status".to_string(), "quit".to_string()]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "review");
        assert_eq!(parse_command("/status"), Some(Command::Status));
    }

    #[test]
    fn skill_summaries_carry_the_hint_or_an_empty_one() {
        let skill = |name: &str, hint: Option<&str>| {
            (name.to_string(), hint.map(str::to_string), "d".to_string())
        };
        let (rows, _) = skill_menu(vec![skill("review", Some("[pr]")), skill("ship", None)]);
        let summaries = skill_summaries(&rows);
        assert_eq!(summaries.len(), 2);
        assert_eq!(summaries[0].name, "review");
        assert_eq!(summaries[0].hint, "[pr]");
        assert_eq!(summaries[1].hint, "");
    }

    #[test]
    fn a_prompt_named_like_a_skill_is_left_out_of_the_menu() {
        let prompt = |name: &str| (name.to_string(), Some("a=<v>".to_string()), "d".to_string());
        let (rows, hidden) = prompt_menu(
            vec![prompt("mcp__web__review"), prompt("mcp__web__greet")],
            &[("mcp__web__review".to_string(), None, "s".to_string())],
        );
        assert_eq!(hidden, vec!["mcp__web__review".to_string()]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "mcp__web__greet");
        assert_eq!(rows[0].hint.as_deref(), Some("a=<v>"));
        // The defensive built-in check stays: a command name that answers to a built-in is
        // hidden too, though no built-in today is named `mcp__*`.
        let (rows, hidden) = prompt_menu(vec![prompt("status")], &[]);
        assert_eq!(hidden, vec!["status".to_string()]);
        assert!(rows.is_empty());
    }

    fn entry(name: &str, aliases: &[&str], hint: Option<&str>) -> MenuEntry {
        MenuEntry {
            name: name.into(),
            hint: hint.map(str::to_string),
            description: "d".into(),
            aliases: aliases.iter().map(|a| a.to_string()).collect(),
        }
    }

    #[test]
    fn common_prefix_is_the_longest_shared_one() {
        assert_eq!(common_prefix(&[]), "");
        assert_eq!(common_prefix(&["model"]), "model");
        assert_eq!(
            common_prefix(&["zork-alpha", "zork-alphabet", "zork-beta"]),
            "zork-"
        );
        assert_eq!(
            common_prefix(&["zork-alpha", "zork-alphabet"]),
            "zork-alpha"
        );
        assert_eq!(common_prefix(&["model", "guardian-model"]), "");
        assert_eq!(common_prefix(&["Zork-A", "zork-b"]), "Zork-");
        assert_eq!(common_prefix(&["héllo", "hélp"]), "hél");
    }

    fn names<'a>(found: &[&'a MenuEntry]) -> Vec<&'a str> {
        found.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn prefix_matches_come_before_substring_matches() {
        let menu = vec![
            entry("add-dir", &[], None),
            entry("model", &[], None),
            entry("guardian-model", &[], None),
            entry("mcp", &[], None),
        ];
        assert_eq!(names(&match_menu(&menu, "mo")), ["model", "guardian-model"]);
    }

    #[test]
    fn aliases_match_and_the_matched_one_is_reported() {
        let menu = builtin_menu();
        let found = match_menu(&menu, "rese");
        assert_eq!(names(&found), ["clear"]);
        assert_eq!(found[0].matched_alias("rese"), Some("reset"));
        assert_eq!(found[0].matched_alias("cle"), None);
        assert_eq!(names(&match_menu(&menu, "tas")), ["agents"]);
        let agents = match_menu(&menu, "t");
        let agents = agents
            .iter()
            .find(|e| e.name == "agents")
            .expect("agents matches t");
        assert_eq!(agents.matched_alias("t"), Some("tasks"));
    }

    #[test]
    fn matching_ignores_case_and_an_empty_query_matches_everything() {
        let menu = builtin_menu();
        assert_eq!(names(&match_menu(&menu, "MODEL"))[0], "model");
        assert_eq!(match_menu(&menu, "").len(), menu.len());
    }

    #[test]
    fn an_exact_name_or_alias_ranks_first_in_the_prefix_group() {
        let menu = vec![
            entry("context", &[], None),
            entry("copy", &[], None),
            entry("co", &[], None),
            entry("zed", &["cop"], None),
        ];
        assert_eq!(
            names(&match_menu(&menu, "co")),
            ["co", "context", "copy", "zed"]
        );
        assert_eq!(names(&match_menu(&menu, "cop"))[0], "zed");
    }

    #[test]
    fn an_entry_matching_by_name_and_alias_appears_once_and_skills_match_by_name() {
        let menu = vec![entry("clear", &["clean"], None), entry("review", &[], None)];
        assert_eq!(names(&match_menu(&menu, "cle")), ["clear"]);
        assert_eq!(names(&match_menu(&menu, "view")), ["review"]);
    }

    #[test]
    fn a_hint_opening_with_an_angle_bracket_requires_an_argument() {
        assert!(entry("add-dir", &[], Some("<path>")).requires_argument());
        assert!(!entry("loop", &[], Some("[interval] <prompt>")).requires_argument());
        assert!(!entry("help", &[], None).requires_argument());
    }

    fn every(request: Result<LoopRequest, String>) -> Interval {
        match request {
            Ok(LoopRequest::Every(interval)) => interval,
            other => panic!("expected an interval, got {other:?}"),
        }
    }

    #[test]
    fn a_leading_interval_sets_the_cadence_and_leaves_the_prompt() {
        let i = every(parse_loop("5m check the build"));
        assert_eq!(i.cron, "*/5 * * * *");
        assert_eq!(i.prompt, "check the build");
        assert_eq!(i.rounded_from, None);
        for (text, cron) in [
            ("1m x", "* * * * *"),
            ("30m x", "*/30 * * * *"),
            ("1h x", "0 * * * *"),
            ("2h x", "0 */2 * * *"),
            ("12h x", "0 */12 * * *"),
            ("1d x", "0 0 * * *"),
            ("24h x", "0 0 * * *"),
            ("3d x", "0 0 */3 * *"),
            ("31d x", "0 0 */31 * *"),
        ] {
            let i = every(parse_loop(text));
            assert_eq!(i.cron, cron, "{text}");
            assert_eq!(i.rounded_from, None, "{text}");
        }
    }

    #[test]
    fn seconds_round_up_to_a_whole_minute() {
        for text in ["1s x", "30s x", "60s x"] {
            let i = every(parse_loop(text));
            assert_eq!(i.cron, "* * * * *", "{text}");
        }
        let i = every(parse_loop("61s x"));
        assert_eq!(i.cron, "*/2 * * * *");
        // 30 seconds is not a minute, but it becomes the minute that is scheduled.
        assert!(every(parse_loop("30s x")).rounded_from.is_some());
        assert_eq!(every(parse_loop("60s x")).rounded_from, None);
    }

    #[test]
    fn an_interval_that_does_not_divide_evenly_goes_to_the_nearest_cadence_ties_down() {
        let rounded = |text: &str| every(parse_loop(text));
        let seven = rounded("7m x");
        assert_eq!(seven.cron, "*/5 * * * *");
        assert_eq!(seven.rounded_from.as_deref(), Some("7m"));
        let ninety = rounded("90m x");
        assert_eq!(ninety.cron, "0 * * * *");
        assert_eq!(ninety.rounded_from.as_deref(), Some("90m"));
        assert_eq!(rounded("45m x").cron, "*/30 * * * *", "a tie rounds down");
        assert_eq!(rounded("100m x").cron, "0 */2 * * *");
        assert_eq!(rounded("5h x").cron, "0 */4 * * *", "a tie rounds down");
        assert_eq!(rounded("10h x").cron, "0 */8 * * *");
        assert_eq!(rounded("36h x").cron, "0 0 * * *", "a tie rounds down");
        assert_eq!(rounded("90d x").cron, "0 0 */31 * *");
    }

    #[test]
    fn a_spelled_out_leading_unit_is_the_interval() {
        let i = every(parse_loop("5min check"));
        assert_eq!(
            (i.prompt.as_str(), i.cron.as_str()),
            ("check", "*/5 * * * *")
        );
        assert_eq!(every(parse_loop("2hours x")).cron, "0 */2 * * *");
    }

    #[test]
    fn a_trailing_every_clause_is_the_interval() {
        let i = every(parse_loop("check the build every 2 hours"));
        assert_eq!(i.prompt, "check the build");
        assert_eq!(i.cron, "0 */2 * * *");
        let i = every(parse_loop("poll the queue every hour"));
        assert_eq!(i.prompt, "poll the queue");
        assert_eq!(i.cron, "0 * * * *");
        let i = every(parse_loop("watch the logs   every 10 minutes"));
        assert_eq!(i.prompt, "watch the logs");
        assert_eq!(i.cron, "*/10 * * * *");
        assert_eq!(every(parse_loop("x every 1 day")).cron, "0 0 * * *");
    }

    #[test]
    fn text_that_only_looks_like_an_interval_is_a_prompt() {
        for text in [
            "check the build",
            "5 things to check",
            "5mm check",
            "summarize every file",
            "every 2 weeks do it",
        ] {
            assert_eq!(
                parse_loop(text),
                Ok(LoopRequest::SelfPaced(text.to_string())),
                "{text}"
            );
        }
    }

    #[test]
    fn bad_forms_are_usage_errors() {
        for bad in ["", "   ", "5m", "5m   ", "0m check", "every 2 hours"] {
            let error = parse_loop(bad).unwrap_err();
            assert!(error.contains("/loop"), "{bad}: {error}");
        }
    }

    #[test]
    fn list_and_stop_are_subcommands() {
        assert_eq!(parse_loop("list"), Ok(LoopRequest::List));
        assert_eq!(parse_loop("stop"), Ok(LoopRequest::Stop(None)));
        assert_eq!(
            parse_loop("stop ab12cd34"),
            Ok(LoopRequest::Stop(Some("ab12cd34".into())))
        );
        // Longer text is a prompt, not a subcommand.
        assert_eq!(
            parse_loop("stop the build when it is green"),
            Ok(LoopRequest::SelfPaced(
                "stop the build when it is green".into()
            ))
        );
        assert_eq!(
            parse_loop("list the failing tests"),
            Ok(LoopRequest::SelfPaced("list the failing tests".into()))
        );
    }
}

#[cfg(test)]
mod device_tests {
    use super::*;

    fn parsed(line: &str) -> Command {
        parse_command(line).expect(line)
    }

    fn kind(line: &str) -> Option<&'static str> {
        match parsed(line).device_refused() {
            None => None,
            Some(DeviceRefusal::HostOnly(_)) => Some("host"),
            Some(DeviceRefusal::ClientLocal) => Some("local"),
            Some(DeviceRefusal::NotMirrored { .. }) => Some("not mirrored"),
        }
    }

    #[test]
    fn the_device_gate_classifies_every_command_form() {
        for line in [
            "/btw why",
            "/cost",
            "/recap",
            "/clear",
            "/reset",
            "/new",
            "/compact",
            "/compact fix",
            "/context",
            "/context all",
            "/goal done",
            "/init",
            "/rename x",
            "/help",
            "/status",
            "/effort",
            "/effort low",
            "/output-style",
            "/output-style x",
            "/permissions",
            "/hooks",
            "/plugins",
            "/mcp",
            "/skills",
            "/plugin",
            "/memory",
            "/review 1",
        ] {
            assert_eq!(kind(line), None, "{line}");
        }
        for line in [
            "/guardian-disable",
            "/guardian-enable",
            "/remote",
            "/remote on",
            "/remote revoke x",
            "/remote-control-session",
            "/remote-control-project",
            "/remote-control-project off",
            "/afk",
            "/afk review",
            "/afk report",
        ] {
            assert_eq!(kind(line), Some("host"), "{line}");
        }
        for line in [
            "/exit",
            "/quit",
            "/vim",
            "/keybindings",
            "/theme",
            "/theme dark",
            "/copy",
            "/copy 2",
            "/todos",
            "/transcript",
        ] {
            assert_eq!(kind(line), Some("local"), "{line}");
        }
        for line in [
            "/model",
            "/model x",
            "/guardian-model",
            "/guardian-model x",
            "/resume",
            "/resume x",
            "/branch",
            "/rewind",
            "/agents",
            "/denied",
            "/mcp x",
            "/memory 1",
            "/config",
            "/login",
            "/accounts",
            "/accounts work",
            "/roles",
            "/roles coding",
            "/logout",
            "/logout work",
            "/auto-mode-setup",
            "/bug",
            "/reload-plugins",
            "/skills trust x",
            "/plugin install x",
            "/add-dir x",
            "/export /tmp/x",
            "/loop 5m x",
        ] {
            assert_eq!(kind(line), Some("not mirrored"), "{line}");
        }
    }

    #[test]
    fn the_security_commands_are_host_only_for_every_form() {
        for builtin in BUILTINS.iter().filter(|b| {
            b.name.starts_with("guardian-") && b.name != "guardian-model"
                || b.name == "remote"
                || b.name.starts_with("remote-")
                || b.name == "afk"
        }) {
            for argument in ["", "x", "on", "off"] {
                assert!(
                    matches!(
                        (builtin.command)(argument.into()).device_refused(),
                        Some(DeviceRefusal::HostOnly(_))
                    ),
                    "/{} {argument}",
                    builtin.name
                );
            }
        }
    }

    #[test]
    fn a_refusal_names_its_reason_and_issue() {
        let text = parsed("/model x")
            .device_refused()
            .expect("refused")
            .render("model");
        assert!(
            text.starts_with("/model ") && text.ends_with("(#905)"),
            "{text}"
        );
        let text = DeviceRefusal::HostOnly("why").render("afk");
        assert_eq!(text, "/afk can only be run at the host terminal: why");
        let text = DeviceRefusal::ClientLocal.render("vim");
        assert!(text.contains("the device's own terminal"), "{text}");
    }

    #[test]
    fn the_renamed_remote_command_is_gone_and_the_new_ones_parse() {
        assert!(matches!(
            parse_command("/remote-control"),
            Some(Command::Other { name, .. }) if name == "remote-control"
        ));
        assert_eq!(
            parse_command("/remote-control-session --ttl 5m"),
            Some(Command::Remote(Ok(crate::remote::RemoteCommand::Session(
                std::time::Duration::from_secs(300)
            ))))
        );
        assert_eq!(
            parse_command("/remote-control-project off"),
            Some(Command::Remote(Ok(
                crate::remote::RemoteCommand::ProjectOff
            )))
        );
        for removed in ["/remote on", "/remote control", "/remote session"] {
            assert!(matches!(
                parse_command(removed),
                Some(Command::Remote(Err(_)))
            ));
        }
    }
}
