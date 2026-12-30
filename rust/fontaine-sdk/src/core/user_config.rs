//! Edits to the user's settings file that Fontaine itself makes. The file is the user's own
//! document, so an edit goes through a format-preserving TOML editor and touches nothing but
//! the one value it adds.

use std::io;
use std::path::Path;

use toml_edit::{Array, DocumentMut, Item, Table, Value};

use crate::agents::registry::ModelSpec;
use crate::core::config::{Account, Column, OneOrMany, ThemeName};
use crate::core::permission_rules::parse_rule;

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

// toml_edit's `Display` quotes the offending source line, which could echo an `[env]` value.
pub(crate) fn parse_document(text: &str, path: &Path) -> io::Result<DocumentMut> {
    text.parse().map_err(|e: toml_edit::TomlError| {
        invalid(format!(
            "{} is not valid TOML: {}",
            path.display(),
            crate::core::config::bare_toml_message(text, e.span(), e.message())
        ))
    })
}

/// Appends `rule` to `[permissions] allow` in the settings file at `path`, creating the file,
/// the table and the array as needed. A rule already listed is left alone. The file keeps its
/// comments, ordering and layout.
pub fn append_allow_rule(path: &Path, rule: &str) -> io::Result<()> {
    parse_rule(rule).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let _lock = locked(path)?;
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let mut doc = parse_document(&text, path)?;

    if doc.get("permissions").is_none() {
        doc.insert("permissions", Item::Table(Table::new()));
    }
    let permissions = doc["permissions"]
        .as_table_like_mut()
        .ok_or_else(|| invalid("`permissions` in the settings file is not a table"))?;
    if permissions.get("allow").is_none() {
        permissions.insert("allow", Item::Value(Value::Array(Array::new())));
    }
    let allow = permissions
        .get_mut("allow")
        .and_then(Item::as_array_mut)
        .ok_or_else(|| invalid("`permissions.allow` in the settings file is not an array"))?;
    if allow.iter().any(|v| v.as_str() == Some(rule)) {
        return Ok(());
    }
    allow.push(rule);

    crate::core::owner_only::write_atomic_keeping_mode(path, doc.to_string().as_bytes())
}

/// Sets `[model] model` in the settings file at `path` to `reference` (`<account>/<model>`).
pub fn set_model(path: &Path, reference: &str) -> io::Result<()> {
    set_value(path, &["model", "model"], Some(reference.into())).map(|_| ())
}

/// How the settings file at `path` gives the main model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MainShape {
    /// `[models.roles] main`.
    Role,
    /// `[model] model` as a list.
    List,
    /// Neither: unset, or `[model] model` as one string.
    Other,
}

/// Whether the file at `path` sets the main model as a role or as a list, which a `/model` choice
/// must not overwrite. A missing file sets neither.
pub fn main_model_shape(path: &Path) -> io::Result<MainShape> {
    let doc = read_document(path, crate::core::file_lock::read_shared)?;
    Ok(shape_of(&doc))
}

fn shape_of(doc: &DocumentMut) -> MainShape {
    if doc
        .get("models")
        .and_then(|t| t.get("roles"))
        .and_then(|t| t.get("main"))
        .is_some()
    {
        return MainShape::Role;
    }
    let listed = doc
        .get("model")
        .and_then(|t| t.get("model"))
        .is_some_and(Item::is_array);
    if listed {
        MainShape::List
    } else {
        MainShape::Other
    }
}

/// What the settings file holds for the main model, read fresh because `/model` saves
/// `[model] model` without refreshing the session's merged configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserMain {
    /// `[model] model` as the file writes it.
    pub model: Option<OneOrMany>,
    pub shape: MainShape,
}

/// The file's `[model] model` and how it gives the main model. A missing file sets neither.
pub fn user_main(path: &Path) -> io::Result<UserMain> {
    let doc = read_document(path, crate::core::file_lock::read_shared)?;
    let model = doc
        .get("model")
        .and_then(|t| t.get("model"))
        .and_then(|item| match item.as_array() {
            Some(list) => Some(OneOrMany::Many(
                list.iter()
                    .filter_map(|entry| entry.as_str().map(str::to_string))
                    .collect(),
            )),
            None => item.as_str().map(|one| OneOrMany::One(one.to_string())),
        });
    Ok(UserMain {
        model,
        shape: shape_of(&doc),
    })
}

/// The file's `[guardian] model`, as written, read fresh for the same reason as [`user_main`].
/// A missing file or key gives `None`.
pub fn user_guardian_model(path: &Path) -> io::Result<Option<String>> {
    let doc = read_document(path, crate::core::file_lock::read_shared)?;
    Ok(doc
        .get("guardian")
        .and_then(|t| t.get("model"))
        .and_then(Item::as_str)
        .map(str::to_string))
}

/// Sets `[guardian] model` in the settings file at `path` to `reference` (`<account>/<model>`).
pub fn set_guardian_model(path: &Path, reference: &str) -> io::Result<()> {
    set_value(path, &["guardian", "model"], Some(reference.into())).map(|_| ())
}

/// Removes `[guardian] model` from the settings file at `path`, so the guardian returns to the
/// validated default, else the main model. `false` when the file sets none.
pub fn clear_guardian_model(path: &Path) -> io::Result<bool> {
    set_value(path, &["guardian", "model"], None)
}

