//! Running a skill: substituting its arguments, running its `!` commands through the permission
//! pipeline as `shell` calls, and lending its `allowed-tools` to the agent that invoked it for
//! the rest of the turn. Both the `skill` tool and a `/name` command come through here, so the
//! two behave the same.

use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::tools::descriptor::is_shell_class;
use crate::tools::gate::AgentId;
use crate::tools::jobs::NoPromote;
use crate::tools::lock::lock;
use crate::tools::skill::SkillSource;
use futures::future::BoxFuture;
use rig_core::tool::{DynamicTool, ToolContext};
use serde_json::json;

use crate::core::effort::Effort;
use crate::core::extensions::{Extensions, Scope, Skill};
use crate::core::gate::{SessionState, TrustedSkillNote};
use crate::core::permission_rules::{Rule, is_broad_code_execution, parse_rule};
use crate::core::skill_trust::TrustState;
use crate::guardian::{INVOKED_SKILL_CHARS, InvokedSkill, leading_chars};
use crate::tools::live::Live;

/// Whether a declared rule names a whole class of shell commands: a shell-class tool with no
/// specifier, or one with a `*` in it, or any rule the broad-code-execution list flags (a bare
/// `PowerShell` or `agent`). A trusted skill's such rules are guardian context, not allows,
/// because even a program that list does not name (`git`) can do damage a skill's purpose does
/// not need.
pub fn is_wildcard_shell(rule: &Rule) -> bool {
    is_broad_code_execution(rule)
        || is_shell_class(&rule.tool)
            && rule
                .specifier
                .as_deref()
                .is_none_or(|specifier| specifier.contains('*'))
}

/// Splits an argument string into words the way a shell would: whitespace separates, and single
/// or double quotes keep a word together.
pub fn split_arguments(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for c in text.chars() {
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (Some(_), c) => current.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                started = true;
            }
            (None, c) if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            (None, c) => {
                current.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(current);
    }
    words
}

/// `body` with `$ARGUMENTS`, `$ARGUMENTS[N]` and `$N` replaced from `arguments`; positions
/// count from zero and one past the end is empty. A body with no placeholder at all gets
/// `ARGUMENTS: <arguments>` appended when there are arguments.
pub fn substitute(body: &str, arguments: &str) -> String {
    let words = split_arguments(arguments);
    let mut out = String::with_capacity(body.len());
    let mut seen = false;
    let mut rest = body;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        if let Some(after) = tail.strip_prefix("$ARGUMENTS") {
            seen = true;
            if let Some(index) = after.strip_prefix('[')
                && let Some(end) = index.find(']')
                && let Ok(n) = index[..end].trim().parse::<usize>()
            {
                out.push_str(words.get(n).map_or("", String::as_str));
                rest = &index[end + 1..];
            } else {
                out.push_str(arguments.trim());
                rest = after;
            }
        } else if tail[1..].starts_with(|c: char| c.is_ascii_digit()) {
            let digits: String = tail[1..].chars().take_while(char::is_ascii_digit).collect();
            seen = true;
            let n: usize = digits.parse().unwrap_or(usize::MAX);
            out.push_str(words.get(n).map_or("", String::as_str));
            rest = &tail[1 + digits.len()..];
        } else {
            out.push('$');
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    if !seen && !arguments.trim().is_empty() {
        out.push_str(&format!("\n\nARGUMENTS: {}", arguments.trim()));
    }
    out
}

/// The names `substitute_vars` can replace. `CLAUDE_PLUGIN_DATA` is here so an `allowed-tools`
/// entry naming it is recognised as a variable entry, though no value ever resolves it.
const VAR_NAMES: [&str; 6] = [
    "CLAUDE_SKILL_DIR",
    "CLAUDE_PROJECT_DIR",
    "CLAUDE_SESSION_ID",
    "CLAUDE_EFFORT",
    "CLAUDE_PLUGIN_ROOT",
    "CLAUDE_PLUGIN_DATA",
];

/// What `${CLAUDE_*}` names stand for in one skill run.
pub struct SkillVars<'a> {
    pub skill_dir: &'a Path,
    pub project_dir: &'a Path,
    pub session_id: &'a str,
    pub effort: Option<Effort>,
    pub plugin_root: Option<&'a Path>,
}

