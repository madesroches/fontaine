#![allow(dead_code)]

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

pub mod routed;

/// A model name the catalog lists, so a routed world has a window to compact against.
pub const KNOWN_MODEL: &str = "gpt-4o-mini";

use fontaine_sdk::core::agent::AgentSetup;
use fontaine_sdk::core::config::{self, AccountKind, LoadParams, PermissionMode};
use fontaine_sdk::core::models::{
    GuardianChoice, GuardianModel, ModelHandle, ModelRef, Models, Switcher,
};
use fontaine_sdk::core::permissions::DenyAll;
use fontaine_sdk::core::plugins::{MarketplaceEntry, Registry, marketplace_dir, write_registry};
use fontaine_sdk::core::schedule::ManualClock;
use fontaine_sdk::core::session::Session;
use fontaine_testkit::example_bin;
use fontaine_testkit::io::SharedBuf;
use fontaine_tui::linear::Linear;
use fontaine_tui::screen::Screen;
use fontaine_tui::{DriveOptions, DriveOutcome, Input, drive};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rig_core::completion::{CompletionRequest, Usage};
use rig_core::test_utils::{MockCompletionModel, MockStreamEvent, MockTurn, mock_final};
use serde_json::Value;
use tempfile::TempDir;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

pub fn tool_turn(id: &str, name: &str, arguments: Value) -> Vec<MockStreamEvent> {
    vec![
        MockStreamEvent::ToolCall {
            id: id.to_string(),
            name: name.to_string(),
            arguments,
            call_id: None,
        },
        MockStreamEvent::FinalResponse(mock_final(Usage::default())),
    ]
}

pub fn text_turn(text: &str) -> Vec<MockStreamEvent> {
    vec![
        MockStreamEvent::Text(text.to_string()),
        MockStreamEvent::FinalResponse(mock_final(Usage::default())),
    ]
}

/// A local marketplace `local` offering the plugins `demo` (one skill and one hook), `tools`
/// (one skill declaring `allowed-tools`) and `pair` (two skills declaring `allowed-tools`).
pub fn marketplace(config: &Path) {
    let market = marketplace_dir(config, "local");
    let write = |rel: &str, text: &str| {
        let path = market.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        ".claude-plugin/marketplace.json",
        r#"{"name": "local", "plugins": [{"name": "demo", "source": "./plugins/demo"}, {"name": "tools", "source": "./plugins/tools"}, {"name": "pair", "source": "./plugins/pair"}]}"#,
    );
    write(
        "plugins/pair/.claude-plugin/plugin.json",
        r#"{"name": "pair"}"#,
    );
    write(
        "plugins/pair/skills/one/SKILL.md",
        "---\ndescription: First\nallowed-tools: Bash(git status)\n---\nOne.\n",
    );
    write(
        "plugins/pair/skills/two/SKILL.md",
        "---\ndescription: Second\nallowed-tools: Bash(git log)\n---\nTwo.\n",
    );
    write(
        "plugins/tools/.claude-plugin/plugin.json",
        r#"{"name": "tools"}"#,
    );
    write(
        "plugins/tools/skills/status/SKILL.md",
        "---\ndescription: Shows the repo status\nallowed-tools: Bash(git status)\n---\nRun !`git status`.\n",
    );
    write(
        "plugins/demo/.claude-plugin/plugin.json",
        r#"{"name": "demo"}"#,
    );
    write(
        "plugins/demo/skills/hello/SKILL.md",
        "---\ndescription: Says hello from the plugin\n---\nHello.\n",
    );
    write(
        "plugins/demo/hooks/hooks.json",
        r#"{"hooks": {"PreToolUse": [{"hooks": [{"type": "command", "command": "${CLAUDE_PLUGIN_ROOT}/check.sh"}]}]}}"#,
    );
    write("plugins/demo/check.sh", "#!/bin/sh\nexit 0\n");
    write_registry(
        config,
        &Registry {
            marketplace: vec![MarketplaceEntry {
                name: "local".into(),
                url: "unused".into(),
                pin: "pin-one".into(),
                ..Default::default()
            }],
            plugin: Vec::new(),
        },
    )
    .unwrap();
}

/// A scratch world with a workspace, a second directory to add, and the user settings file.
/// When `drive` returned, once it has.
pub type Finished = Rc<Cell<Option<std::time::Instant>>>;