/// Sets `[tui] theme` in the settings file at `path`.
pub fn set_theme(path: &Path, name: ThemeName) -> io::Result<()> {
    set_value(path, &["tui", "theme"], Some(name.as_str().into())).map(|_| ())
}

/// Sets or, for `None`, removes the setting at the dotted `key` (`tui.theme`) in the settings
/// file at `path`. `false` means a removal found nothing to remove.
pub fn set_config_value(path: &Path, key: &str, value: Option<Value>) -> io::Result<bool> {
    let segments: Vec<&str> = key.split('.').collect();
    set_value(path, &segments, value)
}

/// Sets the key at `key_path` to `value`, or removes it when `None` (dropping any table the
/// removal leaves empty), creating the file and the tables as needed and touching nothing else
/// in the file. An edit that would leave the file unloadable is refused and nothing is written.
pub fn set_value(path: &Path, key_path: &[&str], value: Option<Value>) -> io::Result<bool> {
    set_values(path, vec![(key_path.to_vec(), value)])
}

/// Like [`set_value`] for several keys in one write, validated together, so keys that only load
/// as a set (a client certificate and its key) are never on disk half-written. `false` means no
/// removal found anything to remove.
pub fn set_values(path: &Path, changes: Vec<(Vec<&str>, Option<Value>)>) -> io::Result<bool> {
    let _lock = locked(path)?;
    let mut doc = read_document(path, |p| std::fs::read_to_string(p))?;
    let mut changed = false;
    for (key_path, value) in changes {
        let (leaf, parents) = key_path
            .split_last()
            .expect("a settings key path has at least one segment");
        match value {
            Some(value) => {
                let mut table = doc.as_table_mut() as &mut dyn toml_edit::TableLike;
                for segment in parents {
                    if table.get(segment).is_none() {
                        table.insert(segment, Item::Table(Table::new()));
                    }
                    table = table
                        .get_mut(segment)
                        .and_then(Item::as_table_like_mut)
                        .ok_or_else(|| {
                            invalid(format!("`{segment}` in the settings file is not a table"))
                        })?;
                }
                table.insert(leaf, Item::Value(value));
                changed = true;
            }
            None => changed |= remove_key(doc.as_table_mut(), parents, leaf),
        }
    }
    if !changed {
        return Ok(false);
    }
    crate::core::config::validate_settings(&doc.to_string(), path, Column::User)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_document(path, &doc)?;
    Ok(true)
}

/// Replaces the table at `key_path` with `table` in one edit, creating the file and the parent
/// tables as needed and touching nothing else in the file. An edit that would leave the file
/// unloadable is refused and nothing is written. Several `set_value` calls could leave a
/// half-written section between them; this cannot.
pub fn set_table(path: &Path, key_path: &[&str], table: Table) -> io::Result<()> {
    let (leaf, parents) = key_path
        .split_last()
        .expect("a settings key path has at least one segment");
    let _lock = locked(path)?;
    let mut doc = read_document(path, |p| std::fs::read_to_string(p))?;
    let mut parent = doc.as_table_mut() as &mut dyn toml_edit::TableLike;
    for segment in parents {
        if parent.get(segment).is_none() {
            let mut intermediate = Table::new();
            intermediate.set_implicit(true);
            parent.insert(segment, Item::Table(intermediate));
        }
        parent = parent
            .get_mut(segment)
            .and_then(Item::as_table_like_mut)
            .ok_or_else(|| invalid(format!("`{segment}` in the settings file is not a table")))?;
    }
    parent.insert(leaf, Item::Table(table));
    crate::core::config::validate_settings(&doc.to_string(), path, Column::User)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_document(path, &doc)
}

/// Removes `parents.leaf` and every table the removal empties; `false` when the key is not there.
fn remove_key(table: &mut dyn toml_edit::TableLike, parents: &[&str], leaf: &str) -> bool {
    let Some((first, rest)) = parents.split_first() else {
        return table.remove(leaf).is_some();
    };
    let Some(child) = table.get_mut(first).and_then(Item::as_table_like_mut) else {
        return false;
    };
    let removed = remove_key(child, rest, leaf);
    if removed && child.is_empty() {
        table.remove(first);
    }
    removed
}

/// Adds `[accounts.<name>]` with the account's `kind` and, when set, `base_url` to the settings
/// file at `path`, creating the file as needed. An existing table of that name is never
/// overwritten: it is an `AlreadyExists` error.
pub fn add_account(path: &Path, name: &str, account: &Account) -> io::Result<()> {
    let _lock = locked(path)?;
    let mut doc = read_document(path, |p| std::fs::read_to_string(p))?;
    if doc.get("accounts").is_none() {
        let mut accounts = Table::new();
        accounts.set_implicit(true);
        doc.insert("accounts", Item::Table(accounts));
    }
    let accounts = doc["accounts"]
        .as_table_like_mut()
        .ok_or_else(|| invalid("`accounts` in the settings file is not a table"))?;
    if accounts.get(name).is_some() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("`accounts.{name}` is already in the settings file"),
        ));
    }
    let mut table = Table::new();
    table.insert("kind", toml_edit::value(account.kind.as_str()));
    if let Some(url) = account.base_url.as_deref() {
        table.insert("base_url", toml_edit::value(url));
    }
    accounts.insert(name, Item::Table(table));
    write_document(path, &doc)
}

