use crate::core::gate::Rules;
use crate::tools::gate::CallView;
use crate::tools::preclassify::{Environment, analyze};
use crate::tools::risk::RiskClass;
use crate::tools::scope::{Located, Scope, ScopeError, is_external_read, is_external_write};
use serde_json::Value;
use std::path::Path;

use crate::core::adjudication::{self};
use crate::core::config::PermissionMode;
use crate::core::floor;
use crate::core::permission_rules::{
    CallContext, Posture, SourcedRule, is_broad_code_execution, matches,
};
use crate::core::tier::Tier;

use super::*;

/// The file-tool calls a read-only shell command stands for: every path the pre-classifier
/// validated as a `read` of it, and as the matching `ls`/`grep` when the
/// command is one. Words that are not paths only cause an extra look at the rules.
pub(super) fn ruled_hit<'a>(
    list: impl IntoIterator<Item = &'a SourcedRule>,
    reads: &[(&'static str, Value)],
    scope: &Scope,
    home: Option<&std::path::Path>,
    posture: Posture,
) -> Option<&'a SourcedRule> {
    list.into_iter().find(|r| {
        reads.iter().any(|(tool, args)| {
            let ctx = CallContext {
                tool,
                args,
                scope,
                home,
            };
            matches(&r.rule, &ctx, posture)
        })
    })
}

/// The file tools whose rules govern a read-only command's path operands.
pub(super) fn read_tools(program: &str) -> &'static [&'static str] {
    match program.rsplit(['/', '\\']).next().unwrap_or("") {
        "ls" => &["read", "ls"],
        "grep" | "rg" => &["read", "grep"],
        _ => &["read"],
    }
}

pub(super) fn ruled_read_calls(
    command: &str,
    paths: &[String],
    cwd: Option<&str>,
    scope: &Scope,
) -> Vec<(&'static str, Value)> {
    let Some(argv) = analyze(command).simple else {
        return Vec::new();
    };
    let base = match cwd {
        Some(cwd) => scope.resolved(cwd),
        None => scope.primary().to_path_buf(),
    };
    let tools = read_tools(&argv[0]);
    let mut calls = Vec::new();
    for candidate in paths {
        let path = base.join(candidate).to_string_lossy().into_owned();
        for tool in tools {
            calls.push((*tool, serde_json::json!({ "path": path })));
        }
    }
    calls
}

/// The operands of a pre-classified read-only command that name a credential file, each with
/// the pattern it matched and the read calls synthesized for it alone. `ls` lists names only.
pub(super) fn secret_read_calls(
    command: &str,
    paths: &[String],
    cwd: Option<&str>,
    scope: &Scope,
) -> Vec<(String, Vec<(&'static str, Value)>)> {
    let Some(argv) = analyze(command).simple else {
        return Vec::new();
    };
    if argv[0].rsplit(['/', '\\']).next() == Some("ls") {
        return Vec::new();
    }
    paths
        .iter()
        .filter_map(|path| {
            let calls = ruled_read_calls(command, std::slice::from_ref(path), cwd, scope);
            let given = calls.first()?.1.get("path")?.as_str()?;
            let pattern = floor::secret_path(scope, given)?;
            Some((pattern, calls))
        })
        .collect()
}

/// Read-only tools that take no path, so there is nothing for containment to check: the skill
/// loader, the question dialog and the task list.
pub(super) fn names_no_path(tool: &str) -> bool {
    crate::tools::descriptor::find(tool).is_some_and(|d| d.path_free)
}

/// What the steps of `evaluate` share: the call, the rules, and the state later steps read back.
struct Eval<'a> {
    call: &'a CallView<'a>,
    judged: &'a Value,
    cx: &'a CallCtx<'a>,
    hook: &'a HookOutcome,
    scope: &'a Scope,
    rules: &'a Rules,
    home: Option<&'a Path>,
    ctx: CallContext<'a>,
    allow_ctx: CallContext<'a>,
    located: Result<Located, ScopeError>,
    secret_note: Option<String>,
    edit_class: bool,
    mode: PermissionMode,
}

impl Eval<'_> {
    fn needs_approval(&self) -> Prompt {
        Prompt {
            tier: Tier::Mode,
            rule: None,
            reason: self
                .secret_note
                .clone()
                .unwrap_or_else(|| "it needs the user's approval".to_string()),
            forced: false,
        }
    }
}