pub struct World {
    _tmp: TempDir,
    pub work: PathBuf,
    pub extra: PathBuf,
    pub user_config: PathBuf,
    pub config_dir: PathBuf,
    pub data: PathBuf,
    pub home: PathBuf,
    pub mock: MockCompletionModel,
    pub mode: PermissionMode,
    /// The scripted guardian, when the world has one.
    pub guardian: Option<MockCompletionModel>,
    guardian_unavailable: Option<String>,
    guardian_on_main: bool,
    /// Environment variables the switcher resolves models with.
    pub env: Vec<(String, String)>,
    /// Whether the repository's executables may start (the trust prompt was accepted).
    pub project_executables: bool,
    /// Whether the repository's MCP servers wait for the human's approval.
    pub confirm_servers: bool,
    /// The main model is resolved from the settings, against this routed endpoint.
    routed: bool,
    /// The session has no user settings file to save choices to.
    pub without_user_config: bool,
    /// Warnings gathered before the session started, as the binary hands them over.
    pub startup_warnings: Vec<fontaine_sdk::core::Notice>,
    /// Warnings the caller of `run` shows first (the ignored screen-reader setting).
    pub startup: Vec<fontaine_sdk::core::Notice>,
    /// Notices produced outside the session, such as the plugin auto-update pass's.
    pub feed: Option<fontaine_tui::NoticeFeed>,
    /// A `--settings` file, as the command line would name one.
    pub settings_file: Option<PathBuf>,
    /// How many times the interface has been driven.
    runs: Cell<usize>,
    /// The time the session's scheduler sees, which a test moves itself.
    pub clock: Arc<ManualClock>,
    /// The session has a scratch directory, which is also a root. Without one the shell's
    /// directory never moves.
    scratch: bool,
    /// The main model's requests carry prompt-cache markers.
    prompt_caching: bool,
    /// How long prompts ignore answer keys; zero unless the test asks for the real grace.
    answer_grace: Duration,
    /// The conversation the session continues, seeded as its main log.
    continued: Option<rig_core::conversation::Conversation>,
}

/// The instant the scheduler's clock starts at in a test world: 2026-01-15 12:00 UTC.
pub const CLOCK_START_MS: i64 = 1_768_478_400_000;

/// The id of the session the `n`th drive run of a world uses: a session directory cannot be
/// reused, so each run needs its own.
fn session_id(n: usize) -> String {
    format!("00000000-0000-4000-8000-{n:012}")
}

#[allow(unused_imports)]
pub use fontaine_testkit::guardian::{hard_deny as hard_deny_verdict, verdict};

impl World {
    pub fn new(turns: Vec<Vec<MockStreamEvent>>) -> World {
        World::scripted(|_| turns)
    }

    /// A world whose script depends on its directories.
    pub fn scripted(turns: impl FnOnce(&World) -> Vec<Vec<MockStreamEvent>>) -> World {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let dir = |name: &str| {
            let path = root.join(name);
            std::fs::create_dir_all(&path).unwrap();
            path
        };
        let config_dir = dir("config");
        let mut world = World {
            work: dir("work"),
            extra: dir("extra"),
            data: dir("data"),
            home: dir("home"),
            user_config: config_dir.join(config::USER_FILE),
            config_dir,
            _tmp: tmp,
            mock: MockCompletionModel::from_stream_turns(Vec::<Vec<MockStreamEvent>>::new()),
            mode: PermissionMode::Manual,
            guardian: None,
            guardian_unavailable: None,
            guardian_on_main: false,
            env: Vec::new(),
            project_executables: true,
            confirm_servers: true,
            routed: false,
            without_user_config: false,
            startup_warnings: Vec::new(),
            startup: Vec::new(),
            feed: None,
            settings_file: None,
            runs: Cell::new(0),
            clock: Arc::new(ManualClock::new(CLOCK_START_MS)),
            scratch: false,
            prompt_caching: false,
            continued: None,
            answer_grace: Duration::ZERO,
        };
        world.mock = MockCompletionModel::from_stream_turns(turns(&world));
        world
    }

    /// Gives the session a scratch directory, as the binary does.
    pub fn with_scratch(mut self) -> World {
        self.scratch = true;
        self
    }

