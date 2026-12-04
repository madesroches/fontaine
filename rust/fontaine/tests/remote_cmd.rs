//! `fontaine remote` and `fontaine attach` against a temp data directory, and what a headless run
//! does in a bound project.

mod common;

use common::{Endpoint, Sandbox, Turn, Wire};
use fontaine_remote::{BindingId, BindingScope, HostBinding, SecretKey, StoredBinding};

fn bind(s: &Sandbox, project: &str, seed: u8, label: &str) -> StoredBinding {
    let binding = HostBinding {
        id: BindingId([seed; 16]),
        controller: SecretKey::from_bytes(&[seed; 32]).public(),
        controller_label: label.into(),
        signing_key: SecretKey::from_bytes(&[seed.wrapping_add(100); 32]),
        scope: BindingScope::Project,
        created_at: 1,
    };
    let entry = StoredBinding::new(project, &binding);
    std::fs::create_dir_all(&s.data).unwrap();
    let path = s.data.join("remote_bindings.json");
    let mut list = match std::fs::read_to_string(&path) {
        Ok(text) => fontaine_remote::HostBindings::parse(&text).unwrap(),
        Err(_) => fontaine_remote::HostBindings::default(),
    };
    list.replace(entry.clone());
    std::fs::write(&path, list.to_text()).unwrap();
    entry
}

#[tokio::test]
async fn devices_lists_the_project_bindings_and_revoke_removes_them() {
    let s = Sandbox::compatible("http://127.0.0.1:9");
    let out = s.run(&["remote", "devices"]).await;
    assert_eq!(out.code, Some(0), "{}\n{}", out.stdout, out.stderr);
    assert!(out.stdout.contains("no project is bound"), "{}", out.stdout);

    let one = bind(&s, "/work/one", 1, "Pixel");
    bind(&s, "/work/two", 2, "Tablet");
    let out = s.run(&["remote", "devices"]).await;
    assert_eq!(out.code, Some(0), "{}\n{}", out.stdout, out.stderr);
    assert!(out.stdout.contains("/work/one\tPixel"), "{}", out.stdout);
    assert!(out.stdout.contains("/work/two\tTablet"), "{}", out.stdout);
    assert!(
        !out.stdout.contains(&one.signing_key),
        "the key is not printed"
    );

    let out = s.run(&["remote", "revoke", "/work/two"]).await;
    assert_eq!(out.code, Some(0), "{}\n{}", out.stdout, out.stderr);
    assert!(out.stdout.contains("revoked Tablet"), "{}", out.stdout);
    let out = s.run(&["remote", "revoke", "nobody"]).await;
    assert_eq!(out.code, Some(1), "{}\n{}", out.stdout, out.stderr);
    let out = s.run(&["remote", "revoke", "Pixel"]).await;
    assert_eq!(out.code, Some(0), "{}\n{}", out.stdout, out.stderr);
    let out = s.run(&["remote", "devices"]).await;
    assert!(out.stdout.contains("no project is bound"), "{}", out.stdout);
}

#[tokio::test]
async fn a_label_shared_by_two_controllers_is_refused_and_a_controller_goes_from_every_project() {
    let s = Sandbox::compatible("http://127.0.0.1:9");
    bind(&s, "/a", 1, "Pixel");
    bind(&s, "/b", 2, "Pixel");
    let out = s.run(&["remote", "revoke", "Pixel"]).await;
    assert_eq!(out.code, Some(1), "{}\n{}", out.stdout, out.stderr);
    assert!(out.stderr.contains("2 controllers match"), "{}", out.stderr);
    let node = SecretKey::from_bytes(&[1; 32]).public().to_string();
    bind(&s, "/c", 1, "Pixel");
    let out = s.run(&["remote", "revoke", &node[..8]]).await;
    assert_eq!(out.code, Some(0), "{}\n{}", out.stdout, out.stderr);
    assert!(
        out.stdout.contains("/a") && out.stdout.contains("/c"),
        "{}",
        out.stdout
    );
}

#[tokio::test]
async fn attach_by_a_host_label_is_a_usage_error_and_host_name_is_gone() {
    let s = Sandbox::compatible("http://127.0.0.1:9");
    let out = s.run(&["attach", "work", "--message", "hi"]).await;
    assert_ne!(out.code, Some(0), "{}\n{}", out.stdout, out.stderr);
    assert!(out.stderr.contains("is not a ticket"), "{}", out.stderr);
    let out = s
        .run(&["attach", "--host-name", "work", "--message", "hi"])
        .await;
    assert_eq!(out.code, Some(2), "{}\n{}", out.stdout, out.stderr);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_headless_run_in_a_bound_project_does_not_turn_remote_control_on() {
    let endpoint = Endpoint::start(Wire::Chat, vec![Turn::text("done")]).await;
    let s = Sandbox::compatible(&endpoint.url());
    let project = std::fs::canonicalize(&s.work)
        .unwrap()
        .display()
        .to_string();
    bind(&s, &project, 1, "Pixel");
    let out = s.headless(&["say hello"]).await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "done\n");
    let audit = std::fs::read_dir(s.data.join("audit"))
        .map(|dir| {
            dir.filter_map(Result::ok)
                .map(|e| std::fs::read_to_string(e.path()).unwrap_or_default())
                .collect::<String>()
        })
        .unwrap_or_default();
    assert!(!audit.contains("auto_enabled"), "{audit}");
    assert!(!audit.contains("\"tool\":\"remote\""), "{audit}");
}