/// Removes `[accounts.<name>]` from the settings file at `path`. `false` when the file has no
/// such table, in which case it is not written.
pub fn remove_account(path: &Path, name: &str) -> io::Result<bool> {
    let _lock = locked(path)?;
    let mut doc = read_document(path, |p| std::fs::read_to_string(p))?;
    let Some(accounts) = doc.get_mut("accounts").and_then(Item::as_table_like_mut) else {
        return Ok(false);
    };
    if accounts.remove(name).is_none() {
        return Ok(false);
    }
    if accounts.is_empty() {
        doc.remove("accounts");
    }
    write_document(path, &doc)?;
    Ok(true)
}

/// Whether the file at `path` has an `[accounts.<name>]` table of its own.
pub fn defines_account(path: &Path, name: &str) -> io::Result<bool> {
    let doc = read_document(path, crate::core::file_lock::read_shared)?;
    Ok(doc.get("accounts").and_then(|a| a.get(name)).is_some())
}

/// One model reference in a settings file: where it is, for a message and for an edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyPath {
    /// The key as a person reads it, such as `[models.roles] coding`.
    pub display: String,
    /// The TOML path to the value (or list) holding the reference.
    pub path: Vec<String>,
    /// The entry of a list value; `None` for a single string.
    pub index: Option<usize>,
}

/// Every model key in the file at `path` whose reference names account `name`. Empty when the
/// file does not define the account, since there is nothing to remove from it. A role or an agent
/// type's `model` may be a list; each entry on the account is its own match.
pub fn model_keys_naming(path: &Path, name: &str) -> io::Result<Vec<KeyPath>> {
    let doc = read_document(path, crate::core::file_lock::read_shared)?;
    if doc.get("accounts").and_then(|a| a.get(name)).is_none() {
        return Ok(Vec::new());
    }
    Ok(keys_naming(&doc, name))
}

fn keys_naming(doc: &DocumentMut, name: &str) -> Vec<KeyPath> {
    let on_account = |text: &str| {
        crate::core::models::ModelRef::parse(text)
            .is_some_and(|reference| reference.account == name)
    };
    type Candidate<'a> = (String, Vec<String>, Option<&'a Item>);
    let mut candidates: Vec<Candidate<'_>> = Vec::new();
    fn push_candidate<'a>(
        out: &mut Vec<Candidate<'a>>,
        display: String,
        path: &[&str],
        item: Option<&'a Item>,
    ) {
        out.push((display, path.iter().map(|s| s.to_string()).collect(), item));
    }
    let composition = doc.get("guardian").and_then(|t| t.get("composition"));
    push_candidate(
        &mut candidates,
        "[model] model".to_string(),
        &["model", "model"],
        doc.get("model").and_then(|t| t.get("model")),
    );
    push_candidate(
        &mut candidates,
        "[guardian] model".to_string(),
        &["guardian", "model"],
        doc.get("guardian").and_then(|t| t.get("model")),
    );
    push_candidate(
        &mut candidates,
        "[guardian.composition] model".to_string(),
        &["guardian", "composition", "model"],
        composition.and_then(|t| t.get("model")),
    );
    if let Some(roles) = doc
        .get("models")
        .and_then(|t| t.get("roles"))
        .and_then(Item::as_table_like)
    {
        for (role, list) in roles.iter() {
            push_candidate(
                &mut candidates,
                format!("[models.roles] {role}"),
                &["models", "roles", role],
                Some(list),
            );
        }
    }
    if let Some(types) = doc
        .get("agents")
        .and_then(|t| t.get("types"))
        .and_then(Item::as_table_like)
    {
        for (ty, entry) in types.iter() {
            push_candidate(
                &mut candidates,
                format!("[agents.types.{ty}] model"),
                &["agents", "types", ty, "model"],
                entry.get("model"),
            );
        }
    }
    if let Some(reads) = composition
        .and_then(|t| t.get("reads"))
        .and_then(Item::as_table_like)
    {
        for (read_name, read) in reads.iter() {
            push_candidate(
                &mut candidates,
                "[guardian.composition.reads] model".to_string(),
                &["guardian", "composition", "reads", read_name, "model"],
                read.get("model"),
            );
        }
    }
    let mut found = Vec::new();
    for (display, path, item) in candidates {
        let Some(item) = item else { continue };
        match item.as_array() {
            Some(list) => {
                for (i, entry) in list.iter().enumerate() {
                    if entry.as_str().is_some_and(on_account) {
                        found.push(KeyPath {
                            display: display.clone(),
                            path: path.clone(),
                            index: Some(i),
                        });
                    }
                }
            }
            None => {
                if item.as_str().is_some_and(on_account) {
                    found.push(KeyPath {
                        display,
                        path,
                        index: None,
                    });
                }
            }
        }
    }
    found
}

fn item_at_mut<'a>(doc: &'a mut DocumentMut, path: &[String]) -> Option<&'a mut Item> {
    let (first, rest) = path.split_first()?;
    let mut item = doc.get_mut(first)?;
    for segment in rest {
        item = item.as_table_like_mut()?.get_mut(segment)?;
    }
    Some(item)
}

