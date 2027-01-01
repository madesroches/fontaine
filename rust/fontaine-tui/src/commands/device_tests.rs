use super::*;

fn parsed(line: &str) -> Command {
    parse_command(line).expect(line)
}

fn kind(line: &str) -> Option<&'static str> {
    match parsed(line).device_refused() {
        None => None,
        Some(DeviceRefusal::HostOnly(_)) => Some("host"),
        Some(DeviceRefusal::ClientLocal) => Some("local"),
        Some(DeviceRefusal::NotMirrored { .. }) => Some("not mirrored"),
    }
}

#[test]
fn the_device_gate_classifies_every_command_form() {
    for line in [
        "/btw why",
        "/cost",
        "/recap",
        "/clear",
        "/reset",
        "/new",
        "/compact",
        "/compact fix",
        "/context",
        "/context all",
        "/goal done",
        "/init",
        "/rename x",
        "/help",
        "/status",
        "/effort",
        "/effort low",
        "/output-style",
        "/output-style x",
        "/permissions",
        "/hooks",
        "/mcp",
        "/skills",
        "/plugin",
        "/memory",
        "/review 1",
    ] {
        assert_eq!(kind(line), None, "{line}");
    }
    for line in [
        "/guardian-disable",
        "/guardian-enable",
        "/remote",
        "/remote on",
        "/remote revoke x",
        "/remote-control-session",
        "/remote-control-project",
        "/remote-control-project off",
        "/afk",
        "/afk review",
        "/afk report",
        "/update",
        "/update --rollback",
        "/update x",
    ] {
        assert_eq!(kind(line), Some("host"), "{line}");
    }
    for line in [
        "/exit",
        "/quit",
        "/vim",
        "/keybindings",
        "/theme",
        "/theme dark",
        "/copy",
        "/copy 2",
        "/todos",
        "/transcript",
    ] {
        assert_eq!(kind(line), Some("local"), "{line}");
    }
    for line in [
        "/model",
        "/model x",
        "/guardian-model",
        "/guardian-model x",
        "/resume",
        "/resume x",
        "/branch",
        "/rewind",
        "/agents",
        "/denied",
        "/mcp x",
        "/memory 1",
        "/config",
        "/login",
        "/accounts",
        "/accounts work",
        "/roles",
        "/roles coding",
        "/logout",
        "/logout work",
        "/auto-mode-setup",
        "/bug",
        "/reload-plugins",
        "/plugins",
        "/skills trust x",
        "/plugin install x",
        "/add-dir x",
        "/export /tmp/x",
        "/loop 5m x",
    ] {
        assert_eq!(kind(line), Some("not mirrored"), "{line}");
    }
}

#[test]
fn the_security_commands_are_host_only_for_every_form() {
    for builtin in BUILTINS.iter().filter(|b| {
        b.name.starts_with("guardian-") && b.name != "guardian-model"
            || b.name == "remote"
            || b.name.starts_with("remote-")
            || b.name == "afk"
    }) {
        for argument in ["", "x", "on", "off"] {
            assert!(
                matches!(
                    (builtin.command)(argument.into()).device_refused(),
                    Some(DeviceRefusal::HostOnly(_))
                ),
                "/{} {argument}",
                builtin.name
            );
        }
    }
}

#[test]
fn a_refusal_names_its_reason_and_issue() {
    let text = parsed("/model x")
        .device_refused()
        .expect("refused")
        .render("model");
    assert!(
        text.starts_with("/model ") && text.ends_with("(#905)"),
        "{text}"
    );
    let text = parsed("/guardian-model")
        .device_refused()
        .expect("refused")
        .render("guardian-model");
    assert!(
        text.ends_with("(#907)") && text.contains("form or flow a device cannot show yet"),
        "{text}"
    );
    let text = DeviceRefusal::HostOnly("why").render("afk");
    assert_eq!(text, "/afk can only be run at the host terminal: why");
    let text = DeviceRefusal::ClientLocal.render("vim");
    assert!(text.contains("the device's own terminal"), "{text}");
}

#[test]
fn the_renamed_remote_command_is_gone_and_the_new_ones_parse() {
    assert!(matches!(
        parse_command("/remote-control"),
        Some(Command::Other { name, .. }) if name == "remote-control"
    ));
    assert_eq!(
        parse_command("/remote-control-session --ttl 5m"),
        Some(Command::Remote(Ok(crate::remote::RemoteCommand::Session(
            std::time::Duration::from_secs(300)
        ))))
    );
    assert_eq!(
        parse_command("/remote-control-project off"),
        Some(Command::Remote(Ok(
            crate::remote::RemoteCommand::ProjectOff
        )))
    );
    for removed in ["/remote on", "/remote control", "/remote session"] {
        assert!(matches!(
            parse_command(removed),
            Some(Command::Remote(Err(_)))
        ));
    }
}