impl SkillVars<'_> {
    fn value(&self, name: &str) -> Option<String> {
        match name {
            "CLAUDE_SKILL_DIR" => Some(self.skill_dir.display().to_string()),
            "CLAUDE_PROJECT_DIR" => Some(self.project_dir.display().to_string()),
            "CLAUDE_SESSION_ID" => Some(self.session_id.to_string()),
            "CLAUDE_EFFORT" => self.effort.map(|e| e.to_string()),
            "CLAUDE_PLUGIN_ROOT" => self.plugin_root.map(|p| p.display().to_string()),
            _ => None,
        }
    }
}

/// One left-to-right pass over the `${NAME}` spans of `text`. A span `resolve` declines, and an
/// unclosed `${`, stay byte for byte; a replacement is never scanned again.
fn scan(text: &str, mut resolve: impl FnMut(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("${") {
        out.push_str(&rest[..at]);
        let after = &rest[at + 2..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[at..]);
            rest = "";
            break;
        };
        match resolve(&after[..end]) {
            Some(value) => {
                out.push_str(&value);
                rest = &after[end + 1..];
            }
            None => {
                out.push_str("${");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `text` with the `${CLAUDE_*}` names `vars` can resolve replaced. A name it cannot resolve
/// (`CLAUDE_PLUGIN_ROOT` outside a plugin, `CLAUDE_EFFORT` with no effort set, any unknown
/// name) stays as written.
pub fn substitute_vars(text: &str, vars: &SkillVars<'_>) -> String {
    scan(text, |name| vars.value(name))
}

/// Whether `text` names any of the `${CLAUDE_*}` variables a skill can use.
pub fn has_var(text: &str) -> bool {
    let mut found = false;
    scan(text, |name| {
        found |= VAR_NAMES.contains(&name);
        None
    });
    found
}

const PLACEHOLDER_PATH: &str = "/placeholder";

/// `text` with every `${CLAUDE_*}` name replaced by a stand-in path, so an `allowed-tools`
/// entry can be parsed before the real values are known.
pub fn placeholder_form(text: &str) -> String {
    scan(text, |name| {
        VAR_NAMES
            .contains(&name)
            .then(|| PLACEHOLDER_PATH.to_string())
    })
}

/// Whether a substituted value could change what a rule matches or how it parses.
fn unsafe_in_rule(value: &str) -> bool {
    value
        .chars()
        .any(|c| matches!(c, '*' | '?' | '[' | ']' | '\\' | '"' | '\'' | '`') || c.is_whitespace())
}

/// The rule a variable `allowed-tools` entry stands for in this run, or why it cannot be lent.
/// Only shell-class rules are rendered: in a path rule a leading `/` anchors to the workspace
/// roots, so a substituted absolute path would not mean the filesystem path it names.
pub fn resolve_var_entry(entry: &str, vars: &SkillVars<'_>) -> Result<Rule, String> {
    let tool = entry.split('(').next().unwrap_or(entry).trim();
    if !is_shell_class(tool) {
        return Err(format!(
            "variables are only substituted in shell rules, not in `{tool}` rules"
        ));
    }
    let mut problem = None;
    let rendered = scan(entry, |name| {
        if !VAR_NAMES.contains(&name) {
            return None;
        }
        let Some(value) = vars.value(name) else {
            problem.get_or_insert(format!("`${{{name}}}` has no value here"));
            return None;
        };
        if unsafe_in_rule(&value) {
            problem.get_or_insert(format!(
                "`${{{name}}}` is `{value}`, which holds a character a rule cannot take safely"
            ));
        }
        Some(value)
    });
    if let Some(problem) = problem {
        return Err(problem);
    }
    let rule = parse_rule(&rendered).map_err(|e| crate::tools::error_chain::chain(&e))?;
    let expected =
        parse_rule(&placeholder_form(entry)).map_err(|e| crate::tools::error_chain::chain(&e))?;
    if is_wildcard_shell(&rule) != is_wildcard_shell(&expected) {
        return Err("the substituted rule is not the kind of rule the file declares".to_string());
    }
    Ok(rule)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Part {
    Text(String),
    /// A command the skill asks to have run before it is read.
    Command(String),
}

/// Cuts `body` at its `` !`command` `` spans and ```` ```! ```` blocks.
pub fn parts(body: &str) -> Vec<Part> {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut rest = body;
    while !rest.is_empty() {
        let at_line_start = text.is_empty() && out.is_empty() || text.ends_with('\n');
        if at_line_start
            && let Some(block) = rest.strip_prefix("```!")
            && let Some(end) = block.find("\n```")
        {
            if !text.is_empty() {
                out.push(Part::Text(std::mem::take(&mut text)));
            }
            out.push(Part::Command(block[..end].trim().to_string()));
            let after = &block[end + 4..];
            rest = after.strip_prefix('\n').unwrap_or(after);
            continue;
        }
        if let Some(inline) = rest.strip_prefix("!`")
            && let Some(end) = inline.find('`')
            && !inline[..end].contains('\n')
        {
            if !text.is_empty() {
                out.push(Part::Text(std::mem::take(&mut text)));
            }
            out.push(Part::Command(inline[..end].trim().to_string()));
            rest = &inline[end + 1..];
            continue;
        }
        let c = rest.chars().next().unwrap_or(' ');
        text.push(c);
        rest = &rest[c.len_utf8()..];
    }
    if !text.is_empty() {
        out.push(Part::Text(text));
    }
    out
}

/// The skills a session loaded, and what running one touches.
pub struct SkillRuntime {
    extensions: Arc<Live<Extensions>>,
    state: Arc<SessionState>,
    /// The registered, wrapped `shell` tool, so a skill's commands go through the gate.
    shell: Mutex<Option<DynamicTool>>,
    /// Whether commands in a repository's skills may run: the workspace was trusted, or the
    /// surface does not ask.
    project_commands: bool,
}

impl SkillRuntime {
    pub fn new(
        extensions: Arc<Live<Extensions>>,
        state: Arc<SessionState>,
        project_commands: bool,
    ) -> SkillRuntime {
        SkillRuntime {
            extensions,
            state,
            shell: Mutex::new(None),
            project_commands,
        }
    }

    pub fn set_shell(&self, shell: DynamicTool) {
        *lock(&self.shell, "skill shell") = Some(shell);
    }

    /// The skills as loaded now; a reload swaps them between turns.
    pub fn extensions(&self) -> Arc<Extensions> {
        self.extensions.get()
    }

    async fn run_command(&self, skill: &Skill, agent: &str, command: &str) -> String {
        if skill.scope == Scope::Project && !self.project_commands {
            return "[command not run: this project's executables are not trusted]".to_string();
        }
        if agent != crate::tools::gate::ROOT_AGENT
            && !self
                .state
                .agents()
                .tools_of(agent)
                .iter()
                .any(|tool| tool == "shell")
        {
            return "[command not run: this agent has no shell tool]".to_string();
        }
        let shell = lock(&self.shell, "skill shell").clone();
        let Some(shell) = shell else {
            return "[command not run: the shell tool is not available]".to_string();
        };
        let mut context = ToolContext::new();
        context
            .insert(AgentId(agent.to_string()))
            .expect("the agent id serializes");
        // The command's output is spliced into the skill's text, so it must end at the timeout
        // rather than move to the background and leave a note in its place.
        context
            .insert(NoPromote(true))
            .expect("the flag serializes");
        match shell
            .run_with(&mut context, json!({ "command": command }))
            .await
        {
            Ok(output) => {
                let text = output.render();
                // The shell tool ends its output with the exit code; a clean exit is not news.
                let text = text.trim_end();
                text.strip_suffix("[exit code 0]")
                    .unwrap_or(text)
                    .trim_end()
                    .to_string()
            }
            Err(error) => format!("[command failed: {}]", error.model_output().render().trim()),
        }
    }

    /// Lends `skill`'s rules to `agent` for the turn. An untrusted user skill lends all of its
    /// rules, as it always has. A plugin skill lends nothing until the user trusts this version
    /// of the file, and then only its specific rules; the wildcard shell rules of a trusted skill
    /// are never an allow in any mode and reach the guardian as context instead.
    /// Returns whether the user trusts this version of the skill.
    fn lend_rules(&self, skill: &Skill, agent: &str) -> bool {
        let extensions = self.extensions.get();
        let trusted = extensions.trust_state(skill) == TrustState::Trusted;
        let mut declared_rules = skill.declared_tools.clone();
        if skill.scope == Scope::User || skill.scope == Scope::Plugin && trusted {
            let scope = self.state.scope();
            let vars = self.vars(skill, &scope);
            for entry in &skill.var_entries {
                match resolve_var_entry(entry, &vars) {
                    Ok(rule) => declared_rules.push(rule),
                    Err(reason) => self
                        .state
                        .warn_skill_entry_refused(&skill.name, entry, &reason),
                }
            }
        }
        match skill.scope {
            Scope::User => {
                let rules = if skill.var_entries.is_empty() {
                    skill.allowed_tools.clone()
                } else {
                    declared_rules.clone()
                };
                if !rules.is_empty() {
                    self.state.grant_skill_rules(agent, rules);
                }
            }
            Scope::Plugin if trusted => {
                let specific = declared_rules
                    .iter()
                    .filter(|rule| !is_wildcard_shell(rule))
                    .cloned()
                    .collect::<Vec<_>>();
                if !specific.is_empty() {
                    self.state.grant_skill_rules(agent, specific);
                }
            }
            Scope::Plugin => {
                if !skill.declared_tools.is_empty() || !skill.var_entries.is_empty() {
                    let stale = extensions.trust_state(skill) == TrustState::Stale;
                    self.state.warn_skill_not_trusted(&skill.name, stale);
                }
            }
            Scope::Project => {}
        }
        if trusted {
            let declared: Vec<String> = declared_rules
                .iter()
                .filter(|rule| is_wildcard_shell(rule))
                .map(|rule| match &rule.specifier {
                    Some(specifier) => specifier.clone(),
                    None if is_shell_class(&rule.tool) => "*".to_string(),
                    None => rule.tool.clone(),
                })
                .collect();
            if !declared.is_empty() {
                self.state.note_trusted_skill(
                    agent,
                    TrustedSkillNote {
                        name: skill.name.clone(),
                        declared,
                    },
                );
            }
        }
        trusted
    }

    fn vars<'a>(
        &'a self,
        skill: &'a Skill,
        scope: &'a crate::tools::scope::Scope,
    ) -> SkillVars<'a> {
        SkillVars {
            skill_dir: skill.path.parent().unwrap_or(Path::new("")),
            project_dir: scope.primary(),
            session_id: &self.state.session_id,
            effort: self.state.effort(),
            plugin_root: skill.plugin_root.as_deref(),
        }
    }

    /// The text of skill `name` for `agent`: arguments substituted first, then its commands
    /// run, and its `allowed-tools` lent to `agent` until the turn ends. `by_model` is a call
    /// of the `skill` tool, which cannot reach a skill that is only for the user.
    pub async fn expand(
        &self,
        name: &str,
        arguments: &str,
        agent: &str,
        by_model: bool,
    ) -> Result<String, String> {
        let extensions = self.extensions.get();
        let Some(skill) = extensions.skill(name) else {
            let known: Vec<&str> = extensions
                .skills
                .iter()
                .filter(|s| !by_model || !s.disable_model_invocation)
                .map(|s| s.name.as_str())
                .collect();
            return Err(format!(
                "no skill named `{name}`; available: {}",
                if known.is_empty() {
                    "none".to_string()
                } else {
                    known.join(", ")
                }
            ));
        };
        if by_model && skill.disable_model_invocation {
            return Err(format!(
                "the skill `{name}` is for the user to run with /{name}; it cannot be loaded by the model"
            ));
        }
        let trusted = self.lend_rules(skill, agent);
        let scope = self.state.scope();
        let vars = self.vars(skill, &scope);
        let body = substitute_vars(&substitute(&skill.body, arguments), &vars);
        // A user-scope skill's trust state can be Stale, so `trusted` alone would wrongly exclude
        // it. The `!` commands are still unrun here, so their output never reaches the block.
        if !by_model && (skill.scope == Scope::User || (skill.scope == Scope::Plugin && trusted)) {
            self.state.note_invoked_skill(
                agent,
                InvokedSkill {
                    name: skill.name.clone(),
                    text: leading_chars(&body, INVOKED_SKILL_CHARS).to_string(),
                },
            );
        }
        let mut out = String::new();
        for part in parts(&body) {
            match part {
                Part::Text(text) => out.push_str(&text),
                Part::Command(command) => {
                    out.push_str(&self.run_command(skill, agent, &command).await)
                }
            }
        }
        Ok(format!(
            "Base directory for this skill: {}\n\n{}",
            vars.skill_dir.display(),
            out.trim()
        ))
    }
}

impl SkillSource for SkillRuntime {
    fn load<'a>(
        &'a self,
        name: &'a str,
        arguments: &'a str,
        agent: &'a str,
    ) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move { self.expand(name, arguments, agent, true).await })
    }
}