/// Replaces the account part of a `from/<model>` string, keeping the value's comments.
fn rewrite_string(value: &mut Value, from: &str, to: &str) -> bool {
    let Some(reference) = value
        .as_str()
        .and_then(crate::core::models::ModelRef::parse)
    else {
        return false;
    };
    if reference.account != from {
        return false;
    }
    let mut renamed = Value::from(format!("{to}/{}", reference.model));
    *renamed.decor_mut() = value.decor().clone();
    *value = renamed;
    true
}

/// Renames `[accounts.<from>]` to `[accounts.<to>]` in the settings file at `path`, keeping its
/// comments and position, and rewrites every model reference to `from` in the same document.
/// The result is validated like a config load and written once; an invalid result writes
/// nothing. Returns the display keys rewritten, each once.
pub fn rename_account(path: &Path, from: &str, to: &str) -> io::Result<Vec<String>> {
    let _lock = locked(path)?;
    let mut doc = read_document(path, |p| std::fs::read_to_string(p))?;
    let refs = keys_naming(&doc, from);
    let accounts = doc
        .get_mut("accounts")
        .and_then(Item::as_table_like_mut)
        .ok_or_else(|| invalid("the settings file has no `[accounts]` table"))?;
    if accounts.get(to).is_some() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("`accounts.{to}` is already in the settings file"),
        ));
    }
    let table = accounts
        .remove(from)
        .ok_or_else(|| invalid(format!("`accounts.{from}` is not in the settings file")))?;
    accounts.insert(to, table);
    let mut rewritten: Vec<String> = Vec::new();
    for key in &refs {
        let item = item_at_mut(&mut doc, &key.path)
            .ok_or_else(|| invalid(format!("{} vanished during the edit", key.display)))?;
        let changed = match key.index {
            Some(i) => item
                .as_array_mut()
                .and_then(|list| list.get_mut(i))
                .is_some_and(|entry| rewrite_string(entry, from, to)),
            None => item
                .as_value_mut()
                .is_some_and(|value| rewrite_string(value, from, to)),
        };
        if changed && !rewritten.contains(&key.display) {
            rewritten.push(key.display.clone());
        }
    }
    crate::core::config::validate_settings(&doc.to_string(), path, Column::User)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_document(path, &doc)?;
    Ok(rewritten)
}

fn entries_value(entries: &[String]) -> Value {
    Value::Array(entries.iter().map(String::as_str).collect())
}

/// Sets role `name` to `entries`, or removes it with `None`, in the settings file at `path`.
/// `main` goes to the key the file already uses: `[models.roles] main` when it has one, else
/// `[model] model` (a string for one entry, an array for more), never both, since a file with
/// both does not load.
pub fn set_role(path: &Path, name: &str, entries: Option<&[String]>) -> io::Result<()> {
    if name == crate::core::model_roles::MAIN_ROLE {
        let shape = main_model_shape(path)?;
        let value = entries.map(|entries| match entries {
            [one] if shape != MainShape::Role => Value::from(one.as_str()),
            many => entries_value(many),
        });
        let key: &[&str] = match shape {
            MainShape::Role => &["models", "roles", "main"],
            MainShape::List | MainShape::Other => &["model", "model"],
        };
        return set_value(path, key, value).map(|_| ());
    }
    set_value(path, &["models", "roles", name], entries.map(entries_value)).map(|_| ())
}

fn entry_names_role(entry: &str, name: &str) -> bool {
    ModelSpec::parse(entry).is_ok_and(|spec| crate::core::roles::spec_names_role(&spec, name))
}

/// Every model key of the file whose entries name role `name`; a role's own key is skipped.
fn role_keys_in(doc: &DocumentMut, name: &str) -> Vec<KeyPath> {
    let mut found = Vec::new();
    let mut scan = |display: String, path: Vec<String>, item: Option<&Item>| {
        let Some(item) = item else { return };
        match item.as_array() {
            Some(list) => {
                for (i, entry) in list.iter().enumerate() {
                    if entry.as_str().is_some_and(|e| entry_names_role(e, name)) {
                        found.push(KeyPath {
                            display: display.clone(),
                            path: path.clone(),
                            index: Some(i),
                        });
                    }
                }
            }
            None => {
                if item.as_str().is_some_and(|e| entry_names_role(e, name)) {
                    found.push(KeyPath {
                        display,
                        path,
                        index: None,
                    });
                }
            }
        }
    };
    scan(
        "[model] model".to_string(),
        vec!["model".into(), "model".into()],
        doc.get("model").and_then(|t| t.get("model")),
    );
    if let Some(roles) = doc
        .get("models")
        .and_then(|t| t.get("roles"))
        .and_then(Item::as_table_like)
    {
        for (role, list) in roles.iter().filter(|(role, _)| *role != name) {
            scan(
                format!("[models.roles] {role}"),
                vec!["models".into(), "roles".into(), role.to_string()],
                Some(list),
            );
        }
    }
    if let Some(types) = doc
        .get("agents")
        .and_then(|t| t.get("types"))
        .and_then(Item::as_table_like)
    {
        for (ty, entry) in types.iter() {
            scan(
                format!("[agents.types.{ty}] model"),
                vec![
                    "agents".into(),
                    "types".into(),
                    ty.to_string(),
                    "model".into(),
                ],
                entry.get("model"),
            );
        }
    }
    found
}

