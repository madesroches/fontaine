use std::collections::VecDeque;
use std::sync::atomic::AtomicUsize;

use crate::tools::gate::{AgentId, CallView, GateDecision, ROOT_AGENT, ToolGate};
use crate::tools::guarded::Guard;
use crate::tools::mcp::connect_transport;
use crate::tools::result_pipeline::ResultPipeline;
use rig_agent::tool::server::ToolServer;
use rig_core::tool::ToolContext;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ErrorData,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::{RoleServer, ServerHandler, ServiceExt};
use serde_json::json;

use crate::core::permissions::DenyAll;

use super::*;

struct Allow;

impl ToolGate for Allow {
    fn check<'a>(&'a self, call: CallView<'a>) -> BoxFuture<'a, GateDecision> {
        let args = call.args.clone();
        Box::pin(async move { GateDecision::Allow { args } })
    }
}

#[derive(Clone)]
struct Empty;

impl ServerHandler for Empty {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
}

/// A server with one tool, `echo`.
#[derive(Clone)]
struct Echoing;

impl ServerHandler for Echoing {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let schema = Arc::new(serde_json::Map::from_iter([(
            "type".to_string(),
            json!("object"),
        )]));
        Ok(ListToolsResult::with_all_items(vec![Tool::new(
            "echo", "Echo", schema,
        )]))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let text = format!(
            "echo {}",
            serde_json::Value::Object(request.arguments.unwrap_or_default())
        );
        Ok(CallToolResult::success(vec![ContentBlock::text(text)]).into())
    }
}

/// One live in-process server: the connection to it, and the task that serves it, which a
/// test aborts to make the server go away.
struct Live {
    connected: Connected,
    server: JoinHandle<()>,
}

async fn live(name: &str, kind: &'static str) -> Live {
    serve_live(name, kind, false).await
}

/// A live server that offers the `echo` tool.
async fn live_echo(name: &str, kind: &'static str) -> Live {
    serve_live(name, kind, true).await
}

async fn serve_live(name: &str, kind: &'static str, echoing: bool) -> Live {
    let (c2s, sfc) = tokio::io::duplex(8192);
    let (s2c, cfs) = tokio::io::duplex(8192);
    let server = tokio::spawn(async move {
        if echoing {
            let running = Echoing.serve((sfc, s2c)).await.expect("server start");
            let _ = running.waiting().await;
        } else {
            let running = Empty.serve((sfc, s2c)).await.expect("server start");
            let _ = running.waiting().await;
        }
    });
    let options = McpOptions::new(
        Guard {
            gate: Arc::new(Allow),
            results: Arc::new(ResultPipeline::new()),
            hide_mcp_names: false,
            pre_images: None,
            kills: None,
        },
        true,
    );
    let mut connected = connect_transport(name, (cfs, c2s), ToolServer::new().run(), &options)
        .await
        .expect("connect");
    connected.kind = kind;
    Live { connected, server }
}

type Outcome = Result<Live, McpError>;

/// Answers each connect with the next scripted outcome and counts the attempts. An empty
/// script never answers.
struct Script {
    outcomes: Mutex<VecDeque<Outcome>>,
    attempts: AtomicUsize,
    servers: Mutex<Vec<JoinHandle<()>>>,
    times: Mutex<Vec<Instant>>,
    /// What each `register_tombstone` was handed.
    tombstones: Mutex<Vec<(Vec<LiveTool>, RestartFn)>>,
    unregistered: AtomicUsize,
}

impl Script {
    fn new(outcomes: Vec<Outcome>) -> Arc<Script> {
        Arc::new(Script {
            outcomes: Mutex::new(outcomes.into()),
            attempts: AtomicUsize::new(0),
            servers: Mutex::new(Vec::new()),
            times: Mutex::new(Vec::new()),
            tombstones: Mutex::new(Vec::new()),
            unregistered: AtomicUsize::new(0),
        })
    }

    fn registered(&self) -> usize {
        self.tombstones.lock().unwrap().len()
    }

    fn unregistered(&self) -> usize {
        self.unregistered.load(Ordering::SeqCst)
    }

    /// The restart the latest tombstone was registered with.
    fn restart(&self) -> RestartFn {
        self.tombstones
            .lock()
            .unwrap()
            .last()
            .expect("a tombstone was registered")
            .1
            .clone()
    }

    /// Ends the server the latest connection is served by.
    fn kill_server(&self) {
        self.servers.lock().unwrap().remove(0).abort();
    }

    fn attempts(&self) -> usize {
        self.attempts.load(Ordering::SeqCst)
    }

    fn gaps(&self) -> Vec<u64> {
        let times = self.times.lock().unwrap();
        times
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).as_secs())
            .collect()
    }
}

