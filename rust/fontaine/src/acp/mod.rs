//! `fontaine acp`: the agent side of the Agent Client Protocol on stdin and stdout, so an editor
//! such as Zed can drive Fontaine as an external agent. Every session is built the way
//! `fontaine -p` builds one, with the editor standing in as the delegate that answers approval
//! prompts, so the floor, the guardian and the risk-class registry gate every call exactly as
//! they do elsewhere.

pub mod approver;
pub mod router;
pub mod server;
pub mod session;
pub mod translate;
pub mod wire;

use std::path::PathBuf;
use std::sync::Arc;

use fontaine_sdk::core::dirs::Dirs;

use self::router::Connection;
use self::server::{Server, ServerHandle};
use self::session::Context;
use crate::Host;
use crate::stdio::DetachedStdin;

/// Ends the run when the editor terminates or interrupts the process.
async fn terminated() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let (Ok(mut term), Ok(mut int)) = (
            signal(SignalKind::terminate()),
            signal(SignalKind::interrupt()),
        ) else {
            return std::future::pending().await;
        };
        tokio::select! {
            _ = term.recv() => {}
            _ = int.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Serves the protocol on this process's stdin and stdout until the client closes its end.
pub async fn serve(dirs: Dirs, host: &Host, settings_file: Option<PathBuf>) -> u8 {
    serve_on(
        dirs,
        host,
        settings_file,
        DetachedStdin::spawn(),
        tokio::io::stdout(),
    )
    .await
}

async fn serve_on<R, W>(
    dirs: Dirs,
    host: &Host,
    settings_file: Option<PathBuf>,
    stdin: R,
    stdout: W,
) -> u8
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let server = Server::new(Context {
        dirs,
        env: host.env.clone(),
        env_names: (host.env_names)(),
        settings_file,
    });
    let conn = Connection::start(stdin, stdout, Arc::new(ServerHandle(server.clone())));
    tokio::select! {
        () = conn.wait_ended() => {}
        () = terminated() => {}
    }
    server.close_all().await;
    conn.flush().await;
    0
}
