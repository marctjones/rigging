//! Connector checks against local listeners.
//!
//! Default tests stay on this machine. They do not contact remote websites.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rigging::composed::ComposedConnector;
use rigging::tcp_connector::TcpConnector;
use rigging::unix_connector::UnixConnector;
use rigging::{Transport, TransportUrl};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UnixListener};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn unique_socket_path() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("rigging-test-{nanos}-{id}.sock"))
}

async fn read_http_request(stream: &mut (impl AsyncReadExt + Unpin)) {
    let mut buf = vec![0_u8; 1024];
    let _ = stream.read(&mut buf).await;
}

const OK_RESPONSE: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";

#[tokio::test]
async fn unix_connector_reads_a_local_socket() {
    let path = unique_socket_path();
    let listener = UnixListener::bind(&path).unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        read_http_request(&mut stream).await;
        stream.write_all(OK_RESPONSE).await.unwrap();
    });

    let connector = UnixConnector::new(&path);
    let mut connection = connector.connect().await.unwrap();
    connection
        .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut body = Vec::new();
    connection.read_to_end(&mut body).await.unwrap();
    server.await.unwrap();
    let _ = std::fs::remove_file(&path);

    let text = String::from_utf8_lossy(&body);
    assert!(text.starts_with("HTTP/1.1 200 OK"), "{text}");
    assert!(text.ends_with("ok"), "{text}");
}

#[tokio::test]
async fn composed_connector_routes_a_unix_url_to_the_socket() {
    let path = unique_socket_path();
    let listener = UnixListener::bind(&path).unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        read_http_request(&mut stream).await;
        stream.write_all(OK_RESPONSE).await.unwrap();
    });

    let url = format!("http::unix//{} /api", path.display()).replace(' ', "");
    let parsed = TransportUrl::parse(&url).unwrap();
    assert_eq!(parsed.transport(), Transport::Unix);
    assert_eq!(parsed.unix_socket_path(), Some(path.to_str().unwrap()));

    let composed = ComposedConnector::new();
    let rigging::composed::Connection::Unix(mut connection) = composed.connect(&url).await.unwrap()
    else {
        panic!("unix URL must open a Unix connection");
    };
    connection
        .write_all(b"GET /api HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut body = Vec::new();
    connection.read_to_end(&mut body).await.unwrap();
    server.await.unwrap();
    let _ = std::fs::remove_file(&path);

    assert!(String::from_utf8_lossy(&body).contains("200 OK"));
}

#[tokio::test]
async fn tcp_connector_reads_a_local_listener() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        read_http_request(&mut stream).await;
        stream.write_all(OK_RESPONSE).await.unwrap();
    });

    let connector = TcpConnector::new();
    let mut connection = connector.connect("127.0.0.1", addr.port()).await.unwrap();
    connection
        .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut body = Vec::new();
    connection.read_to_end(&mut body).await.unwrap();
    server.await.unwrap();

    assert!(String::from_utf8_lossy(&body).starts_with("HTTP/1.1 200 OK"));
}

#[tokio::test]
async fn composed_connector_rejects_unimplemented_transports() {
    let composed = ComposedConnector::new();
    let pipe = composed.connect("http::pipe//myapp/").await;
    assert!(pipe.is_err());
    let ssh = composed.connect("http::ssh//example.com/").await;
    assert!(ssh.is_err());
}