impl McpConnector for Script {
    fn connect<'a>(&'a self, _spec: &'a ServerSpec) -> BoxFuture<'a, Result<Connected, McpError>> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        self.times.lock().unwrap().push(Instant::now());
        let next = self.outcomes.lock().unwrap().pop_front();
        Box::pin(async move {
            match next {
                Some(Ok(live)) => {
                    self.servers.lock().unwrap().push(live.server);
                    Ok(live.connected)
                }
                Some(Err(error)) => Err(error),
                None => std::future::pending().await,
            }
        })
    }

    fn register_tombstone(&self, _: &ServerSpec, tools: Vec<LiveTool>, restart: RestartFn) {
        self.tombstones.lock().unwrap().push((tools, restart));
    }

    fn unregister_tombstone(&self, _: &str) {
        self.unregistered.fetch_add(1, Ordering::SeqCst);
    }
}

#[derive(Default)]
struct Said {
    notices: Mutex<Vec<String>>,
    warnings: Mutex<Vec<String>>,
}

struct Recording(Arc<Said>);

impl Approver for Recording {
    fn approve<'a>(
        &'a self,
        request: crate::core::permissions::ApprovalRequest,
    ) -> BoxFuture<'a, crate::core::permissions::Answer> {
        DenyAll.approve(request)
    }

    fn notice(&self, message: &str) {
        self.0.notices.lock().unwrap().push(message.to_string());
    }

    fn warn(&self, message: &str) {
        self.0.warnings.lock().unwrap().push(message.to_string());
    }
}

struct Rig {
    script: Arc<Script>,
    said: Arc<Said>,
    refreshed: Arc<AtomicUsize>,
    supervisor: Arc<Supervisor>,
}

fn rig(outcomes: Vec<Outcome>) -> Rig {
    rig_with(outcomes, false)
}

fn rig_with(outcomes: Vec<Outcome>, headless: bool) -> Rig {
    let script = Script::new(outcomes);
    let said = Arc::new(Said::default());
    let refreshed = Arc::new(AtomicUsize::new(0));
    let counter = refreshed.clone();
    let supervisor = Supervisor::new(
        script.clone(),
        Arc::new(Recording(said.clone())),
        Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }),
        headless,
    );
    Rig {
        script,
        said,
        refreshed,
        supervisor,
    }
}

fn spec(kind: &str) -> ServerSpec {
    use crate::tools::mcp::Transport;
    ServerSpec {
        name: "srv".to_string(),
        transport: match kind {
            "http" => Transport::Http {
                url: "http://unused.test/mcp".to_string(),
                headers: Default::default(),
                headers_helper: None,
                credentials: Arc::new(rmcp::transport::auth::InMemoryCredentialStore::new()),
                states: Arc::new(rmcp::transport::auth::InMemoryStateStore::new()),
            },
            _ => Transport::Stdio {
                command: "unused".to_string(),
                args: Vec::new(),
                env_vars: Vec::new(),
                env: Vec::new(),
                cwd: std::env::temp_dir(),
            },
        },
    }
}

fn error(kind: McpErrorKind) -> McpError {
    McpError::new("srv", kind, "scripted failure", None)
}

fn transient() -> Outcome {
    Err(error(McpErrorKind::Transient))
}

fn permanent() -> Outcome {
    Err(error(McpErrorKind::Permanent))
}

/// Lets spawned tasks run, with time paused.
async fn settle() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