/// The display of every model key in the file at `path` that names role `name`, each once: a
/// second look at the file itself, which can hold what the session's merged configuration does
/// not.
pub fn role_keys_naming(path: &Path, name: &str) -> io::Result<Vec<String>> {
    let doc = read_document(path, crate::core::file_lock::read_shared)?;
    let mut keys: Vec<String> = Vec::new();
    for key in role_keys_in(&doc, name) {
        if !keys.contains(&key.display) {
            keys.push(key.display);
        }
    }
    Ok(keys)
}

/// Renames role `from` to `to` in the settings file at `path`, keeping its comments, and rewrites
/// every reference to it in the same document: other roles' entries, `[model] model` and
/// `[agents.types.*] model`. The result is validated like a config load and written once; an
/// invalid result writes nothing. Returns the display keys rewritten, each once.
pub fn rename_role(path: &Path, from: &str, to: &str) -> io::Result<Vec<String>> {
    let _lock = locked(path)?;
    let mut doc = read_document(path, |p| std::fs::read_to_string(p))?;
    let refs = role_keys_in(&doc, from);
    let roles = doc
        .get_mut("models")
        .and_then(|t| t.get_mut("roles"))
        .and_then(Item::as_table_like_mut)
        .ok_or_else(|| invalid("the settings file has no `[models.roles]` table"))?;
    if roles.get(to).is_some() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("`models.roles.{to}` is already in the settings file"),
        ));
    }
    let key_decor = roles
        .get_key_value(from)
        .map(|(key, _)| key.leaf_decor().clone())
        .ok_or_else(|| invalid(format!("`models.roles.{from}` is not in the settings file")))?;
    let item = roles
        .remove(from)
        .expect("the role was found a moment ago under the same lock");
    roles.insert(to, item);
    if let Some((mut key, _)) = roles.get_key_value_mut(to) {
        *key.leaf_decor_mut() = key_decor;
    }
    let mut rewritten: Vec<String> = Vec::new();
    for key in &refs {
        let item = item_at_mut(&mut doc, &key.path)
            .ok_or_else(|| invalid(format!("{} vanished during the edit", key.display)))?;
        let changed = match key.index {
            Some(i) => item
                .as_array_mut()
                .and_then(|list| list.get_mut(i))
                .is_some_and(|entry| rewrite_role_string(entry, from, to)),
            None => item
                .as_value_mut()
                .is_some_and(|value| rewrite_role_string(value, from, to)),
        };
        if changed && !rewritten.contains(&key.display) {
            rewritten.push(key.display.clone());
        }
    }
    crate::core::config::validate_settings(&doc.to_string(), path, Column::User)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_document(path, &doc)?;
    Ok(rewritten)
}

/// Replaces a role entry that is exactly the name `from` with `to`, keeping the value's comments.
fn rewrite_role_string(value: &mut Value, from: &str, to: &str) -> bool {
    let names_from = value.as_str().is_some_and(
        |text| matches!(ModelSpec::parse(text), Ok(ModelSpec::Named(name)) if name == from),
    );
    if !names_from {
        return false;
    }
    let mut renamed = Value::from(to);
    *renamed.decor_mut() = value.decor().clone();
    *value = renamed;
    true
}

/// Serializes read-modify-write of the settings file across sessions; held until the edit is
/// written.
fn locked(path: &Path) -> io::Result<crate::core::file_lock::FileLock> {
    crate::core::file_lock::lock(path)
}

