//! The agent side of ACP: `initialize` and the `session/*` methods over the session table.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use agent_client_protocol_schema::ProtocolVersion;
use agent_client_protocol_schema::v1::{
    AgentCapabilities, CancelNotification, CloseSessionRequest, Implementation, InitializeRequest,
    InitializeResponse, ListSessionsRequest, ListSessionsResponse, LoadSessionRequest,
    McpCapabilities, McpServer as AcpMcpServer, NewSessionRequest, NewSessionResponse,
    PromptCapabilities, PromptRequest, PromptResponse, ResumeSessionRequest,
    SessionAdditionalDirectoriesCapabilities, SessionCapabilities, SessionCloseCapabilities,
    SessionConfigOptionValue, SessionInfo, SessionListCapabilities, SessionResumeCapabilities,
    SetSessionConfigOptionRequest, SetSessionConfigOptionResponse, SetSessionModeRequest,
};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use fontaine_sdk::core::audit::rfc3339_of;
use fontaine_sdk::core::config::McpServer;
use fontaine_sdk::core::session;
use fontaine_sdk::tools::lock::lock;
use futures::future::BoxFuture;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use uuid::Uuid;

use super::router::{Connection, Handler, Reply};
use super::session::{AcpSession, ClientCaps, Context, OpenRequest, Opened, open};
use super::translate::prompt_text;
use super::wire::{self, RpcError};

/// How many sessions a `session/list` page holds.
const PAGE: usize = 50;

/// The longest title a listed session gets, in characters.
const TITLE_CHARS: usize = 80;

pub struct Server {
    ctx: Context,
    caps: Mutex<ClientCaps>,
    sessions: Mutex<HashMap<String, Arc<AcpSession>>>,
    /// Builds run one at a time: the provider warning sink they set is process-wide.
    building: tokio::sync::Mutex<()>,
    /// Ids whose `session/close` is still running, so a reopen cannot start a second runtime on
    /// the same ledger before the first has ended.
    closing: Mutex<std::collections::HashSet<String>>,
}

pub struct ServerHandle(pub Arc<Server>);

fn parse<T: DeserializeOwned>(params: Value) -> Result<T, RpcError> {
    serde_json::from_value(params).map_err(wire::invalid_params)
}

fn ok<T: serde::Serialize>(value: &T) -> Result<Value, RpcError> {
    Ok(serde_json::to_value(value).expect("a response serializes"))
}

fn ready(result: Result<Value, RpcError>) -> BoxFuture<'static, Reply> {
    Box::pin(std::future::ready(Reply::from(result)))
}

/// The servers a client lists, as the settings' own MCP server entries.
pub fn mcp_servers(servers: Vec<AcpMcpServer>) -> Result<Vec<(String, McpServer)>, RpcError> {
    servers
        .into_iter()
        .map(|server| match server {
            AcpMcpServer::Stdio(stdio) => Ok((
                stdio.name,
                McpServer {
                    command: Some(stdio.command.to_string_lossy().into_owned()),
                    args: Some(stdio.args),
                    env_vars: None,
                    env: Some(
                        stdio
                            .env
                            .into_iter()
                            .map(|var| (var.name, var.value))
                            .collect::<BTreeMap<_, _>>(),
                    ),
                    url: None,
                    headers: None,
                    headers_helper: None,
                    expand: false,
                },
            )),
            AcpMcpServer::Http(http) => Ok((
                http.name,
                McpServer {
                    command: None,
                    args: None,
                    env_vars: None,
                    env: None,
                    url: Some(http.url),
                    headers: Some(
                        http.headers
                            .into_iter()
                            .map(|header| (header.name, header.value))
                            .collect::<BTreeMap<_, _>>(),
                    ),
                    headers_helper: None,
                    expand: false,
                },
            )),
            AcpMcpServer::Sse(sse) => Err(wire::invalid_params(format!(
                "MCP server `{}` uses SSE, which Fontaine does not support; use stdio or http",
                sse.name
            ))),
            _ => Err(wire::invalid_params(
                "this kind of MCP server is not supported; use stdio or http",
            )),
        })
        .collect()
}

fn capabilities() -> AgentCapabilities {
    AgentCapabilities::new()
        .load_session(true)
        .prompt_capabilities(PromptCapabilities::new().embedded_context(true))
        .mcp_capabilities(McpCapabilities::new().http(true))
        .session_capabilities(
            SessionCapabilities::new()
                .list(SessionListCapabilities::new())
                .resume(SessionResumeCapabilities::new())
                .close(SessionCloseCapabilities::new())
                .additional_directories(SessionAdditionalDirectoriesCapabilities::new()),
        )
}