async fn wait_for(slot: &ServerSlot, wanted: McpServerState) {
    // Paused time: the background schedule runs for minutes.
    for _ in 0..2000 {
        if slot.state() == wanted {
            return;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    panic!("the state is {:?}, not {wanted:?}", slot.state());
}

#[tokio::test(start_paused = true)]
async fn the_backoff_schedule_is_1_2_4_8_16_seconds_and_five_failures_end_it() {
    let rig = rig(vec![
        Ok(live("srv", "http").await),
        transient(),
        transient(),
        transient(),
        transient(),
        transient(),
    ]);
    let (slot, result) = rig.supervisor.start(spec("http")).await;
    assert!(result.is_ok());
    let first = rig.script.servers.lock().unwrap().remove(0);
    first.abort();
    wait_for(
        &slot,
        McpServerState::Failed("MCP server `srv`: scripted failure".into()),
    )
    .await;
    assert_eq!(rig.script.attempts(), 6);
    assert_eq!(rig.script.gaps(), [1, 2, 4, 8, 16]);
    let warnings = rig.said.warnings.lock().unwrap().clone();
    assert_eq!(
        warnings,
        ["MCP server `srv` disconnected · run /mcp reconnect srv"]
    );
}

#[tokio::test(start_paused = true)]
async fn the_state_counts_the_attempts_while_reconnecting() {
    let rig = rig(vec![
        Ok(live("srv", "http").await),
        transient(),
        transient(),
    ]);
    let (slot, _) = rig.supervisor.start(spec("http")).await;
    rig.script.servers.lock().unwrap().remove(0).abort();
    wait_for(&slot, McpServerState::Reconnecting { attempt: 1 }).await;
    wait_for(&slot, McpServerState::Reconnecting { attempt: 2 }).await;
    wait_for(&slot, McpServerState::Reconnecting { attempt: 3 }).await;
}

#[tokio::test(start_paused = true)]
async fn a_dropped_http_server_is_reconnected_and_the_toolsets_refreshed() {
    let rig = rig(vec![
        Ok(live("srv", "http").await),
        transient(),
        Ok(live("srv", "http").await),
    ]);
    let (slot, _) = rig.supervisor.start(spec("http")).await;
    assert_eq!(rig.refreshed.load(Ordering::SeqCst), 0);
    rig.script.servers.lock().unwrap().remove(0).abort();
    wait_for(&slot, McpServerState::Reconnecting { attempt: 2 }).await;
    wait_for(&slot, McpServerState::connected(0)).await;
    assert_eq!(rig.script.attempts(), 3);
    // The loss rebuilt the mention snapshot once and the reconnect's install once.
    assert_eq!(rig.refreshed.load(Ordering::SeqCst), 2);
    let notices = rig.said.notices.lock().unwrap().clone();
    assert_eq!(notices, ["MCP server `srv` reconnected"]);
    // The new connection is watched too: losing it starts another round.
    rig.script.servers.lock().unwrap().remove(0).abort();
    wait_for(&slot, McpServerState::Reconnecting { attempt: 1 }).await;
}

#[tokio::test(start_paused = true)]
async fn a_transport_failure_signal_closes_the_connection_and_starts_the_backoff() {
    let first = live("srv", "http").await;
    let failed = first.connected.transport_failed.clone();
    let connection = first.connected.connection.clone();
    let rig = rig(vec![Ok(first), transient()]);
    let (slot, _) = rig.supervisor.start(spec("http")).await;
    // The server task is still running: only the signal says the transport is dead.
    failed.notify_one();
    wait_for(&slot, McpServerState::Reconnecting { attempt: 1 }).await;
    assert!(connection.is_closed());
}

#[tokio::test(start_paused = true)]
async fn a_list_changed_notification_refreshes_the_listings_and_rebuilds_the_mentions() {
    let first = live("srv", "http").await;
    // Notified before the watcher waits: the permit the notification stores is consumed by
    // its first `notified()`.
    let changed = first.connected.listings_changed();
    let rig = rig(vec![Ok(first)]);
    let (_slot, _) = rig.supervisor.start(spec("http")).await;
    assert_eq!(rig.refreshed.load(Ordering::SeqCst), 0);
    changed.notify_one();
    for _ in 0..200 {
        if rig.refreshed.load(Ordering::SeqCst) == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert_eq!(rig.refreshed.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn a_lost_connection_rebuilds_the_mentions_and_so_does_the_final_failure() {
    let rig = rig(vec![Ok(live("srv", "http").await), permanent()]);
    let (slot, _) = rig.supervisor.start(spec("http")).await;
    rig.script.servers.lock().unwrap().remove(0).abort();
    wait_for(
        &slot,
        McpServerState::Failed("MCP server `srv`: scripted failure".into()),
    )
    .await;
    // Once when the connection is dropped, once when the reconnect gives up.
    assert_eq!(rig.refreshed.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn a_permanent_error_ends_the_reconnecting_at_once() {
    let rig = rig(vec![Ok(live("srv", "http").await), permanent()]);
    let (slot, _) = rig.supervisor.start(spec("http")).await;
    rig.script.servers.lock().unwrap().remove(0).abort();
    wait_for(
        &slot,
        McpServerState::Failed("MCP server `srv`: scripted failure".into()),
    )
    .await;
    assert_eq!(rig.script.attempts(), 2);
    assert_eq!(rig.said.warnings.lock().unwrap().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_stdio_exit_marks_the_server_failed_without_retrying() {
    let rig = rig(vec![Ok(live("srv", "stdio").await)]);
    let (slot, _) = rig.supervisor.start(spec("stdio")).await;
    rig.script.servers.lock().unwrap().remove(0).abort();
    wait_for(&slot, McpServerState::Failed("the server exited".into())).await;
    tokio::time::sleep(Duration::from_secs(120)).await;
    assert_eq!(rig.script.attempts(), 1);
    assert_eq!(
        rig.said.warnings.lock().unwrap().clone(),
        ["MCP server `srv` disconnected · run /mcp reconnect srv"]
    );
}

#[tokio::test(start_paused = true)]
async fn a_connection_we_close_ourselves_does_not_trigger_a_reconnect() {
    let rig = rig(vec![Ok(live("srv", "http").await)]);
    let (slot, _) = rig.supervisor.start(spec("http")).await;
    slot.closing.store(true, Ordering::SeqCst);
    let connection = lock(&slot.connection, "test")
        .as_ref()
        .unwrap()
        .connection
        .clone();
    connection.close().await;
    settle().await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(rig.script.attempts(), 1);
    assert_eq!(slot.state(), McpServerState::connected(0));
}

#[tokio::test(start_paused = true)]
async fn startup_retries_a_transient_http_failure_three_times_after_1_2_and_4_seconds() {
    let rig = rig(vec![transient(), transient(), transient(), transient()]);
    let (slot, result) = rig.supervisor.start(spec("http")).await;
    assert!(result.is_err());
    assert_eq!(rig.script.attempts(), 4);
    assert_eq!(rig.script.gaps(), [1, 2, 4]);
    assert!(matches!(slot.state(), McpServerState::Failed(_)));
}

#[tokio::test(start_paused = true)]
async fn startup_succeeds_on_a_retry() {
    let rig = rig(vec![transient(), Ok(live("srv", "http").await)]);
    let (slot, result) = rig.supervisor.start(spec("http")).await;
    assert!(result.is_ok());
    assert_eq!(slot.state(), McpServerState::connected(0));
    assert_eq!(rig.script.attempts(), 2);
}

#[tokio::test(start_paused = true)]
async fn startup_does_not_retry_a_permanent_error_or_a_stdio_server() {
    let rig_permanent = rig(vec![permanent(), Ok(live("srv", "http").await)]);
    let (_, result) = rig_permanent.supervisor.start(spec("http")).await;
    assert!(result.is_err());
    assert_eq!(rig_permanent.script.attempts(), 1);

    let rig_stdio = rig(vec![transient(), Ok(live("srv", "stdio").await)]);
    let (_, result) = rig_stdio.supervisor.start(spec("stdio")).await;
    assert!(result.is_err());
    assert_eq!(rig_stdio.script.attempts(), 1);
}

#[tokio::test(start_paused = true)]
async fn startup_gives_up_at_the_deadline_and_never_retries_a_timed_out_attempt() {
    // An empty script never answers.
    let rig = rig(vec![]);
    let started = Instant::now();
    let (slot, result) = rig.supervisor.start(spec("http")).await;
    let error = result.expect_err("nobody answers");
    assert_eq!(error.kind, McpErrorKind::Transient);
    assert_eq!(rig.script.attempts(), 1);
    assert_eq!(started.elapsed(), STARTUP_DEADLINE);
    assert!(matches!(slot.state(), McpServerState::Failed(_)));
}

#[tokio::test(start_paused = true)]
async fn a_retry_whose_backoff_would_pass_the_deadline_is_not_started() {
    // The first attempt takes 28 seconds before it fails; the 1 s wait fits, the 2 s one
    // would end after the deadline.
    struct Slow(AtomicUsize);
    impl McpConnector for Slow {
        fn connect<'a>(&'a self, _: &'a ServerSpec) -> BoxFuture<'a, Result<Connected, McpError>> {
            let n = self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if n == 0 {
                    tokio::time::sleep(Duration::from_secs(28)).await;
                }
                Err(error(McpErrorKind::Transient))
            })
        }
    }
    let slow = Arc::new(Slow(AtomicUsize::new(0)));
    let supervisor = Supervisor::new(
        slow.clone(),
        Arc::new(Recording(Arc::default())),
        Arc::new(|| {}),
        false,
    );
    let started = Instant::now();
    let (_, result) = supervisor.start(spec("http")).await;
    assert!(result.is_err());
    assert_eq!(slow.0.load(Ordering::SeqCst), 2);
    assert_eq!(started.elapsed(), Duration::from_secs(29));
}

#[tokio::test(start_paused = true)]
async fn a_manual_reconnect_replaces_the_connection_without_backoff() {
    let rig = rig(vec![
        Ok(live("srv", "http").await),
        Ok(live("srv", "http").await),
    ]);
    let (slot, _) = rig.supervisor.start(spec("http")).await;
    let before = Instant::now();
    let first_connection = lock(&slot.connection, "test")
        .as_ref()
        .unwrap()
        .connection
        .clone();
    rig.supervisor.reconnect(&slot).await.expect("reconnects");
    assert_eq!(Instant::now(), before, "no backoff");
    assert!(first_connection.is_closed());
    assert_eq!(slot.state(), McpServerState::connected(0));
    assert_eq!(rig.script.attempts(), 2);
    assert_eq!(rig.refreshed.load(Ordering::SeqCst), 1);
    // Closing the old connection ourselves started no reconnect of its own.
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(rig.script.attempts(), 2);
    assert!(rig.said.warnings.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_manual_reconnect_revives_a_failed_server_and_reports_a_failure() {
    let rig = rig(vec![
        permanent(),
        Ok(live("srv", "stdio").await),
        permanent(),
    ]);
    let (slot, _) = rig.supervisor.start(spec("stdio")).await;
    assert!(matches!(slot.state(), McpServerState::Failed(_)));
    rig.supervisor.reconnect(&slot).await.expect("it comes up");
    assert_eq!(slot.state(), McpServerState::connected(0));
    let error = rig.supervisor.reconnect(&slot).await.unwrap_err();
    assert_eq!(error.kind, McpErrorKind::Permanent);
    assert!(matches!(slot.state(), McpServerState::Failed(_)));
}

#[tokio::test(start_paused = true)]
async fn dropping_the_servers_ends_their_watchers_without_a_reconnect() {
    let rig = rig(vec![Ok(live("srv", "http").await)]);
    let (slot, _) = rig.supervisor.start(spec("http")).await;
    let servers = McpServers::default();
    servers.insert(slot.clone());
    assert_eq!(
        servers.states(),
        [("srv".to_string(), McpServerState::connected(0))]
    );
    drop(servers);
    settle().await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(rig.script.attempts(), 1);
    assert!(slot.closing.load(Ordering::SeqCst));
}

#[tokio::test(start_paused = true)]
async fn removing_a_server_closes_its_connection_and_a_remote_one_is_not_reconnected() {
    let live = live("srv", "http").await;
    let connection = live.connected.connection.clone();
    let rig = rig(vec![Ok(live)]);
    let (slot, _) = rig.supervisor.start(spec("http")).await;
    let servers = McpServers::default();
    servers.insert(slot.clone());
    let tools = ToolServer::new().run();

    assert_eq!(
        servers.remove("srv", &tools, MCP_DRAIN_BOUND).await,
        Some(true)
    );
    assert!(connection.is_closed());
    assert!(servers.states().is_empty());
    assert!(slot.closing.load(Ordering::SeqCst));
    assert_eq!(
        servers.remove("srv", &tools, MCP_DRAIN_BOUND).await,
        None,
        "a server with no slot is not removed twice"
    );
    settle().await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(rig.script.attempts(), 1, "unloading is not a loss");
    assert!(rig.said.warnings.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn the_final_close_retires_the_slot_and_closes_its_connection_without_a_reconnect() {
    let live = live("srv", "http").await;
    let connection = live.connected.connection.clone();
    let rig = rig(vec![Ok(live)]);
    let (slot, _) = rig.supervisor.start(spec("http")).await;
    let servers = McpServers::default();
    servers.insert(slot.clone());

    servers.retire_all();
    assert!(slot.closing.load(Ordering::SeqCst));
    servers.close_all_final(Duration::from_millis(250)).await;

    assert!(connection.is_closed());
    assert!(lock(&slot.connection, "test").is_none());
    settle().await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(rig.script.attempts(), 1, "closing for good is not a loss");
    assert!(rig.said.warnings.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn removing_a_failed_server_just_drops_its_slot() {
    let rig = rig(vec![permanent()]);
    let (slot, _) = rig.supervisor.start(spec("stdio")).await;
    let servers = McpServers::default();
    servers.insert(slot);
    let tools = ToolServer::new().run();
    assert_eq!(
        servers.remove("srv", &tools, MCP_DRAIN_BOUND).await,
        Some(true)
    );
    assert!(servers.states().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_connection_finishing_after_the_server_is_removed_is_handed_back() {
    let rig = rig(vec![Ok(live("srv", "http").await)]);
    let (slot, _) = rig.supervisor.start(spec("http")).await;
    let generation = slot.generation.load(Ordering::SeqCst);
    let servers = McpServers::default();
    servers.insert(slot.clone());
    let tools = ToolServer::new().run();
    servers.remove("srv", &tools, MCP_DRAIN_BOUND).await;

    let late = live("srv", "http").await.connected;
    assert!(rig.supervisor.install(&slot, late, generation).is_err());
    assert!(slot.closing.load(Ordering::SeqCst));
    assert!(lock(&slot.connection, "test").is_none());
}

const RESTARTS_ON_CALL: &str = "the server exited · restarts on next call";

fn failed_with_a_tombstone() -> McpServerState {
    McpServerState::Failed(RESTARTS_ON_CALL.into())
}

fn root() -> ToolContext {
    let mut context = ToolContext::new();
    context
        .insert(AgentId(ROOT_AGENT.to_string()))
        .expect("a fresh context takes the agent id");
    context
}

/// Runs `tool` of a restarted server's tools by its registered name.
async fn dispatch(tools: &[LiveTool], name: &str, args: serde_json::Value) -> String {
    let tool = tools
        .iter()
        .find(|tool| tool.definition.name == name)
        .expect("the restarted server offers the tool");
    let output = (*tool.callback)(&mut root(), args)
        .await
        .expect("the call succeeds");
    output.as_text().expect("plain text").to_string()
}

async fn headless_stdio(outcomes: Vec<Outcome>) -> (Rig, Arc<ServerSlot>) {
    let rig = rig_with(outcomes, true);
    let (slot, result) = rig.supervisor.start(spec("stdio")).await;
    assert!(result.is_ok());
    (rig, slot)
}

#[tokio::test(start_paused = true)]
async fn headless_a_remote_server_keeps_retrying_after_five_transient_failures() {
    let rig = rig_with(
        vec![
            Ok(live("srv", "http").await),
            transient(),
            transient(),
            transient(),
            transient(),
            transient(),
            transient(),
            transient(),
            transient(),
            Ok(live("srv", "http").await),
        ],
        true,
    );
    let (slot, _) = rig.supervisor.start(spec("http")).await;
    rig.script.kill_server();
    wait_for(&slot, McpServerState::Retrying).await;
    assert_eq!(rig.script.attempts(), 6, "the fifth attempt has failed");
    assert!(rig.said.warnings.lock().unwrap().is_empty());
    wait_for(&slot, McpServerState::connected(0)).await;
    assert_eq!(rig.script.attempts(), 10);
    assert_eq!(rig.script.gaps(), [1, 2, 4, 8, 16, 32, 60, 60, 60]);
    assert_eq!(
        rig.said.notices.lock().unwrap().clone(),
        ["MCP server `srv` reconnected"]
    );
    assert!(rig.said.warnings.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn headless_a_permanent_error_in_the_window_ends_it_as_failed() {
    let rig = rig_with(
        vec![
            Ok(live("srv", "http").await),
            transient(),
            transient(),
            transient(),
            transient(),
            transient(),
            transient(),
            permanent(),
            transient(),
        ],
        true,
    );
    let (slot, _) = rig.supervisor.start(spec("http")).await;
    rig.script.kill_server();
    wait_for(
        &slot,
        McpServerState::Failed("MCP server `srv`: scripted failure".into()),
    )
    .await;
    assert_eq!(rig.script.attempts(), 8);
    tokio::time::sleep(Duration::from_secs(300)).await;
    assert_eq!(rig.script.attempts(), 8);
    assert_eq!(rig.said.warnings.lock().unwrap().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn headless_the_thirty_minute_window_ends_the_retrying_with_one_warning() {
    let mut outcomes = vec![Ok(live("srv", "http").await)];
    outcomes.extend((0..100).map(|_| transient()));
    let rig = rig_with(outcomes, true);
    let (slot, _) = rig.supervisor.start(spec("http")).await;
    rig.script.kill_server();
    tokio::time::sleep(Duration::from_secs(25 * 60)).await;
    assert_eq!(slot.state(), McpServerState::Retrying);
    assert!(rig.said.warnings.lock().unwrap().is_empty());
    tokio::time::sleep(Duration::from_secs(6 * 60)).await;
    assert_eq!(
        slot.state(),
        McpServerState::Failed("MCP server `srv`: scripted failure".into())
    );
    let attempts = rig.script.attempts();
    assert!(attempts < 40, "{attempts} attempts in half an hour");
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert_eq!(rig.script.attempts(), attempts, "it stopped trying");
    assert_eq!(
        rig.said.warnings.lock().unwrap().clone(),
        ["MCP server `srv` disconnected · run /mcp reconnect srv"]
    );
}

#[tokio::test(start_paused = true)]
async fn headless_a_manual_reconnect_in_the_window_supersedes_the_retrying() {
    let rig = rig_with(
        vec![
            Ok(live("srv", "http").await),
            transient(),
            transient(),
            transient(),
            transient(),
            transient(),
            Ok(live("srv", "http").await),
            transient(),
        ],
        true,
    );
    let (slot, _) = rig.supervisor.start(spec("http")).await;
    rig.script.kill_server();
    wait_for(&slot, McpServerState::Retrying).await;
    rig.supervisor.reconnect(&slot).await.expect("reconnects");
    assert_eq!(slot.state(), McpServerState::connected(0));
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert_eq!(
        rig.script.attempts(),
        7,
        "the retrying consumed nothing more"
    );
    assert_eq!(slot.state(), McpServerState::connected(0));
}

#[tokio::test(start_paused = true)]
async fn interactive_five_attempts_end_as_failed_with_no_further_attempt() {
    let mut outcomes = vec![Ok(live("srv", "http").await)];
    outcomes.extend((0..10).map(|_| transient()));
    let rig = rig(outcomes);
    let (slot, _) = rig.supervisor.start(spec("http")).await;
    rig.script.kill_server();
    wait_for(
        &slot,
        McpServerState::Failed("MCP server `srv`: scripted failure".into()),
    )
    .await;
    tokio::time::sleep(Duration::from_secs(30 * 60)).await;
    assert_eq!(rig.script.attempts(), 6);
}

#[tokio::test(start_paused = true)]
async fn headless_a_remote_server_with_a_permanent_error_never_retries_in_the_background() {
    let rig = rig_with(vec![permanent()], true);
    let (slot, result) = rig.supervisor.start(spec("http")).await;
    assert!(result.is_err());
    assert!(matches!(slot.state(), McpServerState::Failed(_)));
    assert_eq!(rig.script.attempts(), 1);
}

#[tokio::test(start_paused = true)]
async fn interactive_a_stdio_exit_leaves_no_tombstone() {
    let rig = rig(vec![Ok(live_echo("srv", "stdio").await)]);
    let (slot, _) = rig.supervisor.start(spec("stdio")).await;
    rig.script.kill_server();
    wait_for(&slot, McpServerState::Failed("the server exited".into())).await;
    assert_eq!(rig.script.registered(), 0);
}

#[tokio::test(start_paused = true)]
async fn headless_a_stdio_exit_keeps_the_tools_and_a_call_restarts_the_server() {
    let (rig, slot) = headless_stdio(vec![
        Ok(live_echo("srv", "stdio").await),
        Ok(live_echo("srv", "stdio").await),
    ])
    .await;
    rig.script.kill_server();
    wait_for(&slot, failed_with_a_tombstone()).await;
    assert_eq!(rig.script.registered(), 1);
    let stood_in = rig.script.tombstones.lock().unwrap()[0].0.clone();
    assert_eq!(stood_in.len(), 1);
    assert_eq!(stood_in[0].definition.name, "mcp__srv__echo");
    assert_eq!(
        rig.said.warnings.lock().unwrap().clone(),
        ["MCP server `srv` disconnected · run /mcp reconnect srv"]
    );
    // Nothing starts it again until a call asks.
    tokio::time::sleep(Duration::from_secs(300)).await;
    assert_eq!(rig.script.attempts(), 1);

    let restarted = (rig.script.restart())().await.expect("the server restarts");
    assert_eq!(rig.script.attempts(), 2);
    assert_eq!(slot.state(), McpServerState::connected(1));
    assert_eq!(rig.script.unregistered(), 1, "the live tools replaced them");
    assert_eq!(
        dispatch(&restarted, "mcp__srv__echo", json!({"a": 1})).await,
        "echo {\"a\":1}"
    );
    assert_eq!(
        rig.said.notices.lock().unwrap().clone(),
        ["MCP server `srv` restarted"]
    );
}

#[tokio::test(start_paused = true)]
async fn headless_concurrent_calls_to_stand_ins_connect_once() {
    let (rig, slot) = headless_stdio(vec![
        Ok(live_echo("srv", "stdio").await),
        Ok(live_echo("srv", "stdio").await),
        Ok(live_echo("srv", "stdio").await),
    ])
    .await;
    rig.script.kill_server();
    wait_for(&slot, failed_with_a_tombstone()).await;
    let restart = rig.script.restart();
    let (a, b, c) = tokio::join!(restart(), restart(), restart());
    assert!(a.is_ok() && b.is_ok() && c.is_ok());
    assert_eq!(rig.script.attempts(), 2, "one connect for three calls");
    assert_eq!(slot.restarts.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn headless_a_failed_restart_returns_the_error_and_keeps_the_tombstone() {
    let (rig, slot) = headless_stdio(vec![
        Ok(live_echo("srv", "stdio").await),
        permanent(),
        Ok(live_echo("srv", "stdio").await),
    ])
    .await;
    rig.script.kill_server();
    wait_for(&slot, failed_with_a_tombstone()).await;
    let restart = rig.script.restart();
    let error = restart().await.err().expect("the server does not start");
    assert_eq!(error.kind, McpErrorKind::Permanent);
    assert_eq!(slot.state(), failed_with_a_tombstone());
    assert_eq!(rig.script.unregistered(), 0);
    assert!(lock(&slot.tombstone, "test").is_some());
    assert!(restart().await.is_ok(), "a later call tries again");
    assert_eq!(slot.state(), McpServerState::connected(1));
}

#[tokio::test(start_paused = true)]
async fn headless_the_fourth_loss_removes_the_tombstone_and_fails_the_slot() {
    let mut outcomes = Vec::new();
    for _ in 0..4 {
        outcomes.push(Ok(live_echo("srv", "stdio").await));
    }
    let (rig, slot) = headless_stdio(outcomes).await;
    for _ in 0..MAX_STDIO_RESTARTS {
        rig.script.kill_server();
        wait_for(&slot, failed_with_a_tombstone()).await;
        (rig.script.restart())().await.expect("the server restarts");
    }
    assert_eq!(rig.script.registered(), 3);
    rig.script.kill_server();
    wait_for(
        &slot,
        McpServerState::Failed("exited more than 3 times".into()),
    )
    .await;
    assert_eq!(rig.script.registered(), 3, "no fourth tombstone");
    assert!(lock(&slot.tombstone, "test").is_none());
    assert_eq!(rig.script.attempts(), 4);
}

#[tokio::test(start_paused = true)]
async fn headless_a_first_connection_failure_creates_no_tombstone() {
    let (rig, slot) = {
        let rig = rig_with(vec![permanent()], true);
        let (slot, result) = rig.supervisor.start(spec("stdio")).await;
        assert!(result.is_err());
        (rig, slot)
    };
    assert!(matches!(slot.state(), McpServerState::Failed(_)));
    assert_eq!(rig.script.registered(), 0);
}

#[tokio::test(start_paused = true)]
async fn headless_a_manual_reconnect_clears_the_tombstone() {
    let (rig, slot) = headless_stdio(vec![
        Ok(live_echo("srv", "stdio").await),
        Ok(live_echo("srv", "stdio").await),
    ])
    .await;
    rig.script.kill_server();
    wait_for(&slot, failed_with_a_tombstone()).await;
    rig.supervisor.reconnect(&slot).await.expect("reconnects");
    assert_eq!(rig.script.unregistered(), 1);
    assert!(lock(&slot.tombstone, "test").is_none());
    assert_eq!(slot.restarts.load(Ordering::SeqCst), 0);
    // The stale restart no longer starts anything: the server is running.
    let restart = rig.script.restart();
    assert!(restart().await.is_ok());
    assert_eq!(rig.script.attempts(), 2);
}

#[tokio::test(start_paused = true)]
async fn headless_removing_a_tombstoned_server_takes_the_stand_ins_out() {
    let (rig, slot) = headless_stdio(vec![Ok(live_echo("srv", "stdio").await)]).await;
    rig.script.kill_server();
    wait_for(&slot, failed_with_a_tombstone()).await;
    let servers = McpServers::default();
    servers.insert(slot.clone());
    let tools = ToolServer::new().run();
    assert_eq!(
        servers.remove("srv", &tools, MCP_DRAIN_BOUND).await,
        Some(true)
    );
    assert_eq!(rig.script.unregistered(), 1);
    let error = (rig.script.restart())()
        .await
        .err()
        .expect("a removed server is not restarted");
    assert!(chain(&error).contains("no longer restarted"));
    assert_eq!(rig.script.attempts(), 1);
}

#[cfg(unix)]
fn as_callback<F: rig_core::serve::adapters::ToolCallback + 'static>(
    callback: F,
) -> Arc<dyn rig_core::serve::adapters::ToolCallback> {
    Arc::new(callback)
}

// A server process that never answers keeps the connect pending until the call is dropped.
#[cfg(unix)]
#[tokio::test]
async fn a_restart_dropped_mid_connect_puts_the_stand_ins_back() {
    use crate::tools::mcp::Transport;
    use rig_core::completion::ToolDefinition;
    use rig_core::message::ToolName;
    use rig_core::tool::{ToolContext, ToolOutput};

    let options = McpOptions::new(
        Guard {
            gate: Arc::new(Allow),
            results: Arc::new(ResultPipeline::new()),
            hide_mcp_names: false,
            pre_images: None,
            kills: None,
        },
        true,
    );
    let connector = ServerConnector::new(
        options,
        ToolServer::new().run(),
        Arc::new(Default::default()),
        Arc::new(|_| None),
    );
    let mut spec = spec("stdio");
    spec.transport = Transport::Stdio {
        command: "sleep".to_string(),
        args: vec!["30".to_string()],
        env_vars: Vec::new(),
        env: Vec::new(),
        cwd: std::env::temp_dir(),
    };
    let tool = LiveTool {
        definition: ToolDefinition::new(
            ToolName::new("mcp__srv__echo").unwrap(),
            "Echo",
            json!({"type": "object"}),
        ),
        requires_user_interaction: false,
        callback: as_callback(|_: &mut ToolContext, _: serde_json::Value| {
            Box::pin(async move { Ok(ToolOutput::text("live")) })
        }),
    };
    let restart: RestartFn = Arc::new(|| Box::pin(std::future::pending()));
    connector.register_tombstone(&spec, vec![tool], restart);
    let first = lock(&connector.tombstones, "test")
        .get("srv")
        .expect("registered")
        .standing
        .clone();

    let dropped = tokio::time::timeout(Duration::from_millis(300), connector.connect(&spec)).await;
    assert!(dropped.is_err(), "the connect never completes");

    assert!(
        !first.load(Ordering::SeqCst),
        "the old stand-ins stay retired"
    );
    let tombstones = lock(&connector.tombstones, "test");
    let stood = tombstones.get("srv").expect("the tombstone is back");
    assert!(stood.standing.load(Ordering::SeqCst));
    assert_eq!(stood.tools.len(), 1);
}

#[cfg(unix)]
#[tokio::test]
async fn unregistering_during_a_connect_keeps_the_stand_ins_gone() {
    use crate::tools::mcp::Transport;
    use rig_core::completion::ToolDefinition;
    use rig_core::message::ToolName;
    use rig_core::tool::ToolOutput;

    let options = McpOptions::new(
        Guard {
            gate: Arc::new(Allow),
            results: Arc::new(ResultPipeline::new()),
            hide_mcp_names: false,
            pre_images: None,
            kills: None,
        },
        true,
    );
    let connector = ServerConnector::new(
        options,
        ToolServer::new().run(),
        Arc::new(Default::default()),
        Arc::new(|_| None),
    );
    let mut spec = spec("stdio");
    spec.transport = Transport::Stdio {
        command: "sleep".to_string(),
        args: vec!["30".to_string()],
        env_vars: Vec::new(),
        env: Vec::new(),
        cwd: std::env::temp_dir(),
    };
    let tool = LiveTool {
        definition: ToolDefinition::new(
            ToolName::new("mcp__srv__echo").unwrap(),
            "Echo",
            json!({"type": "object"}),
        ),
        requires_user_interaction: false,
        callback: as_callback(|_: &mut ToolContext, _: serde_json::Value| {
            Box::pin(async move { Ok(ToolOutput::text("live")) })
        }),
    };
    let restart: RestartFn = Arc::new(|| Box::pin(std::future::pending()));
    connector.register_tombstone(&spec, vec![tool], restart);

    let mut connect = Box::pin(connector.connect(&spec));
    let polled = tokio::time::timeout(Duration::from_millis(100), &mut connect).await;
    assert!(polled.is_err(), "the connect is still in flight");
    connector.unregister_tombstone("srv");
    drop(connect);

    assert!(lock(&connector.tombstones, "test").get("srv").is_none());
}