/// The skill list the system prompt carries: names and descriptions only, so the bodies load
/// only when asked for.
pub fn index(extensions: &Extensions) -> Option<String> {
    let lines: Vec<String> = extensions
        .skills
        .iter()
        .filter(|skill| !skill.disable_model_invocation)
        .map(|skill| {
            let description: String = skill
                .description
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(300)
                .collect();
            format!("- {}: {description}", skill.name)
        })
        .collect();
    if lines.is_empty() {
        return None;
    }
    Some(format!(
        "Skills you can load with the `skill` tool, each a set of instructions for a kind of task:\n{}",
        lines.join("\n")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_split_like_a_shell_would() {
        assert_eq!(
            split_arguments(r#"a "b c" 'd e' f"#),
            ["a", "b c", "d e", "f"]
        );
        assert!(split_arguments("   ").is_empty());
        assert_eq!(split_arguments("''"), [""]);
    }

    #[test]
    fn placeholders_are_replaced_and_positions_count_from_zero() {
        assert_eq!(
            substitute("Fix $ARGUMENTS now", "issue 12"),
            "Fix issue 12 now"
        );
        assert_eq!(substitute("$ARGUMENTS[1] then $0", "a b"), "b then a");
        assert_eq!(substitute("[$2]", "a b"), "[]");
        assert_eq!(substitute("$ARGUMENTS[5]x", "a"), "x");
    }

    #[test]
    fn a_body_with_no_placeholder_gets_the_arguments_appended() {
        assert_eq!(substitute("Do it.", "now"), "Do it.\n\nARGUMENTS: now");
        assert_eq!(substitute("Do it.", ""), "Do it.");
        assert_eq!(substitute("Cost is $5 or $", ""), "Cost is  or $");
    }

    #[test]
    fn substitution_comes_before_commands_so_arguments_land_in_them() {
        let body = substitute("Branch: !`git rev-parse $0`", "main");
        assert_eq!(
            parts(&body),
            [
                Part::Text("Branch: ".into()),
                Part::Command("git rev-parse main".into())
            ]
        );
    }

    fn vars<'a>(plugin_root: Option<&'a Path>, effort: Option<Effort>) -> SkillVars<'a> {
        SkillVars {
            skill_dir: Path::new("/s/dir"),
            project_dir: Path::new("/proj"),
            session_id: "sess-1",
            effort,
            plugin_root,
        }
    }

    #[test]
    fn every_known_variable_is_replaced() {
        let v = vars(Some(Path::new("/plug")), Some(Effort::Medium));
        assert_eq!(
            substitute_vars(
                "${CLAUDE_SKILL_DIR} ${CLAUDE_PROJECT_DIR} ${CLAUDE_SESSION_ID} ${CLAUDE_EFFORT} ${CLAUDE_PLUGIN_ROOT}",
                &v
            ),
            "/s/dir /proj sess-1 medium /plug"
        );
    }

    #[test]
    fn names_without_a_value_and_unknown_names_stay_as_written() {
        let v = vars(None, None);
        let text = "${CLAUDE_PLUGIN_ROOT} ${CLAUDE_EFFORT} ${CLAUDE_PLUGIN_DATA} ${CLAUDE_FOO} ${CLAUDE_SKILL_DIR";
        assert_eq!(substitute_vars(text, &v), text);
        assert_eq!(
            substitute_vars("a${CLAUDE_FOO}b${CLAUDE_SKILL_DIR}", &v),
            "a${CLAUDE_FOO}b/s/dir"
        );
    }

    #[test]
    fn a_substituted_value_is_not_scanned_again() {
        let v = SkillVars {
            skill_dir: Path::new("/a/${CLAUDE_PROJECT_DIR}"),
            ..vars(None, None)
        };
        assert_eq!(
            substitute_vars("${CLAUDE_SKILL_DIR}", &v),
            "/a/${CLAUDE_PROJECT_DIR}"
        );
    }

    #[test]
    fn arguments_go_first_and_a_placeholder_in_an_argument_stays_literal() {
        let v = vars(None, None);
        let text = substitute_vars(&substitute("$ARGUMENTS", "x${CLAUDE_SKILL_DIR}y $1"), &v);
        assert_eq!(text, "x/s/diry $1");
    }

    #[test]
    fn a_command_written_with_a_variable_reaches_parts_with_the_path() {
        let v = vars(None, None);
        let body = substitute_vars("Out: !`ls ${CLAUDE_SKILL_DIR}/x`", &v);
        assert_eq!(
            parts(&body),
            [
                Part::Text("Out: ".into()),
                Part::Command("ls /s/dir/x".into())
            ]
        );
    }

    #[test]
    fn a_variable_rule_is_resolved_only_for_shell_rules_and_safe_values() {
        let v = vars(Some(Path::new("/plug")), None);
        assert_eq!(
            resolve_var_entry("shell(echo ${CLAUDE_SKILL_DIR})", &v)
                .unwrap()
                .to_string(),
            "shell(echo /s/dir)"
        );
        assert!(resolve_var_entry("read(${CLAUDE_SKILL_DIR}/**)", &v).is_err());
        assert!(resolve_var_entry("shell(echo ${CLAUDE_EFFORT})", &v).is_err());
        assert!(resolve_var_entry("shell(echo ${CLAUDE_PLUGIN_DATA})", &v).is_err());
        let spaced = SkillVars {
            skill_dir: Path::new("/a b"),
            ..vars(None, None)
        };
        assert!(resolve_var_entry("shell(echo ${CLAUDE_SKILL_DIR})", &spaced).is_err());
        let none = vars(None, None);
        assert!(resolve_var_entry("shell(echo ${CLAUDE_PLUGIN_ROOT})", &none).is_err());
    }

    #[test]
    fn inline_and_fenced_commands_are_found() {
        let found = parts("a !`ls` b\n```!\nls -l\npwd\n```\nend");
        assert_eq!(
            found,
            [
                Part::Text("a ".into()),
                Part::Command("ls".into()),
                Part::Text(" b\n".into()),
                Part::Command("ls -l\npwd".into()),
                Part::Text("end".into()),
            ]
        );
        assert_eq!(parts("no !`unclosed"), [Part::Text("no !`unclosed".into())]);
    }
}