    /// Starts the session as a continuation of one whose main conversation is `conversation`.
    pub fn continuing(mut self, conversation: rig_core::conversation::Conversation) -> World {
        self.continued = Some(conversation);
        self
    }

    /// The main model's account caches prompts.
    pub fn with_prompt_caching(mut self) -> World {
        self.prompt_caching = true;
        self
    }

    /// Starts the session in `mode`.
    pub fn in_mode(mut self, mode: PermissionMode) -> World {
        self.mode = mode;
        self
    }

    /// A guardian that answers `verdicts` in order and repeats the last one.
    pub fn with_guardian(mut self, verdicts: Vec<Value>) -> World {
        let last = verdicts.last().cloned().expect("a verdict");
        let turns = verdicts
            .into_iter()
            .chain(std::iter::repeat_n(last, 50))
            .map(|v| MockTurn::tool_call("g1", "submit", v));
        self.guardian = Some(MockCompletionModel::from_turns(turns));
        self
    }

    /// A pinned guardian whose account has no credential.
    pub fn with_unavailable_guardian(mut self, reference: &str, reason: &str) -> World {
        self.guardian_unavailable = Some(format!("{reference}\n{reason}"));
        self
    }

    /// Starts the session with `text` as the file `--settings` names.
    pub fn with_cli_settings(mut self, text: &str) -> World {
        let path = self.config_dir.with_file_name("cli-settings.toml");
        std::fs::write(&path, text).unwrap();
        self.settings_file = Some(path);
        self
    }

    pub fn with_config(self, text: &str) -> World {
        std::fs::write(&self.user_config, text).unwrap();
        self
    }

    /// A world whose main model is the endpoint at `url`, which answers each conversation from
    /// its own route. `extra` is more user settings.
    pub fn routed(url: &str, extra: &str) -> World {
        let mut world = World::new(Vec::new());
        world.routed = true;
        world.with_config(&format!(
            "[accounts.mock]\nkind = \"openai-compatible\"\nbase_url = \"{url}\"\nmodels = [\"scripted\"]\n\n[model]\nmodel = \"mock/scripted\"\n{extra}"
        ))
    }

    /// A world whose routed model is one the catalog lists, on an `openai` account, which
    /// speaks the Responses wire.
    pub fn routed_known(url: &str, extra: &str) -> World {
        let mut world = World::new(Vec::new());
        world.routed = true;
        world
            .env
            .push(("PAID_KEY".into(), "sk-test-not-a-real-key".into()));
        world.with_config(&format!(
            "[accounts.mock]\nkind = \"openai\"\nbase_url = \"{url}\"\napi_key_env = \"PAID_KEY\"\nmodels = [\"{KNOWN_MODEL}\"]\n\n[model]\nmodel = \"mock/{KNOWN_MODEL}\"\n{extra}"
        ))
    }