impl PermissionPipeline {
    /// The verdict for one call, with no side effects. `judged` is the post-hook form the
    /// floor's deny and ask rules see, so a rule for the path as written keeps matching;
    /// `cx.args` is the resolved execution form every allow returns.
    pub(super) fn evaluate(
        &self,
        call: &CallView<'_>,
        judged: &Value,
        cx: &CallCtx<'_>,
        hook: &HookOutcome,
        mode: PermissionMode,
    ) -> Verdict {
        let scope = self.state.scope();
        let rules = self.state.rules();
        let home = self.state.home.as_deref();
        let mut ev = Eval {
            call,
            judged,
            cx,
            hook,
            scope: &scope,
            rules: &rules,
            home,
            ctx: CallContext {
                tool: call.tool,
                args: judged,
                scope: &scope,
                home,
            },
            allow_ctx: CallContext {
                tool: call.tool,
                args: &cx.args,
                scope: &scope,
                home,
            },
            // Pure, so computing it before the steps that do not read it changes nothing.
            located: scope.locate(call.tool, judged),
            secret_note: None,
            edit_class: call.risk == RiskClass::WorkspaceWrite,
            mode,
        };

        if let Some(verdict) = self.eval_hook_deny(&ev) {
            return verdict;
        }
        if let Some(verdict) = self.eval_deny_rules(&ev) {
            return verdict;
        }
        if let Some(verdict) = self.eval_child_restriction(&ev) {
            return verdict;
        }
        if let Some(verdict) = self.eval_forced_ask(&ev) {
            return verdict;
        }
        if let Some(verdict) = self.eval_protected_path(&ev) {
            return verdict;
        }
        if let Some(verdict) = self.eval_memory_store(&ev) {
            return verdict;
        }
        if let Some(verdict) = self.eval_arg_error(&ev) {
            return verdict;
        }
        self.eval_secret_read_note(&mut ev);
        if let Some(verdict) = self.eval_read_only(&ev) {
            return verdict;
        }
        if let Some(verdict) = self.eval_read_only_spawn(&ev) {
            return verdict;
        }
        if let Some(verdict) = self.eval_preclassifier(&mut ev) {
            return verdict;
        }
        if let Some(verdict) = self.eval_allow_rules(&ev) {
            return verdict;
        }
        if let Some(verdict) = self.eval_hook_allow(&ev) {
            return verdict;
        }
        if let Some(verdict) = self.eval_containment(&ev) {
            return verdict;
        }
        if let Some(verdict) = self.eval_coordination(&ev) {
            return verdict;
        }
        if let Some(verdict) = self.eval_bug_draft(&ev) {
            return verdict;
        }
        if let Some(verdict) = self.eval_spawn(&ev) {
            return verdict;
        }
        self.eval_mode_default(&ev)
    }

    fn eval_hook_deny(&self, ev: &Eval<'_>) -> Option<Verdict> {
        if let Some((id, reason)) = &ev.hook.deny {
            let why = match reason {
                Some(reason) => format!("the pre_tool_use hook `{id}` forbids it ({reason})"),
                None => format!("the pre_tool_use hook `{id}` forbids it"),
            };
            return Some(Verdict::Deny {
                tier: Tier::Hook,
                rule: Some(id.clone()),
                why,
                converted: None,
            });
        }
        None
    }

    fn eval_deny_rules(&self, ev: &Eval<'_>) -> Option<Verdict> {
        if let Some(rule) = ev
            .rules
            .deny
            .iter()
            .find(|r| matches(&r.rule, &ev.ctx, Posture::Deny))
        {
            return Some(Verdict::Deny {
                tier: Tier::DenyRule,
                rule: Some(rule.label()),
                why: format!("the permission rule `{}` forbids it", rule.label()),
                converted: None,
            });
        }
        None
    }

    fn eval_child_restriction(&self, ev: &Eval<'_>) -> Option<Verdict> {
        if let Some(why) = self.state.child_restriction(ev.call.agent, &ev.ctx) {
            return Some(Verdict::Deny {
                tier: Tier::DenyRule,
                rule: Some("agent tools".to_string()),
                why,
                converted: None,
            });
        }
        None
    }

    fn eval_forced_ask(&self, ev: &Eval<'_>) -> Option<Verdict> {
        let forced_ask = ev
            .rules
            .ask
            .iter()
            .find(|r| matches(&r.rule, &ev.ctx, Posture::Ask))
            .map(|r| {
                let rule = r.label();
                let reason = format!("`{rule}` asks for approval before this runs");
                (Tier::AskRule, rule, reason)
            })
            .or_else(|| {
                ev.call.requires_user_interaction.then(|| {
                    (
                        Tier::AskRule,
                        crate::tools::mcp::REQUIRES_USER_INTERACTION.to_string(),
                        "the MCP server requires a person's approval for every call of this tool"
                            .to_string(),
                    )
                })
            })
            .or_else(|| {
                ev.hook.ask.clone().map(|id| {
                    let reason = format!("`{id}` asks for approval before this runs");
                    (Tier::Hook, id, reason)
                })
            });
        if let Some((tier, rule, reason)) = forced_ask {
            return Some(self.would_prompt(
                ev.mode,
                Prompt {
                    tier,
                    reason,
                    rule: Some(rule),
                    forced: true,
                },
            ));
        }
        None
    }