fn read_document(path: &Path, read: fn(&Path) -> io::Result<String>) -> io::Result<DocumentMut> {
    let text = match read(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    parse_document(&text, path)
}

fn write_document(path: &Path, doc: &DocumentMut) -> io::Result<()> {
    crate::core::owner_only::write_atomic_keeping_mode(path, doc.to_string().as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rule_is_added_and_the_rest_of_the_file_is_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "# my settings\n[model]\nmodel = \"a/b\" # keep\n\n[permissions]\ndeny = [\"shell(rm)\"]\n",
        )
        .unwrap();
        append_allow_rule(&path, "read(//tmp/x)").unwrap();
        append_allow_rule(&path, "read(//tmp/x)").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# my settings\n[model]\nmodel = \"a/b\" # keep\n"));
        assert!(text.contains("deny = [\"shell(rm)\"]"));
        assert_eq!(text.matches("read(//tmp/x)").count(), 1);
        assert!(text.contains("allow = [\"read(//tmp/x)\"]"));
    }

    #[test]
    fn set_theme_keeps_comments_and_other_tables() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "# mine\n[model]\nmodel = \"a/b\" # keep\n").unwrap();
        set_theme(&path, ThemeName::LightDaltonized).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# mine\n[model]\nmodel = \"a/b\" # keep\n"));
        assert!(text.contains("[tui]\ntheme = \"light-daltonized\""));
        set_theme(&path, ThemeName::Dark).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("theme = \"dark\""));
        assert!(!text.contains("light-daltonized"));
    }

    #[test]
    fn set_config_value_replaces_and_removes_keeping_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "# mine\n[model]\nmodel = \"a/b\" # keep\n\n[context]\nautocompact_window = 1000\n",
        )
        .unwrap();
        set_config_value(&path, "context.autocompact_window", Some(2000.into())).unwrap();
        set_config_value(&path, "schedule.enabled", Some(false.into())).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.starts_with("# mine\n[model]\nmodel = \"a/b\" # keep\n"),
            "{text}"
        );
        assert!(text.contains("autocompact_window = 2000"), "{text}");
        assert!(text.contains("[schedule]\nenabled = false"), "{text}");

        set_config_value(&path, "schedule.enabled", None).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains("schedule"),
            "an emptied table is dropped: {text}"
        );
        assert!(text.contains("model = \"a/b\" # keep"));
    }

    #[test]
    fn removing_an_absent_key_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert!(!set_config_value(&path, "tui.theme", None).unwrap());
        assert!(!path.exists());
        std::fs::write(&path, "[model]\nmodel = \"a/b\"\n").unwrap();
        assert!(!set_config_value(&path, "tui.theme", None).unwrap());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[model]\nmodel = \"a/b\"\n"
        );
    }

    #[test]
    fn an_edit_that_would_break_the_file_is_refused_and_leaves_it_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original = "[model]\nmodel = \"a/b\"\n";
        std::fs::write(&path, original).unwrap();
        for (key, value) in [
            ("context.autocompact_window", toml_edit::Value::from(0)),
            ("tui.theme", toml_edit::Value::from("not-a-theme")),
        ] {
            let err = set_config_value(&path, key, Some(value)).unwrap_err();
            assert!(
                err.get_ref()
                    .is_some_and(|inner| inner.is::<crate::core::config::ConfigError>()),
                "{err}"
            );
            assert!(!err.to_string().is_empty());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_settings_file_stays_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("real.toml");
        let link = dir.path().join("config.toml");
        std::fs::write(&target, "[model]\nmodel = \"a/b\"\n").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        append_allow_rule(&link, "shell(ls)").unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert!(
            std::fs::read_to_string(&target)
                .unwrap()
                .contains("shell(ls)")
        );
    }

    #[test]
    fn an_inline_permissions_table_takes_the_rule() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "permissions = { deny = [\"shell(rm)\"] }\n").unwrap();
        append_allow_rule(&path, "shell(ls)").unwrap();
        let doc: DocumentMut = std::fs::read_to_string(&path).unwrap().parse().unwrap();
        assert_eq!(doc["permissions"]["allow"][0].as_str(), Some("shell(ls)"));
        assert_eq!(doc["permissions"]["deny"][0].as_str(), Some("shell(rm)"));
    }

    #[test]
    fn the_write_leaves_only_the_settings_file_behind() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[permissions]\ndeny = [\"shell(rm)\"]\n").unwrap();
        append_allow_rule(&path, "shell(ls)").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("deny = [\"shell(rm)\"]") && text.contains("allow = [\"shell(ls)\"]")
        );
        let mut names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["config.lock", "config.toml"]);
    }

    #[test]
    fn concurrent_edits_of_one_file_all_land() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[permissions]\ndeny = [\"shell(rm)\"]\n").unwrap();
        let rules: Vec<String> = (0..8).map(|i| format!("shell(cmd{i})")).collect();
        std::thread::scope(|scope| {
            for rule in &rules {
                let path = &path;
                scope.spawn(move || append_allow_rule(path, rule).unwrap());
            }
        });
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("deny = [\"shell(rm)\"]"), "{text}");
        for rule in &rules {
            assert!(text.contains(rule.as_str()), "{rule} missing from {text}");
        }
    }

    #[test]
    fn a_missing_file_is_created() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("config.toml");
        append_allow_rule(&path, "shell(ls)").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[permissions]\nallow = [\"shell(ls)\"]\n"
        );
    }

    #[test]
    fn model_choices_are_written_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "# mine\n[model]\nmodel = \"a/old\" # was\n\n[permissions]\ndeny = [\"shell(rm)\"]\n",
        )
        .unwrap();
        set_model(&path, "a/new").unwrap();
        set_guardian_model(&path, "b/judge").unwrap();
        set_guardian_model(&path, "b/judge2").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.starts_with("# mine\n[model]\nmodel = \"a/new\""),
            "{text}"
        );
        assert!(text.contains("deny = [\"shell(rm)\"]"));
        assert!(text.contains("[guardian]\nmodel = \"b/judge2\""), "{text}");
        assert!(!text.contains("b/judge\""));
    }

    #[test]
    fn a_missing_file_gets_the_model_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("config.toml");
        set_model(&path, "a/b").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[model]\nmodel = \"a/b\"\n"
        );
    }

    #[test]
    fn the_guardian_model_is_read_and_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert_eq!(user_guardian_model(&path).unwrap(), None);
        set_guardian_model(&path, "b/judge").unwrap();
        assert_eq!(
            user_guardian_model(&path).unwrap().as_deref(),
            Some("b/judge")
        );
        assert!(clear_guardian_model(&path).unwrap());
        assert_eq!(user_guardian_model(&path).unwrap(), None);
        assert!(!clear_guardian_model(&path).unwrap());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("guardian"), "{text}");
    }

    fn account(kind: &str, base_url: Option<&str>) -> Account {
        Account::new(
            crate::core::config::AccountKind::named(kind),
            base_url.map(str::to_string),
        )
    }

    #[test]
    fn an_account_is_added_and_removed_with_the_rest_of_the_file_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original =
            "# mine\n[accounts.old] # keep\nkind = \"anthropic\"\n\n[model]\nmodel = \"old/m\"\n";
        std::fs::write(&path, original).unwrap();
        add_account(&path, "local", &account("ollama", Some("http://h:1"))).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# mine\n[accounts.old] # keep\nkind = \"anthropic\"\n"));
        assert!(text.contains("[model]\nmodel = \"old/m\""));
        assert!(
            text.contains("[accounts.local]\nkind = \"ollama\"\nbase_url = \"http://h:1\""),
            "{text}"
        );
        assert!(remove_account(&path, "local").unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    }

    #[test]
    fn adding_never_overwrites_an_existing_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original = "[accounts.work]\nkind = \"openai\"\n";
        std::fs::write(&path, original).unwrap();
        let err = add_account(&path, "work", &account("anthropic", None)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    }

    #[test]
    fn a_missing_file_gets_the_account_and_a_missing_table_is_not_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("config.toml");
        assert!(!remove_account(&path, "work").unwrap());
        assert!(!path.exists());
        add_account(&path, "work", &account("anthropic", None)).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[accounts.work]\nkind = \"anthropic\"\n"
        );
        let before = std::fs::read_to_string(&path).unwrap();
        assert!(!remove_account(&path, "other").unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_file_stays_a_symlink_when_an_account_is_added() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("real.toml");
        let link = dir.path().join("config.toml");
        std::fs::write(&target, "[model]\nmodel = \"a/b\"\n").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        add_account(&link, "work", &account("openai", None)).unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert!(
            std::fs::read_to_string(&target)
                .unwrap()
                .contains("[accounts.work]")
        );
    }

    const RENAME_FILE: &str = "# mine\n[accounts.work] # keep\nkind = \"anthropic\"\n\n[accounts.other]\nkind = \"ollama\"\n\n[model]\nmodel = [\"work/a\", \"other/b\"] # list\n\n[guardian]\nmodel = \"work/g\"\n\n[guardian.composition]\nmodel = \"work/c\"\n\n[guardian.composition.reads.r1]\nmodel = \"work/r\"\n\n[models.roles]\ncoding = [\"other/work-x\", \"work/m\"]\n\n[agents.types.rev]\nmodel = \"work/z\"\n";

    #[test]
    fn model_keys_naming_returns_every_match_with_its_list_index() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, RENAME_FILE).unwrap();
        let keys = model_keys_naming(&path, "work").unwrap();
        let shown: Vec<(&str, Option<usize>)> =
            keys.iter().map(|k| (k.display.as_str(), k.index)).collect();
        assert_eq!(
            shown,
            [
                ("[model] model", Some(0)),
                ("[guardian] model", None),
                ("[guardian.composition] model", None),
                ("[models.roles] coding", Some(1)),
                ("[agents.types.rev] model", None),
                ("[guardian.composition.reads] model", None),
            ]
        );
        assert!(model_keys_naming(&path, "ghost").unwrap().is_empty());
    }

    #[test]
    fn a_rename_moves_the_table_and_every_reference_and_keeps_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, RENAME_FILE).unwrap();
        let rewritten = rename_account(&path, "work", "anthropic").unwrap();
        assert_eq!(rewritten.len(), 6, "{rewritten:?}");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.starts_with("# mine\n[accounts.anthropic] # keep\nkind = \"anthropic\""),
            "{text}"
        );
        assert!(
            text.contains("model = [\"anthropic/a\", \"other/b\"] # list"),
            "{text}"
        );
        assert!(
            text.contains("[guardian]\nmodel = \"anthropic/g\""),
            "{text}"
        );
        assert!(text.contains("model = \"anthropic/c\""), "{text}");
        assert!(text.contains("model = \"anthropic/r\""), "{text}");
        assert!(
            text.contains("coding = [\"other/work-x\", \"anthropic/m\"]"),
            "{text}"
        );
        assert!(text.contains("model = \"anthropic/z\""), "{text}");
        assert!(
            !text.contains("work/"),
            "{}",
            text.replace("other/work-x", "")
        );
    }

    #[test]
    fn a_rename_that_would_not_load_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, RENAME_FILE).unwrap();
        assert!(rename_account(&path, "work", "other").is_err());
        assert!(rename_account(&path, "work", "a/b").is_err());
        assert!(rename_account(&path, "ghost", "new").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), RENAME_FILE);
    }

    #[test]
    fn a_bad_rule_or_file_is_refused_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert!(append_allow_rule(&path, "nonsense(").is_err());
        assert!(!path.exists());
        std::fs::write(&path, "permissions = 3\n").unwrap();
        assert!(append_allow_rule(&path, "shell(ls)").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "permissions = 3\n");
    }

    fn roles_file(text: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, text).unwrap();
        (dir, path)
    }

    const ACCOUNTS: &str = "[accounts.a]\nkind = \"openai-compatible\"\nbase_url = \"http://localhost:1/v1\"\n\n[accounts.b]\nkind = \"openai-compatible\"\nbase_url = \"http://localhost:2/v1\"\n\n";

    fn entries(list: &[&str]) -> Vec<String> {
        list.iter().map(|e| e.to_string()).collect()
    }

    #[test]
    fn main_goes_to_the_key_the_file_already_uses() {
        let (_dir, path) = roles_file(&format!("{ACCOUNTS}[model]\nmodel = \"a/x\" # keep\n"));
        set_role(&path, "main", Some(&entries(&["a/x", "b/y"]))).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("model = [\"a/x\", \"b/y\"]"), "{text}");
        assert!(!text.contains("[models"), "{text}");
        set_role(&path, "main", Some(&entries(&["b/y"]))).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("model = \"b/y\""), "{text}");

        let (_dir, path) = roles_file(&format!("{ACCOUNTS}[models.roles]\nmain = [\"a/x\"]\n"));
        set_role(&path, "main", Some(&entries(&["b/y"]))).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("main = [\"b/y\"]") && !text.contains("[model]"),
            "{text}"
        );

        let (_dir, path) = roles_file(ACCOUNTS);
        set_role(&path, "main", Some(&entries(&["a/x"]))).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("[model]\nmodel = \"a/x\""), "{text}");
        assert!(!text.contains("[models"), "{text}");
    }

    #[test]
    fn a_role_is_set_and_the_last_removal_prunes_the_table_keeping_comments() {
        let (_dir, path) = roles_file(&format!("# mine\n{ACCOUNTS}"));
        set_role(&path, "coding", Some(&entries(&["a/x", "b/y"]))).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# mine\n"), "{text}");
        assert!(text.contains("coding = [\"a/x\", \"b/y\"]"), "{text}");
        set_role(&path, "coding", None).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("models"), "{text}");
        assert!(text.starts_with("# mine\n"), "{text}");
        assert!(set_role(&path, "bad name", Some(&entries(&["a/x"]))).is_err());
    }

    #[test]
    fn a_rename_rewrites_whole_entries_only_and_keeps_decor() {
        let (_dir, path) = roles_file(&format!(
            "{ACCOUNTS}[model]\nmodel = [\"coding\", \"a/coding\"]\n\n[models.roles]\n# my role\ncoding = [\"a/x\"] # keep\nouter = [\"coding\", \"codingx\", \"a/coding\"]\ncodingx = [\"b/y\"]\n\n[agents.types.scout]\nmodel = \"coding\"\n\n[agents.types.lister]\nmodel = [\"b/y\", \"coding\"]\n"
        ));
        let rewritten = rename_role(&path, "coding", "code").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("# my role\ncode = [\"a/x\"] # keep"),
            "{text}"
        );
        assert!(text.contains("model = [\"code\", \"a/coding\"]"), "{text}");
        assert!(
            text.contains("outer = [\"code\", \"codingx\", \"a/coding\"]"),
            "{text}"
        );
        assert!(text.contains("codingx = [\"b/y\"]"), "{text}");
        assert!(
            text.contains("[agents.types.scout]\nmodel = \"code\""),
            "{text}"
        );
        assert!(text.contains("model = [\"b/y\", \"code\"]"), "{text}");
        assert_eq!(
            rewritten,
            [
                "[model] model",
                "[models.roles] outer",
                "[agents.types.scout] model",
                "[agents.types.lister] model"
            ]
        );
    }

    #[test]
    fn a_role_rename_that_would_not_load_writes_nothing() {
        let original = format!("{ACCOUNTS}[models.roles]\ncoding = [\"a/x\"]\n");
        let (_dir, path) = roles_file(&original);
        assert!(rename_role(&path, "coding", "bad name").is_err());
        assert!(rename_role(&path, "ghost", "other").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    }

    #[test]
    fn role_keys_naming_finds_whole_names_only() {
        let (_dir, path) = roles_file(&format!(
            "{ACCOUNTS}[model]\nmodel = \"coding\"\n\n[models.roles]\ncoding = [\"a/x\"]\nouter = [\"coding\"]\nlookalike = [\"codingx\", \"a/coding\"]\n\n[agents.types.scout]\nmodel = [\"b/y\", \"coding\"]\n"
        ));
        assert_eq!(
            role_keys_naming(&path, "coding").unwrap(),
            [
                "[model] model",
                "[models.roles] outer",
                "[agents.types.scout] model"
            ]
        );
        assert!(role_keys_naming(&path, "cod").unwrap().is_empty());
    }

    #[test]
    fn user_main_reads_the_model_key_and_its_shape() {
        let (_dir, path) = roles_file("[model]\nmodel = [\"a/x\", \"b/y\"]\n");
        let main = user_main(&path).unwrap();
        assert_eq!(main.shape, MainShape::List);
        assert_eq!(main.model.unwrap().entries(), ["a/x", "b/y"]);
        let (_dir, path) = roles_file("[models.roles]\nmain = [\"a/x\"]\n");
        assert_eq!(user_main(&path).unwrap().shape, MainShape::Role);
        assert_eq!(
            user_main(&path.with_file_name("none.toml")).unwrap().model,
            None
        );
    }
}
