//! The rows of installed plugins and registered marketplaces, built once for the `/plugins`
//! screen and the bare `/plugin` report. Pure: the caller reads the registry, the trust record
//! and the catalogs and passes them in.

use std::collections::BTreeMap;

use crate::agents::registry::TypeOrigin;
use crate::core::config::{Hooks, McpServer, Origin, Slot};
use crate::core::extensions::{Extensions, Scope};
use crate::core::plugins::{Catalog, Registry};
use crate::core::skill_trust::{TrustState, TrustedSkills};

/// How an entry's auto-update stands, once the per-entry opt-out and the global
/// `[plugins] auto_update` are both read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoUpdate {
    On,
    /// The entry itself opted out (`auto_update = false`).
    OffOptOut,
    /// The entry follows `[plugins] auto_update = false`.
    OffGlobal,
}

impl AutoUpdate {
    /// The effective state as the screen and the CLI show it.
    pub fn label(self) -> &'static str {
        match self {
            AutoUpdate::On => "on",
            AutoUpdate::OffOptOut => "off (opt-out)",
            AutoUpdate::OffGlobal => "off ([plugins] auto_update)",
        }
    }
}

/// The resulting effective state for an entry whose override is `override_value`, with the
/// global `[plugins] auto_update` as the caller read it.
pub fn effective_auto_update(override_value: Option<bool>, global: bool) -> AutoUpdate {
    if override_value == Some(false) {
        AutoUpdate::OffOptOut
    } else if global {
        AutoUpdate::On
    } else {
        AutoUpdate::OffGlobal
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ComponentCounts {
    pub skills: usize,
    pub agents: usize,
    pub styles: usize,
    pub hooks: usize,
    pub servers: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginData {
    pub plugins: Vec<PluginRow>,
    pub marketplaces: Vec<MarketplaceRow>,
    /// The skill-trust record could not be read, so every skill shows untrusted.
    pub trust_warning: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginRow {
    pub name: String,
    pub marketplace: String,
    pub source: String,
    pub pin: String,
    pub enabled: bool,
    pub auto_update: AutoUpdate,
    pub held_pin: Option<String>,
    pub staged_pin: Option<String>,
    pub counts: ComponentCounts,
    /// Loaded skills only; empty for a disabled plugin.
    pub skills: Vec<PluginSkillRow>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginSkillRow {
    pub name: String,
    pub description: String,
    /// From the record just read off disk: what the user is managing.
    pub trust: TrustState,
    /// What the running session honours until the next reload.
    pub in_session: TrustState,
    /// Declares `allowed-tools` or `${VAR}` entries; a display marker only.
    pub trustable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarketplaceRow {
    pub name: String,
    pub url: String,
    pub pin: String,
    pub auto_update: AutoUpdate,
    pub staged_pin: Option<String>,
    /// `None` when the catalog could not be read.
    pub offered: Option<Vec<OfferedPlugin>>,
    pub catalog_error: Option<String>,
    /// Installed plugin names from this marketplace.
    pub installed: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfferedPlugin {
    pub name: String,
    pub installed: bool,
}

/// Builds the rows the `/plugins` screen shows and the bare `/plugin` report prints. The
/// caller supplies the fresh trust record, its unreadable warning, the global auto-update
/// setting and each marketplace's catalog read.
#[allow(clippy::too_many_arguments)]
pub fn rows(
    registry: &Registry,
    extensions: &Extensions,
    hooks: &Hooks,
    servers: &BTreeMap<String, McpServer>,
    origins: &BTreeMap<String, Origin>,
    trusted: &TrustedSkills,
    trust_warning: Option<String>,
    global_auto_update: bool,
    catalogs: &BTreeMap<String, Result<Catalog, String>>,
) -> PluginData {
    let plugins = registry
        .plugin
        .iter()
        .map(|plugin| {
            let prefix = format!("{}:", plugin.name);
            let loaded_skills: Vec<PluginSkillRow> = extensions
                .skills
                .iter()
                .filter(|skill| skill.scope == Scope::Plugin && skill.name.starts_with(&prefix))
                .map(|skill| PluginSkillRow {
                    name: skill.name.clone(),
                    description: skill.description.clone(),
                    trust: trusted.state(&skill.name, skill.scope, &skill.digest),
                    in_session: extensions.trust_state(skill),
                    trustable: !skill.declared_tools.is_empty() || !skill.var_entries.is_empty(),
                })
                .collect();
            let skill_count = loaded_skills.len();
            let skills = if plugin.enabled {
                loaded_skills
            } else {
                Vec::new()
            };
            let agents = extensions
                .agent_types
                .iter()
                .filter(|agent| {
                    matches!(agent.origin, TypeOrigin::PluginFile(_))
                        && agent.name.starts_with(&prefix)
                })
                .count();
            let styles = extensions
                .output_styles
                .iter()
                .filter(|style| style.scope == Scope::Plugin && style.name.starts_with(&prefix))
                .count();
            let hook_count = hooks
                .all()
                .filter(|hook| hook.plugin.as_deref() == Some(plugin.name.as_str()))
                .count();
            let server_prefix = format!("plugin_{}_", plugin.name);
            let server_count = servers
                .keys()
                .filter(|name| {
                    name.starts_with(&server_prefix)
                        && origins
                            .get(*name)
                            .is_some_and(|origin| origin.slot == Slot::Plugin)
                })
                .count();
            PluginRow {
                name: plugin.name.clone(),
                marketplace: plugin.marketplace.clone(),
                source: plugin.source.clone(),
                pin: plugin.pin.clone(),
                enabled: plugin.enabled,
                auto_update: effective_auto_update(plugin.auto_update, global_auto_update),
                held_pin: plugin.held_pin.clone(),
                staged_pin: plugin.staged_pin.clone(),
                counts: ComponentCounts {
                    skills: skill_count,
                    agents,
                    styles,
                    hooks: hook_count,
                    servers: server_count,
                },
                skills,
            }
        })
        .collect();
    let marketplaces = registry
        .marketplace
        .iter()
        .map(|marketplace| {
            let installed: Vec<String> = registry
                .plugin
                .iter()
                .filter(|plugin| plugin.marketplace == marketplace.name)
                .map(|plugin| plugin.name.clone())
                .collect();
            let (offered, catalog_error) = match catalogs.get(&marketplace.name) {
                Some(Ok(catalog)) => (
                    Some(
                        catalog
                            .plugins
                            .iter()
                            .map(|plugin| OfferedPlugin {
                                name: plugin.name.clone(),
                                installed: installed.contains(&plugin.name),
                            })
                            .collect(),
                    ),
                    None,
                ),
                Some(Err(error)) => (None, Some(error.clone())),
                None => (None, Some("the catalog was not read".to_string())),
            };
            MarketplaceRow {
                name: marketplace.name.clone(),
                url: marketplace.url.clone(),
                pin: marketplace.pin.clone(),
                auto_update: effective_auto_update(marketplace.auto_update, global_auto_update),
                staged_pin: marketplace.staged_pin.clone(),
                offered,
                catalog_error,
                installed,
            }
        })
        .collect();
    PluginData {
        plugins,
        marketplaces,
        trust_warning,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::mode::ModeSetting;
    use crate::agents::registry::{AgentType, TypeOrigin};
    use crate::core::config::{Hook, HookEvent};
    use crate::core::extensions::{OutputStyle, Skill};
    use crate::core::plugins::{CatalogPlugin, CatalogSource, InstalledPlugin, MarketplaceEntry};
    use crate::core::skill_trust::{TrustFile, TrustRecord};
    use std::path::PathBuf;

    fn skill(name: &str, digest: &str, tools: bool) -> Skill {
        Skill {
            name: name.to_string(),
            description: format!("about {name}"),
            body: String::new(),
            argument_hint: None,
            user_invocable: true,
            disable_model_invocation: false,
            allowed_tools: Vec::new(),
            declared_tools: if tools {
                vec![crate::core::permission_rules::parse_rule("shell(git status)").unwrap()]
            } else {
                Vec::new()
            },
            var_entries: Vec::new(),
            plugin_root: None,
            digest: digest.to_string(),
            scope: Scope::Plugin,
            path: PathBuf::from(format!("/c/{name}/SKILL.md")),
        }
    }

    fn plugin(
        name: &str,
        enabled: bool,
        auto_update: Option<bool>,
        held: Option<&str>,
        staged: Option<&str>,
    ) -> InstalledPlugin {
        InstalledPlugin {
            name: name.to_string(),
            marketplace: "team".to_string(),
            source: format!("./plugins/{name}"),
            pin: format!("{name}-pin-one"),
            enabled,
            auto_update,
            held_pin: held.map(ToString::to_string),
            staged_pin: staged.map(ToString::to_string),
            ..Default::default()
        }
    }

    fn registry(plugins: Vec<InstalledPlugin>, market: Option<MarketplaceEntry>) -> Registry {
        Registry {
            marketplace: market.into_iter().collect(),
            plugin: plugins,
        }
    }

    fn trusted(records: Vec<TrustRecord>) -> TrustedSkills {
        TrustedSkills::from_file(TrustFile { skill: records })
    }

    fn catalog(names: &[&str]) -> Catalog {
        Catalog {
            name: "team".into(),
            plugins: names
                .iter()
                .map(|name| CatalogPlugin {
                    name: name.to_string(),
                    source: CatalogSource::Path(format!("./plugins/{name}")),
                    description: None,
                    version: None,
                })
                .collect(),
        }
    }

    #[test]
    fn counts_every_component_the_plugin_loads() {
        let mut extensions = Extensions::default();
        extensions.skills.push(skill("p:one", "sha256:a", false));
        extensions.skills.push(skill("p:two", "sha256:b", true));
        extensions
            .skills
            .push(skill("other:three", "sha256:c", false));
        extensions.agent_types.push(AgentType {
            name: "p:checker".into(),
            description: String::new(),
            prompt: None,
            tools: None,
            disallowed: Vec::new(),
            model: None,
            mode: ModeSetting::Inherit,
            effort: None,
            origin: TypeOrigin::PluginFile(PathBuf::from("/c/p/agents/checker.md")),
            inherits_context: false,
        });
        extensions.output_styles.push(OutputStyle {
            name: "p:tone".into(),
            description: String::new(),
            body: String::new(),
            scope: Scope::Plugin,
            path: PathBuf::from("/c/p/output-styles/tone.md"),
        });
        let mut hooks = Hooks::default();
        let mut hook = Hook::command(None, "check.sh");
        hook.plugin = Some("p".into());
        hooks.list_mut(HookEvent::PreToolUse).push(hook);
        let servers = BTreeMap::from([(
            "plugin_p_srv".to_string(),
            McpServer {
                command: Some("srv".to_string()),
                args: None,
                env_vars: None,
                env: None,
                url: None,
                headers: None,
                headers_helper: None,
                expand: false,
            },
        )]);
        let origins = BTreeMap::from([(
            "plugin_p_srv".to_string(),
            Origin {
                slot: Slot::Plugin,
                user_trust: false,
            },
        )]);
        let data = rows(
            &registry(vec![plugin("p", true, None, None, None)], None),
            &extensions,
            &hooks,
            &servers,
            &origins,
            &trusted(Vec::new()),
            None,
            true,
            &BTreeMap::new(),
        );
        let row = &data.plugins[0];
        assert_eq!(
            row.counts,
            ComponentCounts {
                skills: 2,
                agents: 1,
                styles: 1,
                hooks: 1,
                servers: 1
            }
        );
        assert_eq!(row.skills.len(), 2);
        assert_eq!(row.skills[0].description, "about p:one");
        assert!(row.skills[1].trustable);
        assert!(!row.skills[0].trustable);
    }

    #[test]
    fn a_disabled_plugin_has_no_skill_rows() {
        let mut extensions = Extensions::default();
        extensions.skills.push(skill("p:one", "sha256:a", false));
        let data = rows(
            &registry(vec![plugin("p", false, None, None, None)], None),
            &extensions,
            &Hooks::default(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &trusted(Vec::new()),
            None,
            true,
            &BTreeMap::new(),
        );
        assert!(data.plugins[0].skills.is_empty());
        assert_eq!(data.plugins[0].counts.skills, 1);
    }

    #[test]
    fn held_and_staged_pins_are_carried_through() {
        let data = rows(
            &registry(
                vec![plugin(
                    "p",
                    true,
                    None,
                    Some("held-pin"),
                    Some("staged-pin"),
                )],
                None,
            ),
            &Extensions::default(),
            &Hooks::default(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &trusted(Vec::new()),
            None,
            true,
            &BTreeMap::new(),
        );
        let row = &data.plugins[0];
        assert_eq!(row.held_pin.as_deref(), Some("held-pin"));
        assert_eq!(row.staged_pin.as_deref(), Some("staged-pin"));
        assert_eq!(row.pin, "p-pin-one");
    }

    #[test]
    fn auto_update_reports_the_effective_state_for_either_global() {
        let cases = [
            (None, true, AutoUpdate::On),
            (None, false, AutoUpdate::OffGlobal),
            (Some(false), true, AutoUpdate::OffOptOut),
            (Some(false), false, AutoUpdate::OffOptOut),
            (Some(true), true, AutoUpdate::On),
            (Some(true), false, AutoUpdate::OffGlobal),
        ];
        for (override_value, global, expected) in cases {
            assert_eq!(effective_auto_update(override_value, global), expected);
            let data = rows(
                &registry(
                    vec![plugin("p", true, override_value, None, None)],
                    Some(MarketplaceEntry {
                        name: "team".into(),
                        url: "u".into(),
                        pin: "m-pin".into(),
                        auto_update: override_value,
                        staged_pin: None,
                    }),
                ),
                &Extensions::default(),
                &Hooks::default(),
                &BTreeMap::new(),
                &BTreeMap::new(),
                &trusted(Vec::new()),
                None,
                global,
                &BTreeMap::new(),
            );
            assert_eq!(data.plugins[0].auto_update, expected);
            assert_eq!(data.marketplaces[0].auto_update, expected);
        }
    }

    #[test]
    fn trust_state_comes_from_the_fresh_record_and_in_session_may_differ() {
        let mut extensions = Extensions::default();
        extensions.skills.push(skill("p:one", "sha256:new", false));
        // The session loaded the record before it changed: nothing trusted there.
        let fresh = trusted(vec![TrustRecord {
            name: "p:one".into(),
            digest: "sha256:new".into(),
            tools: Vec::new(),
            commands: Vec::new(),
        }]);
        let data = rows(
            &registry(vec![plugin("p", true, None, None, None)], None),
            &extensions,
            &Hooks::default(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &fresh,
            Some("trust record unreadable".into()),
            true,
            &BTreeMap::new(),
        );
        let row = &data.plugins[0];
        assert_eq!(row.skills[0].trust, TrustState::Trusted);
        assert_eq!(row.skills[0].in_session, TrustState::Untrusted);
        assert_eq!(
            data.trust_warning.as_deref(),
            Some("trust record unreadable")
        );

        let stale = trusted(vec![TrustRecord {
            name: "p:one".into(),
            digest: "sha256:old".into(),
            tools: Vec::new(),
            commands: Vec::new(),
        }]);
        let data = rows(
            &registry(vec![plugin("p", true, None, None, None)], None),
            &extensions,
            &Hooks::default(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &stale,
            None,
            true,
            &BTreeMap::new(),
        );
        assert_eq!(data.plugins[0].skills[0].trust, TrustState::Stale);
    }

    #[test]
    fn the_catalog_marks_installed_plugins_and_carries_a_read_error() {
        let mut catalogs = BTreeMap::new();
        catalogs.insert("team".to_string(), Ok(catalog(&["p", "q"])));
        let data = rows(
            &registry(
                vec![plugin("p", true, None, None, None)],
                Some(MarketplaceEntry {
                    name: "team".into(),
                    url: "unused".into(),
                    pin: "m-pin".into(),
                    auto_update: None,
                    staged_pin: None,
                }),
            ),
            &Extensions::default(),
            &Hooks::default(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &trusted(Vec::new()),
            None,
            true,
            &catalogs,
        );
        let row = &data.marketplaces[0];
        assert_eq!(row.installed, ["p"]);
        let offered = row.offered.as_ref().unwrap();
        assert!(offered[0].installed);
        assert!(!offered[1].installed);
        assert!(row.catalog_error.is_none());

        catalogs.insert("team".to_string(), Err("cannot read it".into()));
        let data = rows(
            &registry(
                vec![],
                Some(MarketplaceEntry {
                    name: "team".into(),
                    url: "unused".into(),
                    pin: "m-pin".into(),
                    auto_update: None,
                    staged_pin: None,
                }),
            ),
            &Extensions::default(),
            &Hooks::default(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &trusted(Vec::new()),
            None,
            true,
            &catalogs,
        );
        let row = &data.marketplaces[0];
        assert!(row.offered.is_none());
        assert_eq!(row.catalog_error.as_deref(), Some("cannot read it"));
    }
}