    fn eval_protected_path(&self, ev: &Eval<'_>) -> Option<Verdict> {
        let tool = ev.call.tool;
        let args = &ev.cx.args;
        if ev.cx.arg_error.is_none()
            && matches!(tool, "edit" | "write" | "notebook_edit")
            && let Some(found) =
                floor::protected_path(ev.scope, ev.home, &self.state.protected_dirs, args)
        {
            // In `auto` the guardian takes the place of the forced prompt. An in-root path
            // is one the file tool can reach at all; an external one has a write fallback
            // that can, and both leave the protection policy to the floor in the asking
            // modes and to the guardian in `auto`.
            if ev.mode == PermissionMode::Auto
                && (ev.scope.locate(tool, args).is_ok() || is_external_write(tool))
            {
                return Some(Verdict::Guardian);
            }
            return Some(self.would_prompt(
                ev.mode,
                Prompt {
                    tier: Tier::ProtectedPath,
                    reason: format!("it writes a protected location ({found})"),
                    rule: Some(found),
                    forced: true,
                },
            ));
        }
        None
    }

    fn eval_memory_store(&self, ev: &Eval<'_>) -> Option<Verdict> {
        // The memory tool writes the session's store without naming a path, so the floor
        // above cannot see it; it takes the store's protected-path outcome here instead,
        // before any allow rule or hook allow — a raw write to the store cannot be
        // allow-ruled past the floor either. `auto` (and AFK, which routes like it) reaches
        // the guardian; the asking modes keep the protected prompt.
        if ev.call.tool == "memory" && self.state.memory_root.is_some() {
            if matches!(ev.mode, PermissionMode::Auto | PermissionMode::Afk) {
                return Some(Verdict::Guardian);
            }
            return Some(self.would_prompt(
                ev.mode,
                Prompt {
                    tier: Tier::ProtectedPath,
                    reason: "it writes a protected location (the memory store)".to_string(),
                    rule: None,
                    forced: true,
                },
            ));
        }
        None
    }

    fn eval_arg_error(&self, ev: &Eval<'_>) -> Option<Verdict> {
        // Unusable out-of-root file arguments end here, after the floor: they are never
        // put to a human or the guardian.
        if let Some(why) = &ev.cx.arg_error {
            return Some(Verdict::Deny {
                tier: Tier::Mode,
                rule: None,
                why: format!("its arguments could not be read ({why})"),
                converted: None,
            });
        }
        None
    }

    fn eval_secret_read_note(&self, ev: &mut Eval<'_>) {
        // A credential file read leaves both containment skips: the call goes on to allow rules,
        // hooks and the mode, so a human or the guardian sees it unless an allow rule says so.
        if ev.call.risk == RiskClass::ReadOnly
            && matches!(ev.call.tool, "read" | "grep" | "lsp")
            && let Some(given) = ev.judged.get("path").and_then(Value::as_str)
            && let Some(pattern) = floor::secret_path(ev.scope, given)
        {
            ev.secret_note = Some(format!("it reads a secret file ({pattern})"));
        }
    }

    fn eval_read_only(&self, ev: &Eval<'_>) -> Option<Verdict> {
        if ev.call.risk == RiskClass::ReadOnly
            && ev.secret_note.is_none()
            && (ev.located.is_ok() || names_no_path(ev.call.tool))
        {
            return Some(Verdict::Allow {
                tier: Tier::ReadOnlyFastPath,
                rule: None,
            });
        }
        None
    }

    fn eval_read_only_spawn(&self, ev: &Eval<'_>) -> Option<Verdict> {
        // The child's toolset is enforced by Fontaine and every call it makes is gated, so a
        // spawn of a type that can only read is contained like a read.
        if ev.call.tool == "agent"
            && adjudication::spawn_changes_state(
                &self.state.agent_types(),
                self.state.agents().known_tools_of(ev.call.agent).as_deref(),
                &ev.cx.args,
            )
            .is_some_and(|changes_state| !changes_state)
        {
            return Some(Verdict::Allow {
                tier: Tier::ReadOnlyFastPath,
                rule: None,
            });
        }
        None
    }

