//! xrnzic: what a server of one's own needs beside Limusic's. `HOST` says where it listens, so
//! behind a proxy it can keep to 127.0.0.1, and `GET /health` answers a monitor that only knows HTTP.

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const HEALTH: &[u8] = b"GET /health ";

/// The address to listen on: `HOST`, or every one, as Limusic's does.
pub fn address(port: u16) -> String {
    format!("{}:{port}", std::env::var("HOST").unwrap_or_else(|_| "0.0.0.0".into()))
}

/// Answers a health check. False for anything else, which is left unread for the WebSocket.
pub async fn health(stream: &mut TcpStream) -> bool {
    let mut start = [0u8; HEALTH.len()];
    let read = tokio::time::timeout(Duration::from_secs(10), stream.peek(&mut start)).await;
    if !matches!(read, Ok(Ok(n)) if start[..n] == *HEALTH) {
        return false;
    }
    let _ = stream.read(&mut [0u8; 4096]).await;
    let _ = stream
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
        .await;
    let _ = stream.shutdown().await;
    true
}

#[cfg(test)]
mod tests {
    use tokio::net::TcpListener;

    use super::*;

    async fn ask(line: &str) -> (bool, String) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        client.write_all(format!("{line}\r\nHost: x\r\n\r\n").as_bytes()).await.unwrap();
        let (mut stream, _) = listener.accept().await.unwrap();
        let answered = health(&mut stream).await;
        if !answered {
            // Still all there for the handshake.
            let mut first = [0u8; 3];
            stream.read_exact(&mut first).await.unwrap();
            assert_eq!(&first, b"GET");
        }
        drop(stream);
        let mut said = String::new();
        let _ = client.read_to_string(&mut said).await;
        (answered, said)
    }

    #[tokio::test]
    async fn a_health_check_is_answered_and_a_socket_left_alone() {
        let (answered, said) = ask("GET /health HTTP/1.1").await;
        assert!(answered && said.starts_with("HTTP/1.1 200") && said.ends_with("ok"), "{said}");
        assert!(!ask("GET /ws HTTP/1.1").await.0);
        assert!(!ask("GET /healthy HTTP/1.1").await.0);
    }
}