fn cut_title(text: &str) -> String {
    let mut chars = text.chars();
    let mut cut: String = chars.by_ref().take(TITLE_CHARS).collect();
    if chars.next().is_some() {
        cut.push('…');
    }
    cut
}

fn encode_cursor(id: &str) -> String {
    URL_SAFE_NO_PAD.encode(id)
}

fn decode_cursor(cursor: &str) -> Option<String> {
    String::from_utf8(URL_SAFE_NO_PAD.decode(cursor).ok()?).ok()
}

impl Server {
    pub fn new(ctx: Context) -> Arc<Server> {
        Arc::new(Server {
            ctx,
            caps: Mutex::new(ClientCaps::default()),
            sessions: Mutex::default(),
            building: tokio::sync::Mutex::new(()),
            closing: Mutex::new(Default::default()),
        })
    }

    fn caps(&self) -> ClientCaps {
        *lock(&self.caps, "client capabilities")
    }

    fn session(&self, id: &str) -> Result<Arc<AcpSession>, RpcError> {
        lock(&self.sessions, "sessions")
            .get(id)
            .cloned()
            .ok_or_else(|| wire::session_not_found(id))
    }

    fn initialize(&self, params: Value) -> Result<Value, RpcError> {
        let request: InitializeRequest = parse(params)?;
        let client = &request.client_capabilities;
        *lock(&self.caps, "client capabilities") = ClientCaps {
            elicitation_form: client
                .elicitation
                .as_ref()
                .is_some_and(|elicitation| elicitation.supports_form()),
            notices: client
                .session
                .as_ref()
                .is_some_and(|session| session.notices.is_some()),
        };
        ok(&InitializeResponse::new(ProtocolVersion::V1)
            .agent_capabilities(capabilities())
            .agent_info(Implementation::new("fontaine", crate::VERSION).title("Fontaine")))
    }

    /// Builds a session and answers for it. The loop starts, and the session's notices go out,
    /// once the answer is written.
    async fn open_session(
        self: Arc<Self>,
        conn: Arc<Connection>,
        request: OpenRequest,
        respond: impl FnOnce(&AcpSession) -> Value,
    ) -> Reply {
        let _building = self.building.lock().await;
        if lock(&self.sessions, "sessions").contains_key(&request.id)
            || lock(&self.closing, "closing").contains(&request.id)
        {
            return Reply::from(Err(wire::invalid_params(format!(
                "session {} is already open",
                request.id
            ))));
        }
        let channel = super::session::Channel::new(conn, request.id.clone(), self.caps());
        let Opened { session, warnings } = match open(&self.ctx, channel, request).await {
            Ok(opened) => opened,
            Err(e) => return Reply::from(Err(e)),
        };
        lock(&self.sessions, "sessions").insert(session.id.clone(), session.clone());
        let answer = respond(&session);
        Reply {
            result: Ok(answer),
            after: Some(Box::new(move || {
                for line in &warnings {
                    session.shared.channel.notice_update(
                        agent_client_protocol_schema::v1::NoticeSeverity::Warning,
                        line,
                    );
                }
                session.start();
            })),
        }
    }