    fn eval_preclassifier(&self, ev: &mut Eval<'_>) -> Option<Verdict> {
        let call = ev.call;
        let (scope, rules, home, mode) = (ev.scope, ev.rules, ev.home, ev.mode);
        let args = &ev.cx.args;
        // Only `shell` is classified here: a monitor is a long-lived watcher whose command the
        // read-only table says nothing about, so it needs a `Monitor` allow rule or the guardian.
        if call.tool == "shell"
            && let Some(command) = args.get("command").and_then(Value::as_str)
        {
            let env = Environment {
                scope,
                cwd: args.get("cwd").and_then(Value::as_str),
            };
            if let Some(paths) = self.preclassifier.read_paths(command, &env) {
                // The read-only commands read the paths they are given, so the file-read rules
                // apply to those paths as they would to the read tool.
                let reads = ruled_read_calls(command, &paths, env.cwd, scope);
                if let Some(rule) = ruled_hit(&rules.deny, &reads, scope, home, Posture::Deny) {
                    return Some(Verdict::Deny {
                        tier: Tier::DenyRule,
                        rule: Some(rule.label()),
                        why: format!("the permission rule `{}` forbids it", rule.label()),
                        converted: None,
                    });
                }
                if let Some(why) = self.restricted_read(call.agent, &reads, scope, home) {
                    return Some(Verdict::Deny {
                        tier: Tier::DenyRule,
                        rule: Some("agent tools".to_string()),
                        why,
                        converted: None,
                    });
                }
                if let Some(rule) = ruled_hit(&rules.ask, &reads, scope, home, Posture::Ask) {
                    let rule = rule.label();
                    return Some(self.would_prompt(
                        mode,
                        Prompt {
                            tier: Tier::AskRule,
                            reason: format!("`{rule}` asks for approval before this runs"),
                            rule: Some(rule),
                            forced: true,
                        },
                    ));
                }
                let secrets = secret_read_calls(command, &paths, env.cwd, scope);
                if secrets.is_empty() {
                    // Hooks do not run on the calls built above, so a hook that names a file
                    // read must not be bypassed by the fast path: the call goes on to the
                    // rules and the mode.
                    if !self.hooks_name_file_reads() {
                        return Some(Verdict::Allow {
                            tier: Tier::Tier05,
                            rule: None,
                        });
                    }
                } else {
                    // Every secret operand needs an allow of its own: one rule matching a plain
                    // operand must not vouch for the secret next to it.
                    let grants = self.state.skill_grants(call.agent);
                    let allows = rules.allow.iter().chain(grants.iter());
                    let mut restored = None;
                    for (_, calls) in &secrets {
                        match ruled_hit(allows.clone(), calls, scope, home, Posture::Allow) {
                            Some(rule) => restored = Some(rule.label()),
                            None => {
                                restored = None;
                                break;
                            }
                        }
                    }
                    if restored.is_some() {
                        return Some(Verdict::Allow {
                            tier: Tier::AllowRule,
                            rule: restored,
                        });
                    }
                    ev.secret_note = Some(format!("it reads a secret file ({})", secrets[0].0));
                }
            }
        }
        None
    }

    fn eval_allow_rules(&self, ev: &Eval<'_>) -> Option<Verdict> {
        let mode = ev.mode;
        // `auto` sets broad code-execution rules aside for as long as it is on: a blanket
        // `shell` or `python *` grant would otherwise run anything past the guardian.
        let suspended = |rule: &SourcedRule| {
            mode == PermissionMode::Auto && is_broad_code_execution(&rule.rule)
        };
        let skill_grants = self.state.skill_grants(ev.call.agent);
        if let Some(rule) = ev
            .rules
            .allow
            .iter()
            .chain(skill_grants.iter())
            .find(|r| !suspended(r) && matches(&r.rule, &ev.allow_ctx, Posture::Allow))
        {
            return Some(Verdict::Allow {
                tier: Tier::AllowRule,
                rule: Some(rule.label()),
            });
        }
        None
    }

    fn eval_hook_allow(&self, ev: &Eval<'_>) -> Option<Verdict> {
        if let Some((id, narrow, matcher)) = &ev.hook.allow
            && (ev.mode != PermissionMode::Auto || *narrow)
        {
            // The allow vouches for the target it saw: a hook that allowed the written path
            // must not approve a call the resolution no longer covers, so an allow that no
            // longer matches falls through to the mode.
            let still_covers = matcher
                .as_ref()
                .is_none_or(|rule| matches(rule, &ev.allow_ctx, Posture::Allow));
            if still_covers {
                return Some(Verdict::Allow {
                    tier: Tier::Hook,
                    rule: Some(id.clone()),
                });
            }
        }
        None
    }

