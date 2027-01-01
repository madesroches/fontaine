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
    /// `/update [--rollback]`: replaces this install's binary with the newest build on its
    /// channel. The `Err` is the usage line to show.
    Update(Result<UpdateCommand, String>),
    /// `/auto-mode-setup`: collect this project's environment facts for the guardian.
    AutoModeSetup,
    /// `/accounts [account]`.
    Accounts(String),
    /// `/roles [<name>]`.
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
    /// `/plugins`: the installed plugins, their marketplaces and skill trust, managed in a
    /// dialog.
    Plugins,
    /// `/plugin`, or `/plugin install|uninstall|update|enable|disable|marketplace ...`; the bare
    /// form prints the plugin list.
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

/// What `/update` is asked to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UpdateCommand {
    /// Restores the binary the previous update kept instead of installing.
    pub rollback: bool,
}

/// Reads the argument of `/update`.
pub fn parse_update_command(argument: &str) -> Result<UpdateCommand, String> {
    match argument.trim() {
        "" => Ok(UpdateCommand { rollback: false }),
        "--rollback" => Ok(UpdateCommand { rollback: true }),
        _ => Err("usage: /update [--rollback]".to_string()),
    }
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
            Command::Update(_) => Some("update"),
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
            Command::Update(_) => Some(HostOnly("a device never replaces the host's own binary")),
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
            | Command::GuardianModel(_)
            | Command::Login(_)
            | Command::Logout(_)
            | Command::AutoModeSetup
            | Command::Bug(_)
            | Command::ReloadPlugins => picker("is a form or flow a device cannot show yet", 907),
            Command::AddDir(_) | Command::Export(_) | Command::Loop(_) => {
                picker("waits for a trust decision about devices", 907)
            }
            Command::Plugins => picker("is a form or flow a device cannot show yet", 907),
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
        hint: None,
        description: "open the roles dialog on the guardian's model",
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
        description: "manage plugins and marketplaces; no argument lists them (the /plugins dialog is the screen)",
        command: Command::Plugin,
        mid_turn: MidTurn::WhenBare,
    },
    Builtin {
        name: "plugins",
        aliases: &[],
        hint: None,
        description: "open the plugins dialog: install, update, enable, trust and marketplaces",
        command: |_| Command::Plugins,
        mid_turn: MidTurn::No,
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
        hint: Some("[<name>]"),
        description: "edit the guardian's model and the model roles: add, rename, delete, reorder entries",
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
        name: "update",
        aliases: &[],
        hint: Some("[--rollback]"),
        description: "install the newest build on this install's channel",
        command: |argument| Command::Update(parse_update_command(&argument)),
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
mod tests;

#[cfg(test)]
mod device_tests;
