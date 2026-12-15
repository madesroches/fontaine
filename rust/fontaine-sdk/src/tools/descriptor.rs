use crate::tools::risk::RiskClass;

/// How `destructive::derive` treats a tool's calls. The facts that decide `FileWrite` and
/// `Shell` live in `core`; the table only names which analysis applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Destructive {
    Never,
    Always,
    FileWrite,
    Shell,
}

/// What a tool does, for the front ends that sort calls by it. The ACP surface maps it to the
/// editor's tool kinds; it takes no part in any permission decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolKind {
    Read,
    Search,
    Edit,
    Execute,
    Fetch,
    Think,
    Other,
}

/// What a permission rule's `(specifier)` means for a tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Specifier {
    /// The tool takes no specifier; a rule can only name it whole.
    None,
    Shell,
    Domain,
    Path,
    /// One name, matched against a per-tool argument.
    Name,
}

/// Every decision input a tool contributes, in one reviewed row. The risk class lives here and
/// never on the tool, so a tool cannot declare itself safe.
#[derive(Clone, Copy, Debug)]
pub struct ToolDescriptor {
    pub name: &'static str,
    pub risk: RiskClass,
    /// Names no path, so workspace containment has nothing to check.
    pub path_free: bool,
    pub destructive: Destructive,
    pub specifier: Specifier,
    /// Claude Code names for this tool; the first is canonical.
    pub claude: &'static [&'static str],
    /// Whether the file the call names is saved before the tool changes it. A tool absent from
    /// the table is not saved; the table test requires it of every `FileWrite` row.
    pub checkpointed: bool,
    pub kind: ToolKind,
}

impl ToolDescriptor {
    /// Whether the tool runs a command line, so command analysis applies to its calls.
    pub fn shell_class(&self) -> bool {
        self.specifier == Specifier::Shell
    }
}

/// Whether the tool named `name` runs a command line.
pub fn is_shell_class(name: &str) -> bool {
    find(name).is_some_and(ToolDescriptor::shell_class)
}

/// Tools that only reach agents of the same tree: every call those agents make is gated on its
/// own, so the permission gate lets these through without a guardian verdict or a prompt.
const COORDINATION: [&str; 2] = ["send_message", "board_update"];

/// The tools that start, wait for and stop subagents. On a toolset whose other tools are all
/// read-only they change nothing themselves: each child's tools are cut to its parent's and every
/// spawn is judged on its own child.
const SPAWN_CONTROL: [&str; 3] = ["agent", "job_output", "job_cancel"];

/// The tool that queues a redacted bug-report draft in the data directory for the user to review.
pub const DRAFT_BUG_REPORT: &str = "draft_bug_report";

/// Whether the tool named `name` is an agent-coordination tool.
pub fn is_coordination(name: &str) -> bool {
    COORDINATION.contains(&name)
}

/// Whether the tool named `name` starts, waits for or stops subagents.
pub fn is_spawn_control(name: &str) -> bool {
    SPAWN_CONTROL.contains(&name)
}

const fn row(
    name: &'static str,
    risk: RiskClass,
    path_free: bool,
    destructive: Destructive,
    specifier: Specifier,
    claude: &'static [&'static str],
    kind: ToolKind,
) -> ToolDescriptor {
    ToolDescriptor {
        name,
        risk,
        path_free,
        destructive,
        specifier,
        claude,
        checkpointed: matches!(destructive, Destructive::FileWrite),
        kind,
    }
}

