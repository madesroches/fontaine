//! The loopback OAuth redirect listener the CLI logins share: `fontaine mcp login` and
//! `fontaine email login gmail` both print an authorize URL and wait for the browser to come
//! back to `http://127.0.0.1:<port>/callback`.

use std::fmt;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

/// Why the callback listener stopped before a sign-in arrived.
#[derive(Debug)]
pub enum CallbackError {
    /// The listener could not accept a connection.
    Io(std::io::Error),
    /// A callback arrived carrying a different `state` than this flow generated.
    StateMismatch,
}

impl fmt::Display for CallbackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CallbackError::Io(e) => write!(f, "cannot accept the OAuth callback: {e}"),
            CallbackError::StateMismatch => {
                f.write_str("the OAuth callback carried a different `state` than this sign-in")
            }
        }
    }
}

impl std::error::Error for CallbackError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            CallbackError::Io(e) => Some(e),
            CallbackError::StateMismatch => None,
        }
    }
}

/// Accepts connections until one carries the redirect and returns its path and query. Each
/// connection is served on its own task so a browser's idle speculative pre-connect or a stray
/// request (another path, no `state`) cannot stall the sign-in; those get a 404.
///
/// `expected_state` is the `state` the flow generated: a callback carrying a different one is
/// refused with a 400 and ends the wait, so a forged redirect cannot be taken for the user's
/// consent. `None` leaves the check to the caller, which is what `fontaine mcp login` does: rmcp
/// validates the state it generated itself.
pub async fn wait_for_callback(
    listener: TcpListener,
    expected_state: Option<&str>,
) -> Result<String, CallbackError> {
    let (tx, mut rx) = unbounded_channel();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (socket, _) = accepted.map_err(CallbackError::Io)?;
                tokio::spawn(serve_callback_connection(
                    socket,
                    tx.clone(),
                    expected_state.map(str::to_string),
                ));
            }
            found = rx.recv() => {
                if let Some(found) = found {
                    return found.map_err(|()| CallbackError::StateMismatch);
                }
            }
        }
    }
}

/// Whether `target` is `/callback?...` carrying `state` and a `code` or `error`.
fn is_callback_target(target: &str) -> bool {
    let Some(query) = target.strip_prefix("/callback?") else {
        return false;
    };
    let has = |key: &str| {
        query
            .split('&')
            .any(|pair| pair.split('=').next() == Some(key))
    };
    has("state") && (has("code") || has("error"))
}

/// The `state` a callback target carries, percent-decoded as the redirect's form encoding
/// defines.
fn state_of(target: &str) -> Option<String> {
    let query = target.strip_prefix("/callback?")?;
    let query = query.split('#').next().unwrap_or(query);
    url::form_urlencoded::parse(query.as_bytes())
        .find_map(|(name, value)| (name.as_ref() == "state").then(|| value.into_owned()))
}

/// `Ok(())` for a callback this flow accepts, `Err(())` when its `state` is not the expected one.
async fn serve_callback_connection(
    mut socket: TcpStream,
    found: UnboundedSender<Result<String, ()>>,
    expected_state: Option<String>,
) {
    let mut buf = vec![0u8; 8192];
    let mut len = 0;
    // The request line may arrive in several reads; an idle or closed socket ends the task.
    while !buf[..len].contains(&b'\n') && len < buf.len() {
        match socket.read(&mut buf[len..]).await {
            Ok(0) | Err(_) => return,
            Ok(n) => len += n,
        }
    }
    let text = String::from_utf8_lossy(&buf[..len]);
    let mut parts = text.lines().next().unwrap_or_default().split(' ');
    let target = match (parts.next(), parts.next()) {
        (Some("GET"), Some(target)) if is_callback_target(target) => Some(target.to_string()),
        _ => None,
    };
    let mismatched = match (&target, &expected_state) {
        (Some(target), Some(expected)) => state_of(target).as_deref() != Some(expected.as_str()),
        _ => false,
    };
    let (status, body): (&str, &[u8]) = if target.is_none() {
        ("404 Not Found", b"Not found.")
    } else if mismatched {
        ("400 Bad Request", b"Wrong sign-in state.")
    } else {
        (
            "200 OK",
            b"Sign-in received; you can close this tab and return to Fontaine.",
        )
    };
    let response = format!(
        "HTTP/1.1 {status}\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    let _ = socket.write_all(response.as_bytes()).await;
    let _ = socket.write_all(body).await;
    let _ = socket.shutdown().await;
    if let Some(target) = target {
        // The receiver is gone only once the login has already finished.
        let _ = found.send(if mismatched { Err(()) } else { Ok(target) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_callback_with_the_expected_state_is_returned_and_a_stray_request_is_skipped() {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let wait = tokio::spawn(async move { wait_for_callback(listener, Some("abc")).await });
        // A stray request first: it gets a 404 and does not end the wait.
        let mut stray = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stray
            .write_all(b"GET /favicon.ico HTTP/1.1\r\nhost: x\r\n\r\n")
            .await
            .unwrap();
        let mut reply = String::new();
        let mut buf = [0u8; 512];
        let n = stray.read(&mut buf).await.unwrap();
        reply.push_str(&String::from_utf8_lossy(&buf[..n]));
        assert!(reply.contains("404"), "{reply}");
        let mut real = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        real.write_all(b"GET /callback?state=abc&code=xyz HTTP/1.1\r\nhost: x\r\n\r\n")
            .await
            .unwrap();
        let target = wait.await.unwrap().unwrap();
        assert_eq!(target, "/callback?state=abc&code=xyz");
    }

    #[tokio::test]
    async fn a_mismatched_state_ends_the_wait_with_an_error() {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let wait = tokio::spawn(async move { wait_for_callback(listener, Some("abc")).await });
        let mut evil = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        evil.write_all(b"GET /callback?state=other&code=xyz HTTP/1.1\r\nhost: x\r\n\r\n")
            .await
            .unwrap();
        let err = wait.await.unwrap().unwrap_err();
        assert!(matches!(err, CallbackError::StateMismatch), "{err}");
    }

    #[test]
    fn only_a_callback_with_a_state_and_a_code_or_error_counts() {
        assert!(is_callback_target("/callback?state=a&code=b"));
        assert!(is_callback_target("/callback?state=a&error=denied"));
        assert!(!is_callback_target("/callback?state=a"));
        assert!(!is_callback_target("/favicon.ico"));
        assert_eq!(state_of("/callback?state=a&code=b"), Some("a".to_string()));
        assert_eq!(
            state_of("/callback?state=a%2Bb&code=c"),
            Some("a+b".to_string())
        );
    }
}
