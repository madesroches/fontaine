//! What the skills run this turn lend each agent: the rules, the trusted-skill notes the guardian
//! reads, the skill the user invoked, and the memory of which skills the human was warned about.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use crate::core::permission_rules::{Rule, RuleSource, SourcedRule};
use crate::guardian::InvokedSkill;
use crate::tools::lock::lock;

/// A trusted skill active for an agent: its name and the wildcard shell rules it declares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustedSkillNote {
    pub name: String,
    pub declared: Vec<String>,
}

/// What the skills run this turn lend each agent, and which skills the human was already warned
/// about. Everything but the warnings ends with the user turn.
#[derive(Default)]
pub struct SkillGrants {
    grants: Mutex<HashMap<String, Vec<SourcedRule>>>,
    notes: Mutex<HashMap<String, Vec<TrustedSkillNote>>>,
    invoked: Mutex<HashMap<String, InvokedSkill>>,
    /// Skills the human was told lend nothing, so a session says it once per skill.
    warned: Mutex<HashSet<String>>,
}

impl SkillGrants {
    /// Lets `agent` use the rules a skill carries until the end of the user turn. The invoking
    /// agent only: a subagent it spawns holds none of them.
    pub fn grant(&self, agent: &str, rules: Vec<Rule>) {
        let mut grants = lock(&self.grants, "skill grants");
        let held = grants.entry(agent.to_string()).or_default();
        for rule in rules {
            let rule = SourcedRule::new(rule, RuleSource::Skill);
            if !held.contains(&rule) {
                held.push(rule);
            }
        }
    }

    pub fn grants(&self, agent: &str) -> Vec<SourcedRule> {
        lock(&self.grants, "skill grants")
            .get(agent)
            .cloned()
            .unwrap_or_default()
    }

    /// Tells the guardian, for `agent` until the turn ends, that a skill the user trusted is
    /// active and declares wildcard shell rules. Context only: it allows nothing.
    pub fn note_trusted(&self, agent: &str, note: TrustedSkillNote) {
        let mut notes = lock(&self.notes, "skill notes");
        let held = notes.entry(agent.to_string()).or_default();
        if !held.contains(&note) {
            held.push(note);
        }
    }

    pub fn trusted_notes(&self, agent: &str) -> Vec<TrustedSkillNote> {
        lock(&self.notes, "skill notes")
            .get(agent)
            .cloned()
            .unwrap_or_default()
    }

    /// Records the skill the user ran for `agent` until the turn ends; a later one in the same
    /// turn replaces it. The guardian reads it as the user's own instruction.
    pub fn note_invoked(&self, agent: &str, skill: InvokedSkill) {
        lock(&self.invoked, "invoked skill").insert(agent.to_string(), skill);
    }

    pub fn invoked(&self, agent: &str) -> Option<InvokedSkill> {
        lock(&self.invoked, "invoked skill").get(agent).cloned()
    }

    /// True the first time `key` is seen, so each warning is said once per session.
    pub(super) fn first_warning(&self, key: String) -> bool {
        lock(&self.warned, "skill warning").insert(key)
    }

    /// A user turn ended: the rules skills lent for it end too. The warnings outlive it.
    pub fn end_turn(&self) {
        lock(&self.grants, "skill grants").clear();
        lock(&self.notes, "skill notes").clear();
        lock(&self.invoked, "invoked skill").clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::permission_rules::parse_rule;
    use crate::tools::gate::ROOT_AGENT;

    fn skill(name: &str) -> InvokedSkill {
        InvokedSkill {
            name: name.into(),
            text: "text".into(),
        }
    }

    #[test]
    fn an_invoked_skill_is_per_agent_replaced_by_a_later_one_and_cleared_by_the_turn_end() {
        let skills = SkillGrants::default();
        skills.note_invoked(ROOT_AGENT, skill("a"));
        skills.note_invoked(ROOT_AGENT, skill("b"));
        assert_eq!(skills.invoked(ROOT_AGENT), Some(skill("b")));
        assert_eq!(skills.invoked("child"), None);
        skills.end_turn();
        assert_eq!(skills.invoked(ROOT_AGENT), None);
    }

    #[test]
    fn a_grant_is_held_once_sourced_from_the_skill_and_visible_to_its_agent_only() {
        let skills = SkillGrants::default();
        let rule = || parse_rule("shell(git *)").unwrap();
        skills.grant(ROOT_AGENT, vec![rule()]);
        skills.grant(ROOT_AGENT, vec![rule()]);
        let held = skills.grants(ROOT_AGENT);
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].source, RuleSource::Skill);
        assert!(skills.grants("child").is_empty());
    }

    #[test]
    fn an_identical_trusted_note_is_held_once() {
        let skills = SkillGrants::default();
        let note = || TrustedSkillNote {
            name: "p:sync".into(),
            declared: vec!["git *".into()],
        };
        skills.note_trusted(ROOT_AGENT, note());
        skills.note_trusted(ROOT_AGENT, note());
        assert_eq!(skills.trusted_notes(ROOT_AGENT), vec![note()]);
    }

    #[test]
    fn the_turn_end_clears_grants_and_notes_but_not_the_warnings() {
        let skills = SkillGrants::default();
        skills.grant(ROOT_AGENT, vec![parse_rule("shell(git *)").unwrap()]);
        skills.note_trusted(
            ROOT_AGENT,
            TrustedSkillNote {
                name: "p:sync".into(),
                declared: Vec::new(),
            },
        );
        assert!(skills.first_warning("p:sync".into()));
        assert!(!skills.first_warning("p:sync".into()));
        skills.end_turn();
        assert!(skills.grants(ROOT_AGENT).is_empty());
        assert!(skills.trusted_notes(ROOT_AGENT).is_empty());
        assert!(!skills.first_warning("p:sync".into()));
    }
}