    fn eval_containment(&self, ev: &Eval<'_>) -> Option<Verdict> {
        let (call, tool) = (ev.call, ev.call.tool);
        let outside = match &ev.located {
            // Model-facing text; the scope error has no source. The containment hard deny
            // survives only for tools with no external route (`lsp`); an out-of-root write
            // follows the mode like an out-of-root read, and `shell`/`powershell` are
            // `Arbitrary` and never reach this branch. A path-free tool (`memory`) names
            // nothing for containment to check either, so its locate error denies nothing
            // here: the call falls through to the mode dispatch exactly as its descriptor
            // row intends — the guardian in `auto`, a prompt in the asking modes.
            Err(e)
                if call.risk != RiskClass::Arbitrary
                    && !is_external_read(tool)
                    && !is_external_write(tool)
                    && !names_no_path(tool) =>
            {
                let mut why = match &self.state.scratch {
                    Some(scratch) => format!(
                        "{e}; file tools work inside the workspace roots only. Put temporary files in the session scratch directory {} (or add a root with /add-dir)",
                        scratch.display()
                    ),
                    None => format!(
                        "{e}; file tools work inside the workspace roots only (add one with /add-dir)"
                    ),
                };
                if let Some(memory) = &self.state.memory_root {
                    why.push_str(&format!(
                        ". Notes for later sessions go in the memory directory {}",
                        memory.display()
                    ));
                }
                Some(why)
            }
            _ => None,
        };
        // The tool refuses an out-of-scope path whatever the answer, so asking would only offer
        // grants that cannot take effect.
        if let Some(why) = outside
            && ev.mode != PermissionMode::DontAsk
        {
            return Some(Verdict::Deny {
                tier: Tier::Mode,
                rule: None,
                why,
                converted: None,
            });
        }
        None
    }

    fn eval_coordination(&self, ev: &Eval<'_>) -> Option<Verdict> {
        // The tree's own messaging and board reach nothing outside it, and every call its agents
        // make is gated, so no mode needs a verdict or a prompt for them (`dontAsk` included, or an
        // unattended team run could never talk).
        if crate::tools::descriptor::is_coordination(ev.call.tool) {
            return Some(Verdict::Allow {
                tier: Tier::Coordination,
                rule: None,
            });
        }
        None
    }

    fn eval_bug_draft(&self, ev: &Eval<'_>) -> Option<Verdict> {
        // Writes only a redacted local draft; submission stays with the human.
        if ev.call.tool == crate::tools::descriptor::DRAFT_BUG_REPORT {
            return Some(Verdict::Allow {
                tier: Tier::BugDraft,
                rule: None,
            });
        }
        None
    }

    fn eval_spawn(&self, ev: &Eval<'_>) -> Option<Verdict> {
        // Every call the child makes is gated on its own way out and its mode is never looser
        // than the parent's, so judging the spawn's prompt with a model would only repeat that
        // coverage, at the point the user just asked for the spawn.
        if ev.call.tool == "agent" {
            return Some(match ev.mode {
                PermissionMode::Auto | PermissionMode::Afk => Verdict::Allow {
                    tier: Tier::Spawn,
                    rule: None,
                },
                PermissionMode::Manual | PermissionMode::AcceptEdits => {
                    self.would_prompt(ev.mode, ev.needs_approval())
                }
                PermissionMode::DontAsk => Verdict::Deny {
                    tier: Tier::DontAsk,
                    rule: None,
                    why: "dontAsk mode only runs calls that are pre-approved".to_string(),
                    converted: None,
                },
            });
        }
        None
    }

    fn eval_mode_default(&self, ev: &Eval<'_>) -> Verdict {
        let mode = ev.mode;
        match mode {
            PermissionMode::DontAsk => Verdict::Deny {
                tier: Tier::DontAsk,
                rule: None,
                why: "dontAsk mode only runs calls that are pre-approved".to_string(),
                converted: None,
            },
            PermissionMode::Manual => self.would_prompt(mode, ev.needs_approval()),
            PermissionMode::Auto | PermissionMode::Afk => {
                match self.unjudged_edit(ev.call, &ev.cx.args) {
                    Some(tier) => Verdict::Allow { tier, rule: None },
                    None => Verdict::Guardian,
                }
            }
            PermissionMode::AcceptEdits => {
                if ev.edit_class && ev.located.is_ok() {
                    Verdict::Allow {
                        tier: Tier::Mode,
                        rule: None,
                    }
                } else {
                    self.would_prompt(mode, ev.needs_approval())
                }
            }
        }
    }
}