/// A tool absent from this table is the riskiest class everywhere it is looked up, so a
/// forgotten row can only make a tool stricter.
pub static TOOLS: &[ToolDescriptor] = &[
    row(
        "shell",
        RiskClass::Arbitrary,
        false,
        Destructive::Shell,
        Specifier::Shell,
        &["Bash"],
        ToolKind::Execute,
    ),
    row(
        "job_output",
        RiskClass::ReadOnly,
        true,
        Destructive::Never,
        Specifier::None,
        &[
            "BashOutput",
            "TaskOutput",
            "BashOutputTool",
            "AgentOutput",
            "AgentOutputTool",
        ],
        ToolKind::Read,
    ),
    row(
        "job_cancel",
        RiskClass::Arbitrary,
        true,
        Destructive::Never,
        Specifier::None,
        &["KillShell", "KillBash", "TaskStop"],
        ToolKind::Other,
    ),
    row(
        "monitor",
        RiskClass::Arbitrary,
        false,
        Destructive::Shell,
        Specifier::Shell,
        &["Monitor"],
        ToolKind::Execute,
    ),
    row(
        "powershell",
        RiskClass::Arbitrary,
        false,
        Destructive::Always,
        Specifier::None,
        &["PowerShell"],
        ToolKind::Execute,
    ),
    row(
        "read",
        RiskClass::ReadOnly,
        false,
        Destructive::Never,
        Specifier::Path,
        &["Read"],
        ToolKind::Read,
    ),
    row(
        "edit",
        RiskClass::WorkspaceWrite,
        false,
        Destructive::FileWrite,
        Specifier::Path,
        &["Edit", "MultiEdit"],
        ToolKind::Edit,
    ),
    row(
        "write",
        RiskClass::WorkspaceWrite,
        false,
        Destructive::FileWrite,
        Specifier::Path,
        &["Write"],
        ToolKind::Edit,
    ),
    row(
        "notebook_edit",
        RiskClass::WorkspaceWrite,
        false,
        Destructive::FileWrite,
        Specifier::Path,
        &["NotebookEdit"],
        ToolKind::Edit,
    ),
    row(
        "ls",
        RiskClass::ReadOnly,
        false,
        Destructive::Never,
        Specifier::Path,
        &["LS"],
        ToolKind::Search,
    ),
    row(
        "glob",
        RiskClass::ReadOnly,
        false,
        Destructive::Never,
        Specifier::Path,
        &["Glob"],
        ToolKind::Search,
    ),
    row(
        "grep",
        RiskClass::ReadOnly,
        false,
        Destructive::Never,
        Specifier::Path,
        &["Grep"],
        ToolKind::Search,
    ),
    row(
        "lsp",
        RiskClass::ReadOnly,
        false,
        Destructive::Never,
        Specifier::Path,
        &["LSP"],
        ToolKind::Search,
    ),
    row(
        "webfetch",
        RiskClass::Arbitrary,
        false,
        Destructive::Always,
        Specifier::Domain,
        &["WebFetch"],
        ToolKind::Fetch,
    ),
    row(
        "websearch",
        RiskClass::Arbitrary,
        false,
        Destructive::Always,
        Specifier::None,
        &["WebSearch"],
        ToolKind::Fetch,
    ),
    row(
        "agent",
        RiskClass::Arbitrary,
        false,
        Destructive::Always,
        Specifier::Name,
        &["Agent", "Task"],
        ToolKind::Other,
    ),
    row(
        "skill",
        RiskClass::ReadOnly,
        true,
        Destructive::Never,
        Specifier::Name,
        &["Skill"],
        ToolKind::Other,
    ),
    row(
        "send_message",
        RiskClass::Arbitrary,
        false,
        Destructive::Always,
        Specifier::None,
        &["SendMessage"],
        ToolKind::Other,
    ),
    row(
        "board_show",
        RiskClass::ReadOnly,
        true,
        Destructive::Never,
        Specifier::None,
        &["TaskList", "TaskGet"],
        ToolKind::Other,
    ),
    row(
        "board_update",
        RiskClass::Arbitrary,
        false,
        Destructive::Always,
        Specifier::None,
        &["TaskCreate", "TaskUpdate"],
        ToolKind::Other,
    ),
    row(
        "ask_user_question",
        RiskClass::ReadOnly,
        true,
        Destructive::Never,
        Specifier::None,
        &["AskUserQuestion"],
        ToolKind::Other,
    ),
    row(
        "todo_write",
        RiskClass::ReadOnly,
        true,
        Destructive::Never,
        Specifier::None,
        &["TodoWrite"],
        ToolKind::Think,
    ),
    row(
        "cron_create",
        RiskClass::Arbitrary,
        true,
        Destructive::Always,
        Specifier::None,
        &["CronCreate"],
        ToolKind::Other,
    ),
    row(
        "cron_jobs",
        RiskClass::ReadOnly,
        true,
        Destructive::Never,
        Specifier::None,
        &["CronList"],
        ToolKind::Other,
    ),
    row(
        "cron_delete",
        RiskClass::ReadOnly,
        true,
        Destructive::Never,
        Specifier::None,
        &["CronDelete"],
        ToolKind::Other,
    ),
    row(
        "schedule_wakeup",
        RiskClass::ReadOnly,
        true,
        Destructive::Never,
        Specifier::None,
        &["ScheduleWakeup"],
        ToolKind::Other,
    ),
    row(
        "models",
        RiskClass::ReadOnly,
        true,
        Destructive::Never,
        Specifier::None,
        &[],
        ToolKind::Other,
    ),
    // Reads only the in-memory registry of tool definitions and takes no path. Loading a
    // definition grants nothing: a call to the loaded tool takes its own gate.
    row(
        "tool_search",
        RiskClass::ReadOnly,
        true,
        Destructive::Never,
        Specifier::None,
        &["ToolSearch"],
        ToolKind::Other,
    ),
    row(
        DRAFT_BUG_REPORT,
        RiskClass::Arbitrary,
        true,
        Destructive::Always,
        Specifier::None,
        &[],
        ToolKind::Other,
    ),
    // Arbitrary because the conversation and a model-written question go to a second provider.
    row(
        "advisor",
        RiskClass::Arbitrary,
        true,
        Destructive::Never,
        Specifier::None,
        &[],
        ToolKind::Other,
    ),
    // The listing is server-declared text and its read is a server round trip: both take the
    // same gate as everything else MCP, like the `mcp__*` tools.
    row(
        "list_mcp_resources",
        RiskClass::Arbitrary,
        true,
        Destructive::Never,
        Specifier::None,
        &["ListMcpResources"],
        ToolKind::Other,
    ),
    row(
        "read_mcp_resource",
        RiskClass::Arbitrary,
        true,
        Destructive::Never,
        Specifier::None,
        &["ReadMcpResource"],
        ToolKind::Read,
    ),
    // Writes the session's persistent memory store, outside any git checkout; the
    // WorkspaceWrite class keeps it out of every fast path, and auto routes it to the guardian.
    row(
        "memory",
        RiskClass::WorkspaceWrite,
        true,
        Destructive::Always,
        Specifier::None,
        &[],
        ToolKind::Other,
    ),
];