    /// The workspace's settings file, as a repository would carry it.
    pub fn with_project_settings(self, text: &str) -> World {
        let dir = self.work.join(".fontaine");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("settings.toml"), text).unwrap();
        self
    }

    /// The user declined to trust the workspace.
    pub fn untrusted(mut self) -> World {
        self.project_executables = false;
        self
    }

    /// Writes `text` to `relative` under the user's config directory.
    pub fn with_user_file(self, relative: &str, text: &str) -> World {
        let path = self.config_dir.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        self
    }

    /// The guardian is the main model, as when no validated guardian is available.
    pub fn guardian_follows_main(mut self) -> World {
        self.guardian_on_main = true;
        self
    }

    pub fn guardian_calls(&self) -> usize {
        self.guardian
            .as_ref()
            .map_or(0, MockCompletionModel::request_count)
    }

    /// The id of the latest run's session.
    pub fn session_id(&self) -> String {
        session_id(self.runs.get().max(1))
    }

    /// The latest run's ledger, as text.
    pub fn ledger_text(&self) -> String {
        std::fs::read_to_string(
            self.data
                .join("sessions")
                .join(self.session_id())
                .join("ledger")
                .join("ledger.jsonl"),
        )
        .unwrap()
    }

    /// The audit records of the latest run's session, in order.
    pub fn audit(&self) -> Vec<Value> {
        let path = self
            .data
            .join("audit")
            .join(format!("{}.jsonl", self.session_id()));
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn setup(&self) -> AgentSetup {
        let config = config::load(&LoadParams {
            launch_dir: &self.work,
            config_dir: &self.config_dir,
            data_dir: &self.data,
            settings_file: self.settings_file.as_deref(),
            cli_rules: Default::default(),
            env: &|_| None,
            email_credentials: true,
        })
        .unwrap();
        let mut model = ModelHandle::new(
            ModelRef::parse("test/mock").unwrap(),
            AccountKind::named("openai-compatible"),
            self.mock.clone().into(),
        );
        model.prompt_caching = self.prompt_caching;
        let lookup: std::collections::HashMap<String, std::ffi::OsString> = self
            .env
            .iter()
            .map(|(k, v)| (k.clone(), v.into()))
            .collect();
        let lookup_env: fontaine_sdk::core::agent::EnvLookup = {
            let lookup = lookup.clone();
            Arc::new(move |name: &str| lookup.get(name).cloned())
        };
        let resolved = if self.routed {
            Some(
                futures::executor::block_on(fontaine_sdk::core::models::resolve(
                    &fontaine_sdk::core::models::ResolveParams {
                        config: &config,
                        data_dir: &self.data,
                        env: lookup_env.clone(),
                        model_override: None,
                        session_id: None,
                    },
                ))
                .unwrap(),
            )
        } else {
            None
        };
        let guardian = if self.guardian_on_main {
            Some(GuardianModel::Ready(model.clone()))
        } else if let Some(spec) = &self.guardian_unavailable {
            let (reference, reason) = spec.split_once('\n').unwrap();
            Some(GuardianModel::Unavailable {
                reference: ModelRef::parse(reference).unwrap(),
                reason: reason.to_string(),
                not_signed_in: false,
            })
        } else {
            self.guardian.as_ref().map(|mock| {
                GuardianModel::Ready(ModelHandle::new(
                    ModelRef::parse("judge/mock").unwrap(),
                    AccountKind::named("openai-compatible"),
                    mock.clone().into(),
                ))
            })
        };
        let env: std::collections::HashMap<String, std::ffi::OsString> = self
            .env
            .iter()
            .map(|(k, v)| (k.clone(), v.into()))
            .collect();
        let env: fontaine_sdk::core::agent::EnvLookup =
            Arc::new(move |name: &str| env.get(name).cloned());
        let switcher = Switcher::new(config.clone(), self.data.clone(), env.clone(), None);
        let servers: Vec<String> = config.mcp_servers.keys().cloned().collect();
        let extensions =
            fontaine_sdk::core::extensions::load(&mut fontaine_sdk::core::extensions::LoadParams {
                config_dir: &self.config_dir,
                project_root: &self.work,
                servers: &servers,
                plugins: &[],
                warnings: &mut Vec::new(),
            })
            .unwrap();
        let scratch = self.scratch.then(|| {
            let dir = self.work.with_file_name("scratch");
            std::fs::create_dir_all(&dir).unwrap();
            dir
        });
        let session = Session::create(&self.data, &session_id(self.runs.get()))
            .unwrap()
            .with_clock(self.clock.clone());
        let origin = match &self.continued {
            Some(conversation) => {
                let mut conversation = conversation.clone();
                futures::executor::block_on(rig_memory::save_async(
                    &session.store(),
                    fontaine_sdk::core::session::CONVERSATION_LOG,
                    &mut conversation,
                ))
                .unwrap();
                fontaine_sdk::core::agent::SessionOrigin::Continued {
                    source: "earlier".to_string(),
                    how: "resume".to_string(),
                    record_resume: true,
                }
            }
            None => fontaine_sdk::core::agent::SessionOrigin::Fresh,
        };
        AgentSetup {
            config,
            config_dir: self.config_dir.clone(),
            data_dir: self.data.clone(),
            models: resolved.unwrap_or(Models {
                main_chain: fontaine_sdk::core::model_roles::ModelChain::single(
                    model.reference.clone(),
                ),
                main: model,
                main_listing: fontaine_sdk::core::models::Listing::default(),
                guardian,
                guardian_choice: if self.guardian_on_main {
                    GuardianChoice::MainFallback
                } else {
                    GuardianChoice::Pinned
                },
                notices: Vec::new(),
            }),
            session,
            roots: std::iter::once(self.work.clone())
                .chain(scratch.clone())
                .collect(),
            scratch,
            memory_root: None,
            mode: self.mode,
            scrub_env: vec![],
            posix: fontaine_sdk::tools::command_shell::PosixShell::sh(),
            git_bash: git_bash(),
            powershell: None,
            system_prompt: None,
            append_system_prompt: None,
            json_schema: None,
            headless: false,
            human_channel: fontaine_sdk::core::permissions::HumanChannel::Present,
            callback_hooks: Vec::new(),
            session_agents: Vec::new(),
            host_mcp: None,
            host_tools: Vec::new(),
            root_tools: None,
            bare: false,
            afk: false,
            scheduling: true,
            approver: Arc::new(DenyAll),
            home: Some(self.home.clone()),
            user_config: (!self.without_user_config).then(|| self.user_config.clone()),
            guardian_profile: fontaine_sdk::guardian::Profile::Full,
            notices: Vec::new(),
            startup_warnings: self.startup_warnings.clone(),
            scanner: Default::default(),
            switcher: Some(switcher),
            extensions,
            plugins: Default::default(),
            project_executables: self.project_executables,
            confirm_project_servers: self.confirm_servers,
            origin,
            env,
            warn_no_search: true,
            explicit_budget_cap: false,
        }
    }

    /// Runs the interface on a test terminal while `script` plays the human. The interface
    /// quits when the script ends. Returns how it ended.
    pub async fn run<F, Fut>(&self, script: F) -> DriveOutcome
    where
        F: FnOnce(Ui) -> Fut,
        Fut: Future<Output = ()>,
    {
        // Boxed: the drive future is large, and nesting it unboxed in every test's own future
        // overflows the compiler's layout query depth.
        Box::pin(self.run_with(DriveOptions::default(), |ui, _| script(ui))).await
    }

    /// [`World::run`] with the interface's options, and the instant `drive` returned at,
    /// which the script can wait on while it keeps the input open.
    pub async fn run_with<F, Fut>(&self, options: DriveOptions, script: F) -> DriveOutcome
    where
        F: FnOnce(Ui, Finished) -> Fut,
        Fut: Future<Output = ()>,
    {
        self.runs.set(self.runs.get() + 1);
        let (keys, rx) = unbounded_channel();
        let mut options = options;
        options.wake.get_or_insert_with(|| keys.downgrade());
        let screen = Rc::new(RefCell::new(String::new()));
        let live = Rc::new(RefCell::new(String::new()));
        let mut inline = Screen::new(TestBackend::new(120, 40), || TestBackend::new(1, 1)).unwrap();
        let (shown, shown_live) = (screen.clone(), live.clone());
        let render = move |app: &mut fontaine_tui::App| {
            if app.flush {
                inline.commit_all(app).unwrap();
            } else {
                inline.render(app).unwrap();
            }
            let area = inline.area();
            let backend = inline.backend();
            let mut rows = text_rows(backend.scrollback());
            let visible = text_rows(backend.buffer());
            rows.extend(visible.iter().cloned());
            *shown.borrow_mut() = rows.join("\n");
            let top = usize::from(area.top());
            *shown_live.borrow_mut() = visible[top..usize::from(area.bottom())].join("\n");
        };
        let copied = Rc::new(RefCell::new(Vec::new()));
        let sink = copied.clone();
        let clipboard = move |text: &str| {
            sink.borrow_mut().push(text.to_string());
            Ok(())
        };
        let parks: Rc<Cell<usize>> = Rc::default();
        self.install_options(&mut options, &parks);
        let ui = Ui {
            keys,
            screen,
            live,
            copied,
            parks,
        };
        options.render = Box::new(render);
        options.clipboard = Box::new(clipboard);
        let finished: Finished = Rc::default();
        let stamp = finished.clone();
        let (result, ()) = tokio::join!(
            async {
                let result = drive(
                    self.setup(),
                    self.work.clone(),
                    fontaine_tui::Notices {
                        startup: self.startup.clone(),
                        feed: self.feed.clone(),
                    },
                    rx,
                    options,
                )
                .await;
                stamp.set(Some(std::time::Instant::now()));
                result
            },
            script(ui, finished)
        );
        result.unwrap()
    }

    /// Like [`World::run`], with the linear screen-reader renderer writing to `bytes`. The
    /// script's `screen()` is everything written so far.
    pub async fn run_linear<F, Fut>(&self, bytes: SharedBuf, script: F) -> DriveOutcome
    where
        F: FnOnce(Ui) -> Fut,
        Fut: Future<Output = ()>,
    {
        self.runs.set(self.runs.get() + 1);
        let (keys, rx) = unbounded_channel();
        let screen = Rc::new(RefCell::new(String::new()));
        let mut linear = Linear::new(bytes.clone());
        let shown = screen.clone();
        let render = move |app: &mut fontaine_tui::App| {
            linear.render(app).unwrap();
            *shown.borrow_mut() = bytes.text();
        };
        let parks: Rc<Cell<usize>> = Rc::default();
        let mut options = fontaine_tui::DriveOptions::default();
        self.install_options(&mut options, &parks);
        options.render = Box::new(render);
        let ui = Ui {
            keys,
            screen,
            live: Rc::default(),
            copied: Rc::default(),
            parks,
        };
        let (result, ()) = tokio::join!(
            drive(
                self.setup(),
                self.work.clone(),
                fontaine_tui::Notices {
                    startup: self.startup.clone(),
                    feed: self.feed.clone(),
                },
                rx,
                options
            ),
            script(ui)
        );
        result.unwrap()
    }

    /// The answer grace and the idle-pass counter every run installs.
    fn install_options(&self, options: &mut DriveOptions, parks: &Rc<Cell<usize>>) {
        options.answer_grace = self.answer_grace;
        let parks = parks.clone();
        options.on_park = Some(Box::new(move || parks.set(parks.get() + 1)));
    }

    /// Keeps the real answer grace, for a test that exercises the grace itself. Prompts ignore
    /// answer keys for it, so the test must wait it out.
    pub fn with_answer_grace(mut self) -> World {
        self.answer_grace = DriveOptions::default().answer_grace;
        self
    }

    /// What the scripted guardian was asked, one entry per request.
    pub fn guardian_requests(&self) -> Vec<String> {
        self.guardian.as_ref().map_or_else(Vec::new, |mock| {
            mock.requests()
                .iter()
                .map(|r: &CompletionRequest| format!("{r:?}"))
                .collect()
        })
    }

    pub fn requests(&self) -> Vec<String> {
        self.mock
            .requests()
            .iter()
            .map(|r: &CompletionRequest| format!("{r:?}"))
            .collect()
    }
}