    fn new_session(
        self: &Arc<Self>,
        conn: &Arc<Connection>,
        params: Value,
    ) -> BoxFuture<'static, Reply> {
        let request: NewSessionRequest = match parse(params) {
            Ok(request) => request,
            Err(e) => return ready(Err(e)),
        };
        let servers = match mcp_servers(request.mcp_servers) {
            Ok(servers) => servers,
            Err(e) => return ready(Err(e)),
        };
        let open = OpenRequest {
            id: Uuid::new_v4().hyphenated().to_string(),
            resume: false,
            replay: false,
            cwd: request.cwd,
            additional_directories: request.additional_directories,
            mcp_servers: servers,
        };
        let (server, conn) = (self.clone(), conn.clone());
        Box::pin(server.open_session(conn, open, |session| {
            serde_json::to_value(
                NewSessionResponse::new(session.id.clone())
                    .modes(session.modes())
                    .config_options(session.config_options()),
            )
            .expect("a response serializes")
        }))
    }

    fn continue_session(
        self: &Arc<Self>,
        conn: &Arc<Connection>,
        request: ContinueRequest,
        replay: bool,
    ) -> BoxFuture<'static, Reply> {
        let servers = match mcp_servers(request.mcp_servers) {
            Ok(servers) => servers,
            Err(e) => return ready(Err(e)),
        };
        let open = OpenRequest {
            id: request.session_id,
            resume: true,
            replay,
            cwd: request.cwd,
            additional_directories: request.additional_directories,
            mcp_servers: servers,
        };
        let (server, conn) = (self.clone(), conn.clone());
        Box::pin(server.open_session(conn, open, |session| {
            // `load` and `resume` answer with the same state a new session reports.
            json!({
                "modes": session.modes(),
                "configOptions": session.config_options(),
            })
        }))
    }

    fn list(&self, params: Value) -> Result<Value, RpcError> {
        let request: ListSessionsRequest = parse(params)?;
        let all = session::list(&self.ctx.dirs.data, request.cwd.as_deref());
        let start = match request.cursor.as_deref() {
            None => 0,
            Some(cursor) => {
                let last = decode_cursor(cursor)
                    .ok_or_else(|| wire::invalid_params("the cursor is not one this agent gave"))?;
                all.iter()
                    .position(|info| info.id == last)
                    .map(|at| at + 1)
                    .ok_or_else(|| {
                        wire::invalid_params("the cursor names a session that is gone")
                    })?
            }
        };
        let page: Vec<&session::SessionInfo> = all.iter().skip(start).take(PAGE).collect();
        let sessions: Vec<SessionInfo> = page
            .iter()
            .map(|info| {
                let title = info
                    .name
                    .clone()
                    .or_else(|| info.first_prompt.clone())
                    .map(|text| cut_title(&text));
                SessionInfo::new(info.id.clone(), PathBuf::from(&info.primary_root))
                    .title(title)
                    .updated_at(rfc3339_of(info.updated))
            })
            .collect();
        let next = (start + page.len() < all.len())
            .then(|| page.last().map(|info| encode_cursor(&info.id)))
            .flatten();
        ok(&ListSessionsResponse::new(sessions).next_cursor(next))
    }

    fn close(self: &Arc<Self>, params: Value) -> BoxFuture<'static, Reply> {
        let request: CloseSessionRequest = match parse(params) {
            Ok(request) => request,
            Err(e) => return ready(Err(e)),
        };
        let session = lock(&self.sessions, "sessions").remove(&*request.session_id.0);
        if session.is_some() {
            lock(&self.closing, "closing").insert(request.session_id.0.to_string());
        }
        let server = self.clone();
        Box::pin(async move {
            match session {
                Some(session) => {
                    session.close().await;
                    lock(&server.closing, "closing").remove(&*request.session_id.0);
                    Reply::from(Ok(json!({})))
                }
                None => Reply::from(Err(wire::session_not_found(&request.session_id.0))),
            }
        })
    }

    /// Queues the prompt before the reader takes the next line, so a `session/cancel` behind it
    /// finds the prompt it means.
    fn prompt(&self, params: Value) -> BoxFuture<'static, Reply> {
        let queued = parse::<PromptRequest>(params).and_then(|request| {
            let session = self.session(&request.session_id.0)?;
            let text = prompt_text(&request.prompt, &session.roots)?;
            session.shared.begin_prompt(text)
        });
        let answer = match queued {
            Ok(answer) => answer,
            Err(e) => return ready(Err(e)),
        };
        Box::pin(async move {
            Reply::from(match answer.await {
                Ok(Ok(stop)) => ok(&PromptResponse::new(stop)),
                Ok(Err(e)) => Err(e),
                Err(_) => Err(wire::internal("the session ended before the prompt did")),
            })
        })
    }

    fn set_mode(&self, params: Value) -> Result<Value, RpcError> {
        let request: SetSessionModeRequest = parse(params)?;
        self.session(&request.session_id.0)?
            .set_mode(&request.mode_id.0)?;
        Ok(json!({}))
    }

    fn set_config_option(&self, params: Value) -> BoxFuture<'static, Reply> {
        let applied = parse::<SetSessionConfigOptionRequest>(params).and_then(|request| {
            let session = self.session(&request.session_id.0)?;
            let SessionConfigOptionValue::ValueId { value } = &request.value else {
                return Err(wire::invalid_params("this option takes one of its values"));
            };
            let waiting = session.set_option(&request.config_id.0, &value.0)?;
            Ok((session, waiting))
        });
        let (session, waiting) = match applied {
            Ok(applied) => applied,
            Err(e) => return ready(Err(e)),
        };
        Box::pin(async move {
            if let Some(waiting) = waiting {
                match waiting.await {
                    Ok(Ok(_)) => session.model_changed(),
                    Ok(Err(why)) => return Reply::from(Err(wire::invalid_params(why))),
                    Err(_) => {
                        return Reply::from(Err(wire::internal(
                            "the session ended before the model changed",
                        )));
                    }
                }
            }
            Reply::from(ok(&SetSessionConfigOptionResponse::new(
                session.config_options(),
            )))
        })
    }

    /// Ends every session, as the client closing its end does.
    pub async fn close_all(&self) {
        let all: Vec<Arc<AcpSession>> = lock(&self.sessions, "sessions")
            .drain()
            .map(|(_, session)| session)
            .collect();
        futures::future::join_all(all.iter().map(|session| session.close())).await;
    }
}