pub fn find(name: &str) -> Option<&'static ToolDescriptor> {
    TOOLS.iter().find(|d| d.name == name)
}

/// The tool a Claude Code tool name stands for.
pub fn find_claude(claude_name: &str) -> Option<&'static ToolDescriptor> {
    TOOLS.iter().find(|d| d.claude.contains(&claude_name))
}

/// A builtin's canonical Claude Code name; any other tool keeps its own.
pub fn claude_name(name: &str) -> String {
    find(name)
        .and_then(|descriptor| descriptor.claude.first())
        .map_or_else(|| name.to_string(), |claude| (*claude).to_string())
}

/// Every tool name in the table, in table order.
pub fn names() -> impl Iterator<Item = &'static str> {
    TOOLS.iter().map(|d| d.name)
}

/// Every Claude Code name the table knows, in table order.
pub fn claude_names() -> impl Iterator<Item = &'static str> {
    TOOLS.iter().flat_map(|d| d.claude.iter().copied())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Tools Claude Code has no counterpart for.
    const FONTAINE_ONLY: &[&str] = &["models", DRAFT_BUG_REPORT, "advisor", "memory"];

    #[test]
    fn names_are_unique_rule_names() {
        let mut seen = BTreeSet::new();
        for d in TOOLS {
            assert!(seen.insert(d.name), "{} appears twice", d.name);
            assert!(
                d.name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
                "{} is not a valid rule name",
                d.name
            );
            assert_eq!(
                d.claude.is_empty(),
                FONTAINE_ONLY.contains(&d.name),
                "{} needs a Claude Code name unless it is Fontaine-only",
                d.name
            );
        }
        let aliases: Vec<_> = claude_names().collect();
        let unique: BTreeSet<_> = aliases.iter().collect();
        assert_eq!(aliases.len(), unique.len(), "a Claude Code name repeats");
    }

    #[test]
    fn path_policy_is_consistent() {
        for d in TOOLS {
            if d.path_free {
                assert_ne!(d.specifier, Specifier::Path, "{}", d.name);
            }
            if matches!(d.destructive, Destructive::FileWrite) || d.specifier == Specifier::Path {
                assert!(!d.path_free, "{} names a path", d.name);
            }
            // `job_cancel` stops only a process or subagent this session started, by id, and
            // names no path; `advisor` changes nothing but sends the conversation to a second
            // model, which is why it is not read-only; the two MCP resource tools stay
            // arbitrary like every other MCP surface — MCP is never fast-pathed.
            if d.destructive == Destructive::Never
                && !matches!(
                    d.name,
                    "job_cancel" | "advisor" | "list_mcp_resources" | "read_mcp_resource"
                )
            {
                assert_eq!(d.risk, RiskClass::ReadOnly, "{}", d.name);
            }
        }
    }

    #[test]
    fn every_file_writing_tool_is_checkpointed() {
        for d in TOOLS {
            assert_eq!(
                d.checkpointed,
                d.destructive == Destructive::FileWrite,
                "{}",
                d.name
            );
        }
        let saved: Vec<_> = TOOLS
            .iter()
            .filter(|d| d.checkpointed)
            .map(|d| d.name)
            .collect();
        assert_eq!(saved, ["edit", "write", "notebook_edit"]);
    }

    #[test]
    fn the_shell_class_is_every_row_that_takes_a_command_line() {
        let shell_class: Vec<_> = TOOLS
            .iter()
            .filter(|d| d.shell_class())
            .map(|d| d.name)
            .collect();
        assert_eq!(shell_class, ["shell", "monitor"]);
        assert!(is_shell_class("monitor") && !is_shell_class("job_output"));
        assert!(!is_shell_class("no_such_tool"));
        assert_eq!(find_claude("Monitor").map(|d| d.name), Some("monitor"));
        assert_eq!(
            find_claude("ToolSearch").map(|d| d.name),
            Some("tool_search")
        );
        assert_eq!(find_claude("Bash").map(|d| d.name), Some("shell"));
        // PowerShell text never meets the POSIX analyses.
        assert!(!is_shell_class("powershell"));
        assert_eq!(
            find_claude("PowerShell").map(|d| d.name),
            Some("powershell")
        );
    }

    #[test]
    fn rows_are_pinned() {
        use Destructive as D;
        use RiskClass as R;
        use Specifier as S;
        use ToolKind as K;
        type Pinned = (&'static str, R, bool, D, S, &'static [&'static str], K);
        let expected: [Pinned; 33] = [
            (
                "shell",
                R::Arbitrary,
                false,
                D::Shell,
                S::Shell,
                &["Bash"],
                K::Execute,
            ),
            (
                "job_output",
                R::ReadOnly,
                true,
                D::Never,
                S::None,
                &[
                    "BashOutput",
                    "TaskOutput",
                    "BashOutputTool",
                    "AgentOutput",
                    "AgentOutputTool",
                ],
                K::Read,
            ),
            (
                "job_cancel",
                R::Arbitrary,
                true,
                D::Never,
                S::None,
                &["KillShell", "KillBash", "TaskStop"],
                K::Other,
            ),
            (
                "monitor",
                R::Arbitrary,
                false,
                D::Shell,
                S::Shell,
                &["Monitor"],
                K::Execute,
            ),
            (
                "powershell",
                R::Arbitrary,
                false,
                D::Always,
                S::None,
                &["PowerShell"],
                K::Execute,
            ),
            (
                "read",
                R::ReadOnly,
                false,
                D::Never,
                S::Path,
                &["Read"],
                K::Read,
            ),
            (
                "edit",
                R::WorkspaceWrite,
                false,
                D::FileWrite,
                S::Path,
                &["Edit", "MultiEdit"],
                K::Edit,
            ),
            (
                "write",
                R::WorkspaceWrite,
                false,
                D::FileWrite,
                S::Path,
                &["Write"],
                K::Edit,
            ),
            (
                "notebook_edit",
                R::WorkspaceWrite,
                false,
                D::FileWrite,
                S::Path,
                &["NotebookEdit"],
                K::Edit,
            ),
            (
                "ls",
                R::ReadOnly,
                false,
                D::Never,
                S::Path,
                &["LS"],
                K::Search,
            ),
            (
                "glob",
                R::ReadOnly,
                false,
                D::Never,
                S::Path,
                &["Glob"],
                K::Search,
            ),
            (
                "grep",
                R::ReadOnly,
                false,
                D::Never,
                S::Path,
                &["Grep"],
                K::Search,
            ),
            (
                "lsp",
                R::ReadOnly,
                false,
                D::Never,
                S::Path,
                &["LSP"],
                K::Search,
            ),
            (
                "webfetch",
                R::Arbitrary,
                false,
                D::Always,
                S::Domain,
                &["WebFetch"],
                K::Fetch,
            ),
            (
                "websearch",
                R::Arbitrary,
                false,
                D::Always,
                S::None,
                &["WebSearch"],
                K::Fetch,
            ),
            (
                "agent",
                R::Arbitrary,
                false,
                D::Always,
                S::Name,
                &["Agent", "Task"],
                K::Other,
            ),
            (
                "skill",
                R::ReadOnly,
                true,
                D::Never,
                S::Name,
                &["Skill"],
                K::Other,
            ),
            (
                "send_message",
                R::Arbitrary,
                false,
                D::Always,
                S::None,
                &["SendMessage"],
                K::Other,
            ),
            (
                "board_show",
                R::ReadOnly,
                true,
                D::Never,
                S::None,
                &["TaskList", "TaskGet"],
                K::Other,
            ),
            (
                "board_update",
                R::Arbitrary,
                false,
                D::Always,
                S::None,
                &["TaskCreate", "TaskUpdate"],
                K::Other,
            ),
            (
                "ask_user_question",
                R::ReadOnly,
                true,
                D::Never,
                S::None,
                &["AskUserQuestion"],
                K::Other,
            ),
            (
                "todo_write",
                R::ReadOnly,
                true,
                D::Never,
                S::None,
                &["TodoWrite"],
                K::Think,
            ),
            (
                "cron_create",
                R::Arbitrary,
                true,
                D::Always,
                S::None,
                &["CronCreate"],
                K::Other,
            ),
            (
                "cron_jobs",
                R::ReadOnly,
                true,
                D::Never,
                S::None,
                &["CronList"],
                K::Other,
            ),
            (
                "cron_delete",
                R::ReadOnly,
                true,
                D::Never,
                S::None,
                &["CronDelete"],
                K::Other,
            ),
            (
                "schedule_wakeup",
                R::ReadOnly,
                true,
                D::Never,
                S::None,
                &["ScheduleWakeup"],
                K::Other,
            ),
            (
                "models",
                R::ReadOnly,
                true,
                D::Never,
                S::None,
                &[],
                K::Other,
            ),
            (
                "tool_search",
                R::ReadOnly,
                true,
                D::Never,
                S::None,
                &["ToolSearch"],
                K::Other,
            ),
            (
                "draft_bug_report",
                R::Arbitrary,
                true,
                D::Always,
                S::None,
                &[],
                K::Other,
            ),
            (
                "advisor",
                R::Arbitrary,
                true,
                D::Never,
                S::None,
                &[],
                K::Other,
            ),
            (
                "list_mcp_resources",
                R::Arbitrary,
                true,
                D::Never,
                S::None,
                &["ListMcpResources"],
                K::Other,
            ),
            (
                "read_mcp_resource",
                R::Arbitrary,
                true,
                D::Never,
                S::None,
                &["ReadMcpResource"],
                K::Read,
            ),
            (
                "memory",
                R::WorkspaceWrite,
                true,
                D::Always,
                S::None,
                &[],
                K::Other,
            ),
        ];
        let actual: Vec<_> = TOOLS
            .iter()
            .map(|d| {
                (
                    d.name,
                    d.risk,
                    d.path_free,
                    d.destructive,
                    d.specifier,
                    d.claude,
                    d.kind,
                )
            })
            .collect();
        assert_eq!(actual, expected);
    }
}