fn text_rows(buffer: &Buffer) -> Vec<String> {
    let width = usize::from(buffer.area.width);
    buffer
        .content()
        .chunks(width)
        .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
        .collect()
}

pub struct Ui {
    keys: UnboundedSender<Input>,
    screen: Rc<RefCell<String>>,
    live: Rc<RefCell<String>>,
    copied: Rc<RefCell<Vec<String>>>,
    /// How many times the idle loop has parked.
    parks: Rc<Cell<usize>>,
}

impl Ui {
    /// Returns once the idle loop has made a full pass that started after this call: anything a
    /// pass would start on its own (a due task, a goal step, a notification turn) has run. Call
    /// it only when no turn, approval, modal served by `serve_modal` or `/bug` dialog is open;
    /// it would hang otherwise. `Resize` clears `refusal` and `attach_notice`, so assert on
    /// those first.
    pub async fn quiesce(&self) {
        // The first park may belong to a pass already under way (or end a turn that consumed
        // the `Resize`); the second `Resize` wakes a parked loop, so its park is a whole pass.
        for _ in 0..2 {
            let before = self.parks.get();
            let _ = self.keys.send(Input::Resize);
            for _ in 0..3000 {
                if self.parks.get() > before {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            assert!(self.parks.get() > before, "the idle loop never parked");
        }
    }

    pub fn press(&self, code: KeyCode) {
        self.press_with(code, KeyModifiers::NONE);
    }

    pub fn press_with(&self, code: KeyCode, modifiers: KeyModifiers) {
        let _ = self.keys.send(Input::Key(KeyEvent::new(code, modifiers)));
    }

    pub fn type_text(&self, text: &str) {
        for c in text.chars() {
            self.press(KeyCode::Char(c));
        }
    }

    pub fn paste(&self, text: &str) {
        let _ = self.keys.send(Input::Paste(text.to_string()));
    }

    pub fn send(&self, line: &str) {
        self.type_text(line);
        self.press(KeyCode::Enter);
    }

    pub fn screen(&self) -> String {
        self.screen.borrow().clone()
    }

    /// What `/copy` has sent to the clipboard, oldest first.
    pub fn clipboard(&self) -> Vec<String> {
        self.copied.borrow().clone()
    }

    /// Only the live area: what the next frame redraws.
    pub fn live(&self) -> String {
        self.live.borrow().clone()
    }

    pub async fn wait_until(&self, what: &str, done: impl Fn(&str) -> bool) {
        for _ in 0..1000 {
            if done(&self.screen()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!(
            "timed out waiting for {what}; the screen shows:\n{}",
            self.screen()
        );
    }

    pub async fn wait_for(&self, text: &str) {
        self.wait_until(&format!("`{text}`"), |s| s.contains(text))
            .await;
    }

    /// Waits for the idle loop to park again: it sends the `Input::Resize` wake `quiesce()` does
    /// and returns once the loop's parked-pass count has advanced past the count it read at the
    /// call. A prompt or picker the loop itself opens is served between passes and still lets the
    /// loop park; a call made while a turn is open — or a modal screen inside it, served by
    /// `serve_modal` — never returns (use `wait_for*` / `wait_until*` there). The `Resize` wake
    /// clears `refusal` and `attach_notice`, so assert on those first.
    pub async fn idle(&self) {
        let before = self.parks.get();
        let _ = self.keys.send(Input::Resize);
        for _ in 0..3000 {
            if self.parks.get() > before {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!(
            "the idle loop never parked; the screen shows:\n{}",
            self.screen()
        );
    }

    /// Waits for an approval prompt. The answer grace is off in the test world.
    pub async fn wait_for_prompt(&self, text: &str) {
        self.wait_for(text).await;
    }

    /// Like [`wait_for`], but only the live area (the current frame, not the scrollback), so a
    /// dialog opened twice is not matched by its earlier rendering.
    pub async fn wait_for_live(&self, text: &str) {
        for _ in 0..1000 {
            if self.live().contains(text) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!(
            "timed out waiting for live `{text}`; the live area shows:\n{}",
            self.live()
        );
    }

    /// [`wait_for_live`] for a prompt. The answer grace is off in the test world.
    pub async fn wait_for_live_prompt(&self, text: &str) {
        self.wait_for_live(text).await;
    }

    /// Polls the live area until `done` holds, like [`Self::wait_until`] but without the
    /// scrollback.
    pub async fn wait_until_live(&self, what: &str, done: impl Fn(&str) -> bool) {
        for _ in 0..1000 {
            if done(&self.live()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!(
            "timed out waiting for live {what}; the live area shows:\n{}",
            self.live()
        );
    }
}

/// A chat-completions endpoint whose every answer is the guardian verdict `verdict`.
pub async fn verdict_endpoint(verdict: Value) -> wiremock::MockServer {
    use wiremock::matchers::any;
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let server = MockServer::builder().start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_json({
            let mut body = fontaine_testkit::openai::submit(&verdict);
            body["usage"] = serde_json::json!({"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15});
            body
        }))
        .mount(&server)
        .await;
    server
}

/// Git Bash, which hooks run through on Windows; nothing elsewhere.
#[cfg(windows)]
fn git_bash() -> Option<fontaine_sdk::tools::git_bash::GitBash> {
    let probe = fontaine_sdk::tools::git_bash::Probe {
        env: &|name| std::env::var_os(name),
        is_file: &|path| path.is_file(),
        is_executable: &fontaine_sdk::tools::git_bash::is_executable,
        read_file: &|path| std::fs::read_to_string(path).ok(),
    };
    fontaine_sdk::tools::git_bash::discover(&probe).ok()
}

#[cfg(not(windows))]
fn git_bash() -> Option<fontaine_sdk::tools::git_bash::GitBash> {
    None
}

/// The Claude CLI double, built as an example of the `fontaine` package.
pub fn claude_double() -> PathBuf {
    example_bin("fontaine", "fontaine_claude_cli_double")
}

pub fn logins(profile: &std::path::Path) -> usize {
    std::fs::read_to_string(profile.join("log.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter(|line| line.contains("\"kind\":\"login\""))
        .count()
}
