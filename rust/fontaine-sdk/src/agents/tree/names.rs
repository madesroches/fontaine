use super::*;

/// What addresses the root session in `send_message`.
pub const MAIN: &str = "main";

/// The longest agent name.
pub const MAX_NAME_CHARS: usize = 32;

/// Why `name` cannot name a subagent, or `None` when its shape and reserved-word checks pass.
/// Whether it is taken is the tree's to say.
pub(super) fn name_problem(name: &str) -> Option<String> {
    let chars = name.chars().count();
    if chars == 0 || chars > MAX_NAME_CHARS {
        return Some(format!("a name is 1 to {MAX_NAME_CHARS} characters"));
    }
    if !name.starts_with(|c: char| c.is_ascii_lowercase()) {
        return Some("a name starts with a lowercase letter".to_string());
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Some("a name uses only a-z, 0-9 and `-`".to_string());
    }
    if name == MAIN || name == ROOT_AGENT {
        return Some(format!("`{name}` is reserved for the main conversation"));
    }
    if name.starts_with("job-") {
        return Some("names starting with `job-` are reserved for background jobs".to_string());
    }
    if name
        .strip_prefix("agent-")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    {
        return Some("`agent-<number>` is reserved for agent ids".to_string());
    }
    None
}

/// `agent_type` as the stem of a generated name: lowercase, anything outside `[a-z0-9]` a dash,
/// led by a letter and never a stem that only reserved names grow from.
pub(super) fn slug(agent_type: &str) -> String {
    let mut slug: String = agent_type
        .chars()
        .map(|c| {
            let c = c.to_ascii_lowercase();
            if c.is_ascii_lowercase() || c.is_ascii_digit() {
                c
            } else {
                '-'
            }
        })
        .collect();
    // `agent-<k>` and `job-<k>` are reserved for every k, so these stems could never be numbered.
    let unnumberable = slug == "agent" || slug == "job" || slug.starts_with("job-");
    if unnumberable || !slug.starts_with(|c: char| c.is_ascii_lowercase()) {
        slug.insert_str(0, "a-");
    }
    slug
}

impl Inner {
    pub(super) fn name_free(&self, name: &str) -> bool {
        name_problem(name).is_none() && !self.names.contains(name)
    }

    /// The first `<slug>-<k>` that passes the same checks as a chosen name.
    pub(super) fn generated_name(&self, agent_type: &str) -> String {
        let stem = slug(agent_type);
        (1u64..)
            .find_map(|k| {
                let suffix = format!("-{k}");
                let room = MAX_NAME_CHARS - suffix.len();
                let candidate = format!("{}{suffix}", stem.chars().take(room).collect::<String>());
                self.name_free(&candidate).then_some(candidate)
            })
            .expect("the counter is unbounded")
    }
}

impl AgentTree {
    /// Marks `names`, those of agents a previous process of this session started, as taken, so a
    /// name is never reused across a restart.
    pub fn seed_names(&self, names: impl IntoIterator<Item = String>) {
        self.lock().names.extend(names);
    }
}
