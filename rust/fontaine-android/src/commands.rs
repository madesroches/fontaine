//! The slash commands the host runs for a device, for the picker beside the prompt field and the
//! completion above it. The host decides what runs; this list only saves typing, and a test in
//! `fontaine-tui` pins it to the host's own gate.

use fontaine_remote::mirror::SkillSummary;

/// A command and what it does, as the picker shows them.
pub struct DeviceCommand {
    pub name: &'static str,
    pub hint: &'static str,
}

/// Every built-in command a device may run, in the order the picker lists them. Skills run too,
/// but the host names them, not this list.
pub const DEVICE_COMMANDS: &[DeviceCommand] = &[
    DeviceCommand {
        name: "btw",
        hint: "<question>",
    },
    DeviceCommand {
        name: "clear",
        hint: "",
    },
    DeviceCommand {
        name: "compact",
        hint: "[focus]",
    },
    DeviceCommand {
        name: "context",
        hint: "[all]",
    },
    DeviceCommand {
        name: "cost",
        hint: "",
    },
    DeviceCommand {
        name: "effort",
        hint: "[off|low|medium|high|max|unset]",
    },
    DeviceCommand {
        name: "goal",
        hint: "[<condition> | clear]",
    },
    DeviceCommand {
        name: "help",
        hint: "",
    },
    DeviceCommand {
        name: "hooks",
        hint: "",
    },
    DeviceCommand {
        name: "init",
        hint: "",
    },
    DeviceCommand {
        name: "mcp",
        hint: "",
    },
    DeviceCommand {
        name: "memory",
        hint: "",
    },
    DeviceCommand {
        name: "output-style",
        hint: "[name|none]",
    },
    DeviceCommand {
        name: "permissions",
        hint: "",
    },
    DeviceCommand {
        name: "plugin",
        hint: "",
    },
    DeviceCommand {
        name: "plugins",
        hint: "",
    },
    DeviceCommand {
        name: "recap",
        hint: "",
    },
    DeviceCommand {
        name: "rename",
        hint: "[name]",
    },
    DeviceCommand {
        name: "skills",
        hint: "",
    },
    DeviceCommand {
        name: "status",
        hint: "",
    },
];

/// A command or skill the device can offer: built-ins borrow from `DEVICE_COMMANDS`, skills from
/// the host's status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry<'a> {
    pub name: &'a str,
    pub hint: &'a str,
}

/// The built-ins in picker order, then the host's skills by name. A skill named like a built-in
/// is dropped (the host already drops them; this keeps the list unique against an odd host).
pub fn device_entries(skills: &[SkillSummary]) -> Vec<Entry<'_>> {
    let mut entries: Vec<Entry<'_>> = DEVICE_COMMANDS
        .iter()
        .map(|c| Entry {
            name: c.name,
            hint: c.hint,
        })
        .collect();
    let mut extra: Vec<Entry<'_>> = skills
        .iter()
        .filter(|s| !DEVICE_COMMANDS.iter().any(|c| c.name == s.name))
        .map(|s| Entry {
            name: &s.name,
            hint: &s.hint,
        })
        .collect();
    extra.sort_by(|a, b| a.name.cmp(b.name));
    extra.dedup_by(|a, b| a.name == b.name);
    entries.extend(extra);
    entries
}

/// `/name`, plus a space when the entry takes an argument, so the cursor waits for it.
pub fn line(entry: &Entry<'_>) -> String {
    if entry.hint.is_empty() {
        format!("/{}", entry.name)
    } else {
        format!("/{} ", entry.name)
    }
}

/// The entries the field could be completing: only while the whole text is `/` followed by
/// non-blank chars and the cursor sits after the `/`. The query is the whole text after the `/`,
/// wherever the cursor is. Case-insensitive like the host's `/` menu: exact matches first, then
/// prefix matches, then names that merely contain the query (a plugin skill is `plugin:skill`),
/// each group in `entries` order. Empty otherwise.
pub fn suggestions<'a>(text: &str, cursor: usize, entries: &[Entry<'a>]) -> Vec<Entry<'a>> {
    let Some(query) = text.strip_prefix('/') else {
        return Vec::new();
    };
    if cursor == 0 || query.chars().any(char::is_whitespace) {
        return Vec::new();
    }
    let query = query.to_lowercase();
    let (mut exact, mut prefix, mut contains) = (Vec::new(), Vec::new(), Vec::new());
    for entry in entries {
        let name = entry.name.to_lowercase();
        if name == query {
            exact.push(*entry);
        } else if name.starts_with(&query) {
            prefix.push(*entry);
        } else if name.contains(&query) {
            contains.push(*entry);
        }
    }
    exact.extend(prefix);
    exact.extend(contains);
    exact
}

#[cfg(test)]
mod tests {
    use super::*;