/// What `session/load` and `session/resume` share.
struct ContinueRequest {
    session_id: String,
    cwd: PathBuf,
    additional_directories: Vec<PathBuf>,
    mcp_servers: Vec<AcpMcpServer>,
}

impl Handler for ServerHandle {
    fn request(
        &self,
        conn: &Arc<Connection>,
        method: &str,
        params: Value,
    ) -> BoxFuture<'static, Reply> {
        let server = &self.0;
        match method {
            "initialize" => ready(server.initialize(params)),
            "session/new" => server.new_session(conn, params),
            "session/load" => match parse::<LoadSessionRequest>(params) {
                Ok(request) => server.continue_session(
                    conn,
                    ContinueRequest {
                        session_id: request.session_id.0.to_string(),
                        cwd: request.cwd,
                        additional_directories: request.additional_directories,
                        mcp_servers: request.mcp_servers,
                    },
                    true,
                ),
                Err(e) => ready(Err(e)),
            },
            "session/resume" => match parse::<ResumeSessionRequest>(params) {
                Ok(request) => server.continue_session(
                    conn,
                    ContinueRequest {
                        session_id: request.session_id.0.to_string(),
                        cwd: request.cwd,
                        additional_directories: request.additional_directories,
                        mcp_servers: request.mcp_servers,
                    },
                    false,
                ),
                Err(e) => ready(Err(e)),
            },
            "session/list" => ready(server.list(params)),
            "session/close" => server.close(params),
            "session/prompt" => server.prompt(params),
            "session/set_mode" => ready(server.set_mode(params)),
            "session/set_config_option" => server.set_config_option(params),
            _ => ready(Err(RpcError::method_not_found().data(method))),
        }
    }

    fn notification(&self, _conn: &Arc<Connection>, method: &str, params: Value) {
        if method != "session/cancel" {
            return;
        }
        // The session may have closed under the cancel: nothing is left to stop.
        if let Ok(cancel) = parse::<CancelNotification>(params)
            && let Ok(session) = self.0.session(&cancel.session_id.0)
        {
            session.shared.cancel_prompt();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol_schema::v1::{
        EnvVariable, HttpHeader, McpServerHttp, McpServerStdio,
    };

    #[test]
    fn client_mcp_servers_become_settings_entries() {
        let servers = mcp_servers(vec![
            AcpMcpServer::Stdio(
                McpServerStdio::new("local", "/bin/srv")
                    .args(vec!["--x".into()])
                    .env(vec![EnvVariable::new("K", "V")]),
            ),
            AcpMcpServer::Http(
                McpServerHttp::new("remote", "https://example.com/mcp")
                    .headers(vec![HttpHeader::new("Authorization", "Bearer t")]),
            ),
        ])
        .unwrap();
        assert_eq!(servers[0].0, "local");
        assert_eq!(servers[0].1.command.as_deref(), Some("/bin/srv"));
        assert_eq!(servers[0].1.args.as_deref(), Some(&["--x".to_string()][..]));
        assert_eq!(servers[0].1.env.as_ref().unwrap()["K"], "V");
        assert_eq!(servers[1].1.url.as_deref(), Some("https://example.com/mcp"));
        assert_eq!(
            servers[1].1.headers.as_ref().unwrap()["Authorization"],
            "Bearer t"
        );
    }

    #[test]
    fn a_cursor_round_trips_and_garbage_does_not_decode() {
        let id = "0b1f4a5e-1111-2222-3333-444455556666";
        assert_eq!(decode_cursor(&encode_cursor(id)).as_deref(), Some(id));
        assert_eq!(decode_cursor("!!!"), None);
    }

    #[test]
    fn a_long_title_is_cut_with_an_ellipsis() {
        assert_eq!(cut_title("short"), "short");
        let cut = cut_title(&"a".repeat(200));
        assert_eq!(cut.chars().count(), TITLE_CHARS + 1);
        assert!(cut.ends_with('…'));
    }
}