    fn builtins() -> Vec<Entry<'static>> {
        device_entries(&[])
    }

    fn names(entries: &[Entry<'_>]) -> Vec<String> {
        entries.iter().map(|e| e.name.to_string()).collect()
    }

    fn skill(name: &str, hint: &str) -> SkillSummary {
        SkillSummary {
            name: name.into(),
            hint: hint.into(),
        }
    }

    #[test]
    fn a_command_with_an_argument_waits_for_it() {
        let entries = builtins();
        let by_name = |name: &str| entries.iter().find(|e| e.name == name).unwrap();
        assert_eq!(line(by_name("cost")), "/cost");
        assert_eq!(line(by_name("btw")), "/btw ");
    }

    #[test]
    fn a_skill_line_waits_for_an_argument_only_with_a_hint() {
        let skills = [skill("review", "[pr]"), skill("ship", "")];
        let entries = device_entries(&skills);
        let by_name = |name: &str| entries.iter().find(|e| e.name == name).unwrap();
        assert_eq!(line(by_name("review")), "/review ");
        assert_eq!(line(by_name("ship")), "/ship");
    }

    #[test]
    fn names_are_unique() {
        let mut names: Vec<_> = DEVICE_COMMANDS.iter().map(|c| c.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), DEVICE_COMMANDS.len());
    }

    #[test]
    fn entries_list_built_ins_then_skills_by_name_and_drop_a_shadowing_skill() {
        let skills = [skill("zeta", ""), skill("cost", "x"), skill("alpha", "")];
        let entries = device_entries(&skills);
        let all = names(&entries);
        let built: Vec<String> = DEVICE_COMMANDS.iter().map(|c| c.name.to_string()).collect();
        assert_eq!(all[..built.len()], built[..]);
        assert_eq!(all[built.len()..], ["alpha", "zeta"]);
        let cost = entries.iter().find(|e| e.name == "cost").unwrap();
        assert_eq!(cost.hint, "");
    }

    #[test]
    fn a_bare_slash_lists_everything() {
        let entries = builtins();
        assert_eq!(suggestions("/", 1, &entries), entries);
    }

    #[test]
    fn a_prefix_keeps_the_matching_entries_in_order() {
        let entries = builtins();
        assert_eq!(
            names(&suggestions("/co", 3, &entries)),
            ["compact", "context", "cost"]
        );
    }

    #[test]
    fn the_query_is_the_whole_text_wherever_the_cursor_is() {
        let entries = builtins();
        assert_eq!(names(&suggestions("/cost", 3, &entries)), ["cost"]);
        assert_eq!(names(&suggestions("/cost", 1, &entries)), ["cost"]);
    }

    #[test]
    fn matching_ignores_case() {
        let entries = builtins();
        assert_eq!(names(&suggestions("/COST", 5, &entries)), ["cost"]);
    }

    #[test]
    fn an_exact_match_comes_before_a_longer_prefix_match() {
        let entries = [
            Entry {
                name: "costly",
                hint: "",
            },
            Entry {
                name: "cost",
                hint: "",
            },
        ];
        assert_eq!(
            names(&suggestions("/cost", 5, &entries)),
            ["cost", "costly"]
        );
    }

    #[test]
    fn a_namespaced_skill_is_found_by_prefix_or_by_part_of_its_name() {
        let skills = [skill("dev-skills:review", "[pr]")];
        let entries = device_entries(&skills);
        for query in ["/rev", "/review", "/dev", "/dev-skills:review"] {
            let found = suggestions(query, query.len(), &entries);
            assert_eq!(names(&found), ["dev-skills:review"], "{query}");
        }
        let found = suggestions("/rev", 4, &entries);
        assert_eq!(line(&found[0]), "/dev-skills:review ");
    }

    #[test]
    fn exact_comes_before_prefix_before_contains() {
        let skills = [skill("my:cost", ""), skill("costly", "")];
        let entries = device_entries(&skills);
        assert_eq!(
            names(&suggestions("/cost", 5, &entries)),
            ["cost", "costly", "my:cost"]
        );
    }

    #[test]
    fn nothing_is_offered_off_a_bare_slash_prefix() {
        let entries = builtins();
        for (text, cursor) in [
            ("", 0),
            ("hello", 5),
            ("/btw x", 6),
            ("/co ", 4),
            (" /co", 4),
            ("/co", 0),
            ("/zzz", 4),
        ] {
            assert!(suggestions(text, cursor, &entries).is_empty(), "{text:?}");
        }
    }

    #[test]
    fn multi_byte_text_does_not_panic() {
        let entries = builtins();
        assert!(suggestions("/é", 1, &entries).is_empty());
        assert!(suggestions("/é", 3, &entries).is_empty());
        assert!(suggestions("/İ", 2, &entries).is_empty());
        assert!(suggestions("é", 2, &entries).is_empty());
    }
}
